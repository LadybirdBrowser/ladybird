/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;
use core::ops::ControlFlow;
use core::ptr::NonNull;

use ak::ScopeGuard;

use super::vm::Vm;
use crate::ast::FunctionKind;
use crate::bytecode::dump_options::should_dump_bytecode;
use crate::bytecode::executable::Executable;
use crate::gc::defer_gc::DeferGc;
use crate::gc::root::Root;
use crate::jit::code::EntryStatus;
use crate::layout::cell::Gc;
use crate::layout::execution_context::{ExecutionContext, ScriptOrModule};
use crate::layout::function_object::EcmascriptFunctionObject;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::async_function_driver_wrapper::AsyncFunctionDriverWrapper;
use crate::runtime::async_generator::AsyncGenerator;
use crate::runtime::completion::{Completion, Throw, ThrowCompletionOr};
use crate::runtime::environment::Environment;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::generator_object::GeneratorObject;
use crate::runtime::native_javascript_backed_function::NativeJavaScriptBackedFunction;
use crate::runtime::promise::Promise;
use crate::runtime::source_text_module::SourceTextModule;
use crate::script::Script;
use libjs_abi::register;

unsafe extern "C" {
    /// Defined in the assembly flapc generates from interpreter.flap.
    fn js_interpreter(bytecode: *const u8, entry_point: u32, values: *mut Value, vm: *const c_void);
}

/// What the interpreter left in the registers of `frame` when it returned from it: the exception that the frame's code
/// threw, or the value it returned.
fn result_of_interpreted_frame(frame: &ExecutionContext) -> Result<Value, Value> {
    let exception = frame.register(register::EXCEPTION).get();
    if exception != Value::EMPTY {
        return Err(exception);
    }
    Ok(frame.register(register::RETURN_VALUE).get())
}

impl Vm {
    /// Runs `executable` in `context` from `entry_point` until it returns or throws.
    pub fn run_executable(
        &self,
        context: NonNull<ExecutionContext>,
        executable: Gc<Executable>,
        entry_point: u32,
    ) -> Result<Value, Value> {
        // SAFETY: The caller passes a live context.
        let context_ref = unsafe { context.as_ref() };

        // NOTE: This is how we "push" a new execution context onto the VM's
        //       execution context stack.
        // NB: The context is mostly the running one already, whose realm is current. The realm of a context does not
        //     change while it runs, so the realm current now is that of the context running now, when this returns.
        let previous_running_execution_context = self.head.running_execution_context.get();
        let previous_realm = self.head.current_realm.get();
        if context.as_ptr() != previous_running_execution_context {
            self.set_running_execution_context(context.as_ptr());
        }

        let this_register = context_ref.register(register::THIS_VALUE);
        if this_register.get() == Value::EMPTY {
            this_register.set(context_ref.this_value.get());
        }

        let result = self.run_in_current_context(context_ref, executable, entry_point);
        self.head
            .running_execution_context
            .set(previous_running_execution_context);
        self.head.current_realm.set(previous_realm);
        result
    }

    /// Runs `executable` in the current context, whose `this` register is already set up.
    #[inline]
    pub(crate) fn run_in_current_context(
        &self,
        context_ref: &ExecutionContext,
        executable: Gc<Executable>,
        entry_point: u32,
    ) -> Result<Value, Value> {
        if self.debugging_enabled() {
            self.register_executable_with_debugger(executable);
        }

        let context = NonNull::from(context_ref);
        let executable_ref: &Executable = &executable;

        let run_executable_depth = self.run_executable_depth().get();
        let is_outermost_bytecode_execution = run_executable_depth == 0;
        self.run_executable_depth().set(run_executable_depth + 1);

        context_ref.executable.set(Some(Executable::head(executable)));

        assert!(
            executable_ref.head.registers_and_locals_and_constants_count.get()
                <= context_ref.registers_and_constants_and_locals_and_arguments_count.get()
        );

        let result = if self.interrupt_requested() {
            Err(self.interrupt_exception())
        } else if self.interpreter_stack().is_exhausted() || self.did_reach_stack_space_limit() {
            self.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[])
                .map_err(Throw::value)
        } else if let Some(result) = self.enter_jit_code_at(context, executable_ref, entry_point) {
            match result.status {
                EntryStatus::Returned => {
                    assert!(context_ref.caller_frame.get().is_null());
                    let value = Value::from_bits(result.value);
                    Ok(if value.is_empty() { Value::UNDEFINED } else { value })
                }
                EntryStatus::Resume => {
                    self.run_running_frame_in_interpreter();
                    result_of_interpreted_frame(context_ref)
                }
                EntryStatus::ExitInterpreter => result_of_interpreted_frame(context_ref),
            }
        } else {
            // SAFETY: The interpreter runs the executable in the context, whose slots follow it.
            unsafe {
                js_interpreter(
                    executable_ref.head.bytecode_data.get(),
                    entry_point,
                    context_ref.slots().as_ptr().cast_mut().cast(),
                    core::ptr::from_ref(self).cast(),
                );
            }
            result_of_interpreted_frame(context_ref)
        };

        if is_outermost_bytecode_execution && self.debugging_enabled() {
            self.finish_bytecode_execution_with_debugger();
        }

        if is_outermost_bytecode_execution && !self.is_executing_module() {
            self.run_queued_promise_jobs();
            // NB: A promise job can run code more than once, and ends in run_queued_promise_jobs().
            if !self.is_running_promise_jobs() {
                self.clear_kept_objects_after_synchronous_run();
            }
        }

        if let Err(exception) = result {
            crate::embedding::completion::log_exception_if_enabled(self, exception);
        }
        self.run_executable_depth().set(run_executable_depth);
        result
    }

    /// Runs the running `context` from `entry_point` in the JIT code of its executable, if it has code with an entry
    /// there: its entry at the function's start, or the resume entry of a generator's continuation. Returns how the
    /// code returned, if it ran.
    #[inline]
    fn enter_jit_code_at(
        &self,
        context: NonNull<ExecutionContext>,
        executable: &Executable,
        entry_point: u32,
    ) -> Option<crate::jit::code::JitResult> {
        if entry_point != 0 {
            return crate::jit::entry_exit::enter_jit_code_at_continuation(self, context, entry_point);
        }
        crate::jit::entry_exit::can_enter_jit_code(self, executable)
            .then(|| crate::jit::entry_exit::enter_jit_code(self, context))
    }

    /// Runs the running execution context in the interpreter from its program counter, until it returns to a caller
    /// waiting in native code or leaves the interpreter.
    pub fn run_running_frame_in_interpreter(&self) {
        let context = self.running_execution_context_if_any().expect("a frame is running");
        let executable = Executable::from_head(context.executable.get().expect("the running frame runs an executable"));
        // SAFETY: The interpreter runs the executable in the context, whose slots follow it.
        unsafe {
            js_interpreter(
                executable.head.bytecode_data.get(),
                context.program_counter.get(),
                context.slots().as_ptr().cast_mut().cast(),
                core::ptr::from_ref(self).cast(),
            );
        }
    }

    /// Finishes the running frame the way the interpreter's Return does: an inline frame stores the return value in
    /// its caller and is popped, continuing at the caller's return pc; any other frame stores it in its return value
    /// register.
    pub fn return_from_running_frame(&self, return_value: Value) {
        let frame_pointer = self.running_execution_context().expect("a frame is running");
        // SAFETY: The running context is live until it is deallocated below.
        let frame = unsafe { frame_pointer.as_ref() };
        let mut return_value = if return_value == Value::EMPTY {
            Value::UNDEFINED
        } else {
            return_value
        };

        let caller_frame = frame.caller_frame.get();
        if caller_frame.is_null() {
            frame.register(register::RETURN_VALUE).set(return_value);
            frame.register(register::EXCEPTION).set(Value::EMPTY);
            return;
        }

        if frame.returns_promise_to_caller.get() {
            return self.return_promise_from_running_frame(Ok(return_value));
        }

        // NB: The frame of a derived constructor returns its this value only for undefined.
        if frame.caller_is_construct.get()
            && !return_value.is_object()
            && (!frame.caller_is_derived_construct.get() || return_value.is_undefined())
        {
            return_value = frame.this_value.get();
        }
        self.return_to_caller_frame(return_value);
    }

    /// Leaves the running frame, an inline frame, for its caller, which continues at its return pc with
    /// `return_value` as the value of the call. A frame that returns in place stays the running one, with the value in
    /// its return value register.
    fn return_to_caller_frame(&self, return_value: Value) {
        let frame_pointer = self.running_execution_context().expect("a frame is running");
        // SAFETY: The running context is live until it is deallocated below.
        let frame = unsafe { frame_pointer.as_ref() };
        if frame.returns_in_place() {
            frame.register(register::RETURN_VALUE).set(return_value);
            frame.register(register::EXCEPTION).set(Value::EMPTY);
            return;
        }
        let caller_frame = frame.caller_frame.get();
        // SAFETY: A frame's caller outlives it.
        let caller = unsafe { &*caller_frame };
        caller.program_counter.set(frame.caller_return_pc.get());
        caller.slots()[frame.caller_dst_raw.get() as usize].set(return_value);
        self.set_running_frame_in_current_realm(caller_frame);
        self.interpreter_stack().deallocate(frame_pointer.as_ptr().cast());
    }

    /// Ends the call of the async function in the running frame, an inline frame, whose code returned, threw or
    /// awaits for the first time (`result`): the frame's caller continues at its return pc with the function's
    /// promise as the value of the call.
    pub(crate) fn return_promise_from_running_frame(&self, result: Result<Value, Value>) {
        let frame_pointer = self.running_execution_context().expect("a frame is running");
        // SAFETY: The running context is live until return_to_caller_frame() deallocates it.
        let frame = unsafe { frame_pointer.as_ref() };
        debug_assert!(frame.returns_promise_to_caller.get());
        // NB: JIT code calls async functions only with the frames of all inlined calls written. Returning in place would
        //     leave the memory of frames that an exception unwound allocated.
        assert!(!frame.returns_in_place());
        let realm = self.current_realm().expect("a function runs in a realm");
        if !frame.is_suspended() {
            let promise = AsyncFunctionDriverWrapper::start(self, realm, result);
            return self.return_to_caller_frame(Value::from_object(promise));
        }

        // NB: The driver copies the context of a function that awaits, and may resume it first. Both need a context
        //     of the execution context stack, as [[Call]] pushes one.
        let caller_frame = frame.caller_frame.get();
        let caller_return_pc = frame.caller_return_pc.get();
        let caller_dst_raw = frame.caller_dst_raw.get();
        frame.returns_promise_to_caller.set(false);
        self.head.running_execution_context.set(caller_frame);
        self.push_execution_context_in_realm(frame_pointer, Some(realm));
        let promise = AsyncFunctionDriverWrapper::start(self, realm, result);
        self.pop_execution_context();
        frame.caller_frame.set(caller_frame);
        frame.caller_return_pc.set(caller_return_pc);
        frame.caller_dst_raw.set(caller_dst_raw);
        self.head.running_execution_context.set(frame_pointer.as_ptr());
        self.return_to_caller_frame(Value::from_object(promise));
    }

    #[cold]
    #[inline(never)]
    fn register_executable_with_debugger(&self, executable: Gc<Executable>) {
        if let Some(debugger) = self.debugger() {
            debugger.register_executable(executable);
        }
    }

    #[cold]
    #[inline(never)]
    fn finish_bytecode_execution_with_debugger(&self) {
        if let Some(debugger) = self.debugger() {
            debugger.did_finish_bytecode_execution();
        }
    }

    /// Runs a JavaScript function, including a builtin written in JavaScript, in its call's frame.
    pub(crate) fn run_function_body(&self, executable: Gc<Executable>, kind: FunctionKind) -> ThrowCompletionOr<Value> {
        let context = self.running_execution_context_ref();
        let result = self.run_executable(NonNull::from(context), executable, 0);
        if kind == FunctionKind::Normal {
            return result.map_err(Throw::new);
        }

        let realm = self.current_realm().expect("a function runs in a realm");
        if kind == FunctionKind::Async {
            return Ok(Value::from_object(AsyncFunctionDriverWrapper::start(
                self, realm, result,
            )));
        }

        // A generator runs up to its initial yield. Any exception in the parameters leaves the call directly.
        result.map_err(Throw::new)?;
        let function = context
            .function
            .get()
            .expect("a generator runs in its function's frame");
        if kind == FunctionKind::AsyncGenerator {
            return Ok(Value::from_object(AsyncGenerator::create(
                self,
                realm,
                function,
                context.copy_for_suspension(),
            )));
        }
        debug_assert!(kind == FunctionKind::Generator);
        Ok(Value::from_object(GeneratorObject::create(
            self,
            realm,
            function,
            context.copy_for_suspension(),
        )))
    }

    /// Resumes the running context of a generator or async function after a yield or await.
    pub(crate) fn resume_suspended_bytecode(&self, completion: Completion) -> Result<Value, Value> {
        let frame = self.running_execution_context_ref();
        let executable = Executable::from_head(frame.executable.get().expect("a suspended function ran bytecode"));
        // Clear the continuation so that a return without another suspension completes the function.
        let entry_point = frame
            .yield_continuation
            .replace(ExecutionContext::NO_YIELD_CONTINUATION);
        assert!(entry_point != ExecutionContext::NO_YIELD_CONTINUATION);
        // NB: The continuation reads both fields directly from the frame, in the interpreter and in compiled code.
        //     The next suspension or return overwrites the return value.
        frame
            .register(register::ACCUMULATOR)
            .set(Value::from_i32(completion.completion_type() as i32));
        frame.register(register::RETURN_VALUE).set(completion.value());
        // NB: A resumed frame continues after its Enter, so the resume counts as entering the executable.
        executable.head.idle_collection_count.set(0);
        self.run_executable(NonNull::from(frame), executable, entry_point)
            .map(|value| if value.is_empty() { Value::UNDEFINED } else { value })
    }

    // 16.1.6 ScriptEvaluation ( scriptRecord ), https://tc39.es/ecma262/#sec-runtime-semantics-scriptevaluation
    pub fn run_script(
        &self,
        script_record: Gc<Script>,
        lexical_environment_override: Option<Gc<Environment>>,
    ) -> ThrowCompletionOr<Value> {
        let vm = self;

        // 1. Let globalEnv be scriptRecord.[[Realm]].[[GlobalEnv]].
        let global_environment = script_record.realm().global_environment();

        // NOTE: Spec steps are rearranged in order to compute number of registers+constants+locals before construction of the execution context.

        // 11. Let script be scriptRecord.[[ECMAScriptCode]].
        let executable = script_record.cached_executable().expect("a script is evaluated once");
        // NB: The top-level code runs once, so the script lets it go when this returns, on every path.
        let _forget_executable_guard = ScopeGuard::new(|| script_record.forget_executable());
        if should_dump_bytecode() {
            executable.dump(None);
        }

        let registers_and_locals_count = executable.registers_and_locals_count();
        let constant_count = executable.constant_count();

        // 2. Let scriptContext be a new ECMAScript code execution context.
        let stack = vm.interpreter_stack();
        let stack_mark = stack.top.get();
        let Some(script_context) = stack.allocate(registers_and_locals_count, constant_count, 0) else {
            return vm.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
        };
        let _deallocate_guard = ScopeGuard::new(|| stack.deallocate(stack_mark));
        // SAFETY: The context was just allocated and stays allocated until the guard frees it.
        let script_context_ref = unsafe { script_context.as_ref() };

        // 3. Set the Function of scriptContext to null.
        // NOTE: This was done during execution context construction.

        // 4. Set the Realm of scriptContext to scriptRecord.[[Realm]].
        script_context_ref.set_realm(Some(script_record.realm()));

        // 5. Set the ScriptOrModule of scriptContext to scriptRecord.
        script_context_ref.set_script_or_module(ScriptOrModule::Script(script_record));

        // 6. Set the VariableEnvironment of scriptContext to globalEnv.
        script_context_ref.set_variable_environment(Some(global_environment.upcast()));

        // 7. Set the LexicalEnvironment of scriptContext to globalEnv.
        script_context_ref
            .lexical_environment
            .set(Some(global_environment.upcast()));

        // Non-standard: Override the lexical environment if requested.
        if let Some(lexical_environment_override) = lexical_environment_override {
            script_context_ref
                .lexical_environment
                .set(Some(lexical_environment_override));
        }

        // 8. Set the PrivateEnvironment of scriptContext to null.

        // 9. Suspend the currently running execution context.
        // 10. Push scriptContext onto the execution context stack; scriptContext is now the running execution context.
        vm.push_execution_context_checking_stack_space(script_context)?;

        // 12. Let result be Completion(GlobalDeclarationInstantiation(script, globalEnv)).
        let mut result = script_record
            .global_declaration_instantiation(vm, global_environment)
            .map(|()| Value::UNDEFINED);

        // 13. If result.[[Type]] is normal, then
        if result.is_ok() {
            // a. Set result to Completion(Evaluation of script).
            result = vm.run_executable(script_context, executable, 0).map_err(Throw::new);
            crate::jit::tier_up::finish_top_level_code(vm, &executable);

            // b. If result is a normal completion and result.[[Value]] is empty, then
            if result.is_ok_and(Value::is_empty) {
                // i. Set result to NormalCompletion(undefined).
                result = Ok(Value::UNDEFINED);
            }
        }

        // 14. Suspend scriptContext and remove it from the execution context stack.
        vm.pop_execution_context();

        // 15. Assert: The execution context stack is not empty.
        assert!(!vm.execution_context_stack_is_empty());

        // FIXME: 16. Resume the context that is now on the top of the execution context stack as the running execution context.

        // 17. Return ? result.
        result
    }

    pub fn run_module(&self, module: Gc<SourceTextModule>) -> ThrowCompletionOr<Gc<Promise>> {
        // FIXME: This is not a entry point as defined in the spec, but is convenient.
        //        To avoid work we use link_and_eval_module however that can already be
        //        dangerous if the vm loaded other modules.
        let evaluation = Root::new(self, self.link_and_eval_module(module.upcast())?);

        self.run_queued_promise_jobs();

        self.run_queued_finalization_registry_cleanup_jobs();

        Ok(evaluation.value())
    }

    /// Enters a frame for a call of `callee_function` that the interpreter runs inline, as Return leaves it: the
    /// frame is linked to the running one through caller_frame, rather than pushed onto the execution context stack.
    /// Returns the callee's context, or None if the interpreter stack has no room for it.
    #[allow(clippy::too_many_arguments)]
    pub fn push_inline_frame(
        &self,
        callee_function: Gc<EcmascriptFunctionObject>,
        callee_executable: Gc<Executable>,
        arguments: &[Value],
        return_pc: u32,
        dst_raw: u32,
        this_value: Value,
        new_target: Option<Gc<Object>>,
        is_construct: bool,
    ) -> Option<NonNull<ExecutionContext>> {
        let passed_argument_count = u32::try_from(arguments.len()).expect("the argument count fits in u32");
        let callee_context_pointer = self.push_inline_frame_without_this(
            callee_function,
            callee_executable,
            arguments,
            passed_argument_count,
            return_pc,
            dst_raw,
            new_target,
            is_construct,
        )?;
        // SAFETY: The context was just pushed.
        self.bind_this_in_inline_frame(callee_function, unsafe { callee_context_pointer.as_ref() }, this_value);
        Some(callee_context_pointer)
    }

    /// The part of push_inline_frame() after pushing the frame.
    pub fn bind_this_in_inline_frame(
        &self,
        callee_function: Gc<EcmascriptFunctionObject>,
        callee_context: &ExecutionContext,
        this_value: Value,
    ) {
        // Bind this if the function uses it.
        if callee_function.uses_this() {
            callee_function.ordinary_call_bind_this(self, callee_context, this_value);
        }

        // Set this value register.
        callee_context
            .register(register::THIS_VALUE)
            .set(callee_context.this_value.get());
    }

    /// Like push_inline_frame(), but leaves `this` unbound. The arguments after the supplied ones, up to
    /// `passed_argument_count` (and the formal parameter count), are undefined.
    #[allow(clippy::too_many_arguments)]
    pub fn push_inline_frame_without_this(
        &self,
        callee_function: Gc<EcmascriptFunctionObject>,
        callee_executable: Gc<Executable>,
        arguments: &[Value],
        passed_argument_count: u32,
        return_pc: u32,
        dst_raw: u32,
        new_target: Option<Gc<Object>>,
        is_construct: bool,
    ) -> Option<NonNull<ExecutionContext>> {
        debug_assert!(self.is_in_current_realm(callee_function.as_function_object_gc()));
        let callee_context = self.allocate_inline_frame(
            callee_executable,
            arguments,
            passed_argument_count,
            callee_function.formal_parameter_count(),
            return_pc,
            dst_raw,
        )?;
        let returns_promise = callee_function.kind() == FunctionKind::Async;
        callee_context.caller_is_construct.set(is_construct || returns_promise);
        callee_context.caller_is_derived_construct.set(false);
        callee_context.returns_promise_to_caller.set(returns_promise);

        // Inlined PrepareForOrdinaryCall (avoids function call overhead on hot path).
        callee_context
            .function
            .set(Some(callee_function.as_function_object_gc()));
        // NB: The context gets its realm and its ScriptOrModule from its function.
        callee_context
            .new_target
            .set(new_target.map_or(Value::UNDEFINED, Value::from_object));
        let environment = callee_function.inline_call_environment(self, new_target);
        callee_context.lexical_environment.set(environment);
        // NB: Only the frame of a function that needs a function environment keeps the field, but a store costs less
        //     than asking.
        callee_context.variable_environment_in_frame.set(environment);

        Some(self.enter_inline_frame(callee_context, callee_executable))
    }

    /// Enters a frame for a call of a builtin written in JavaScript that the interpreter runs inline, like
    /// push_inline_frame() does for ECMAScript functions. The frame is set up like [[Call]] of a built-in function
    /// object sets up its callee context. The builtin must not need a function environment.
    #[allow(clippy::too_many_arguments)]
    pub fn push_builtin_inline_frame(
        &self,
        callee_function: Gc<NativeJavaScriptBackedFunction>,
        callee_executable: Gc<Executable>,
        arguments: &[Value],
        passed_argument_count: u32,
        return_pc: u32,
        dst_raw: u32,
        this_value: Value,
    ) -> Option<NonNull<ExecutionContext>> {
        assert!(!callee_function.function_environment_needed());
        debug_assert!(self.is_in_current_realm(callee_function.as_function_object_gc()));
        let caller_context = self.running_execution_context_ref();
        let callee_context = self.allocate_inline_frame(
            callee_executable,
            arguments,
            passed_argument_count,
            callee_function.shared_data().formal_parameter_count(),
            return_pc,
            dst_raw,
        )?;

        // 10.3.1 [[Call]] ( thisArgument, argumentsList ), https://tc39.es/ecma262/#sec-built-in-function-objects-call-thisargument-argumentslist
        // 4. Set the Function of calleeContext to F.
        callee_context
            .function
            .set(Some(callee_function.as_function_object_gc()));

        // 5. Let calleeRealm be F.[[Realm]].
        // 6. Set the Realm of calleeContext to calleeRealm.
        // NB: The context gets its realm from its function.

        // 7. Set the ScriptOrModule of calleeContext to null.
        // NB: The ScriptOrModule of a context with a native function is null.

        // 8. Perform any necessary implementation-defined initialization of calleeContext.
        // NB: Like NativeFunction's [[Call]], which runs these builtins otherwise.
        callee_context.this_value.set(this_value);
        callee_context.register(register::THIS_VALUE).set(this_value);
        callee_context
            .lexical_environment
            .set(caller_context.lexical_environment.get());

        Some(self.enter_inline_frame(callee_context, callee_executable))
    }

    /// Allocates a frame for an inline call of `callee_executable`, with its arguments and its linkage to the running
    /// frame, which Return uses to get back to it.
    fn allocate_inline_frame(
        &self,
        callee_executable: Gc<Executable>,
        arguments: &[Value],
        passed_argument_count: u32,
        formal_parameter_count: u32,
        return_pc: u32,
        dst_raw: u32,
    ) -> Option<&ExecutionContext> {
        assert!(arguments.len() <= passed_argument_count as usize);
        let stack = self.interpreter_stack();

        let registers_and_locals_count = callee_executable.registers_and_locals_count();
        let constant_count = callee_executable.constant_count();
        let argument_count = passed_argument_count.max(formal_parameter_count);

        let callee_context_pointer = stack.allocate(registers_and_locals_count, constant_count, argument_count)?;
        // SAFETY: The context was just allocated, and stays allocated until the interpreter returns from it or
        // unwinds it.
        let callee_context = unsafe { callee_context_pointer.as_ref() };

        callee_context.set_arguments(arguments);
        callee_context.passed_argument_count.set(passed_argument_count);

        // Set up caller linkage so Return can restore the caller frame.
        callee_context
            .caller_frame
            .set(self.head.running_execution_context.get());
        callee_context.caller_dst_raw.set(dst_raw);
        callee_context.caller_return_pc.set(return_pc);
        Some(callee_context)
    }

    /// Makes a frame allocate_inline_frame() allocated the running one.
    fn enter_inline_frame(
        &self,
        callee_context: &ExecutionContext,
        callee_executable: Gc<Executable>,
    ) -> NonNull<ExecutionContext> {
        let callee_context_pointer = NonNull::from(callee_context);

        // Inline JS-to-JS frames stay out of the VM execution context stack and
        // are tracked through caller_frame instead.
        self.set_running_frame_in_current_realm(callee_context_pointer.as_ptr());

        // Set up execution context fields that run_executable normally does.
        callee_context.executable.set(Some(Executable::head(callee_executable)));

        callee_context_pointer
    }

    /// Leaves the running frame, which the interpreter entered inline, for the frame that called it.
    #[inline(never)]
    pub fn unwind_inline_frame_for_exception(&self) {
        let callee_frame = self.running_execution_context().expect("an inline frame is running");
        // SAFETY: The running context is live until it is deallocated below.
        let caller_frame = unsafe { callee_frame.as_ref() }.caller_frame.get();
        assert!(!caller_frame.is_null());

        self.interpreter_stack().deallocate(callee_frame.as_ptr().cast());
        self.set_running_frame_in_current_realm(caller_frame);
    }

    /// Unwinds to the innermost handler of an exception thrown at `program_counter` in the running frame, leaving
    /// frames the interpreter entered without returning to the runtime.
    ///
    /// Once the VM is interrupted, whatever was thrown becomes the interrupt exception, which no handler catches, not
    /// even a finally block: it unwinds to the native caller, and no script runs on the way.
    pub fn handle_exception(&self, mut program_counter: u32, exception: Value) -> HandleExceptionResponse {
        if self.interrupt_requested() {
            return self.unwind_for_interrupt();
        }

        // An exception that unwinds out to a native caller enters here again in the frame that called it, so remember
        // only where it was first thrown.
        if !self.is_last_throw(exception) {
            self.did_throw(exception, program_counter);
        }

        if let Some(debugger) = self.debugger() {
            let mut exception_will_be_caught = false;
            // The caller frame and return offset of the previous frame that runs an executable.
            let mut previous_context: Option<(*mut ExecutionContext, u32)> = None;
            self.for_each_execution_context_top_to_bottom(|context| {
                let Some(executable) = context.executable.get() else {
                    return ControlFlow::Continue(());
                };

                let mut context_program_counter = context.program_counter.get();
                match previous_context {
                    None => context_program_counter = program_counter,
                    Some((caller_frame, caller_return_pc)) if core::ptr::eq(caller_frame, context) => {
                        context_program_counter = caller_return_pc - 1;
                    }
                    Some(_) => {}
                }
                previous_context = Some((context.caller_frame.get(), context.caller_return_pc.get()));

                let executable = Executable::from_head(executable);
                let mut offset = context_program_counter;
                for _ in 0..executable.exception_handlers().len() {
                    let Some(handler) = executable.exception_handlers_for_offset(offset) else {
                        break;
                    };
                    if handler.catches_exception {
                        exception_will_be_caught = true;
                        return ControlFlow::Break(());
                    }
                    offset = handler.handler_offset;
                }
                ControlFlow::Continue(())
            });

            debugger.pause_on_exception_if_needed(
                self,
                self.current_executable(),
                program_counter,
                exception,
                exception_will_be_caught,
            );
        }

        // NB: The frames stay in place until it is clear where the exception goes, as logging it may run code.
        let mut context_pointer = self
            .running_execution_context()
            .expect("an exception is thrown in a running frame");
        let mut last_frame_to_unwind = None;
        let unwind_to = |frame: NonNull<ExecutionContext>, last_frame_to_unwind: Option<NonNull<ExecutionContext>>| {
            if let Some(last_frame_to_unwind) = last_frame_to_unwind {
                self.interpreter_stack()
                    .deallocate(last_frame_to_unwind.as_ptr().cast());
                self.set_running_frame_in_current_realm(frame.as_ptr());
            }
        };
        loop {
            // SAFETY: The frames are live until they are unwound below.
            let context = unsafe { context_pointer.as_ref() };
            let executable = context.executable.get().expect("a running frame has an executable");
            let executable = Executable::from_head(executable);
            if let Some(handler) = executable.exception_handlers_for_offset(program_counter) {
                unwind_to(context_pointer, last_frame_to_unwind);
                context.register(register::EXCEPTION).set(exception);
                context.program_counter.set(handler.handler_offset);
                if handler.catches_exception {
                    self.forget_throw_site_of(exception);
                    if let Some(debugger) = self.debugger() {
                        debugger.did_finish_exception_propagation(exception);
                    }
                }
                return HandleExceptionResponse::ContinueInThisExecutable;
            }

            // An async function that throws returns its promise to the caller of its inline frame.
            if context.returns_promise_to_caller.get() {
                let returns_to_native_caller = context.returns_to_native_caller.get();
                crate::embedding::completion::log_exception_if_enabled(self, exception);
                // NB: JIT code still returns through the unwound frames. Keep them and what they use in place until it
                //     has, which allocates nothing. Returning the promise frees the memory of them all.
                let defer_gc = DeferGc::new(self);
                self.set_running_frame_in_current_realm(context_pointer.as_ptr());
                self.return_promise_from_running_frame(Err(exception));
                defer_gc.end_without_collecting();
                if returns_to_native_caller {
                    return HandleExceptionResponse::ExitFromExecutable;
                }
                return HandleExceptionResponse::ContinueInThisExecutable;
            }

            // A caller waiting in native code for this frame handles the exception there, after leaving the
            // interpreter.
            if context.returns_to_native_caller.get() {
                unwind_to(context_pointer, last_frame_to_unwind);
                context.register(register::EXCEPTION).set(exception);
                return HandleExceptionResponse::ExitFromExecutable;
            }

            // If we're in an inline frame, unwind to the caller and try its handlers.
            if let Some(caller_frame) = NonNull::new(context.caller_frame.get()) {
                // The caller's return address is one past the Call instruction, and handler ranges exclude their end
                // offset, so look up the handler for an offset inside the Call.
                program_counter = context.caller_return_pc.get() - 1;
                last_frame_to_unwind = Some(context_pointer);
                context_pointer = caller_frame;
                continue;
            }

            unwind_to(context_pointer, last_frame_to_unwind);
            context.register(register::EXCEPTION).set(exception);
            if self.run_executable_depth().get() == 1
                && let Some(debugger) = self.debugger()
            {
                debugger.did_finish_exception_propagation(exception);
            }
            return HandleExceptionResponse::ExitFromExecutable;
        }
    }

    /// Like handle_exception() for a thrown interrupt: leaves frames the interpreter entered, up to one that a native
    /// caller waits for. A native caller that goes on to run code gets the same exception, as the VM stays interrupted.
    #[cold]
    #[inline(never)]
    fn unwind_for_interrupt(&self) -> HandleExceptionResponse {
        let exception = self.interrupt_exception();
        loop {
            let context_pointer = self
                .running_execution_context()
                .expect("an exception is thrown in a running frame");
            // SAFETY: The running context is live until it is deallocated below.
            let context = unsafe { context_pointer.as_ref() };
            let caller_frame = context.caller_frame.get();
            if context.returns_to_native_caller.get() || caller_frame.is_null() {
                context.register(register::EXCEPTION).set(exception);
                return HandleExceptionResponse::ExitFromExecutable;
            }
            self.interpreter_stack().deallocate(context_pointer.as_ptr().cast());
            self.set_running_frame_in_current_realm(caller_frame);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandleExceptionResponse {
    ExitFromExecutable,
    ContinueInThisExecutable,
}
