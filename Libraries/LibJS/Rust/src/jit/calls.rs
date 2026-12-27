/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Calls from JIT code: the call instructions it leaves to the runtime, and the runtime functions its direct calls,
//! the call stub and its call intrinsics use.

use core::ptr::NonNull;

use libjs_abi::register;
use libjs_jit::ir::{DateGetter, Float64Function};
use libjs_runtime_macros::{jit_abi, jit_function_address, jit_function_signature};

use super::code::EntryStatus;
use super::entry_exit::{can_enter_jit_code, enter_jit_code};
use super::helper_calls::signature_is;
use super::{frame_of, visit_frames_above};
use crate::bytecode::encoding::Operand;
use crate::bytecode::executable::{Executable, PropertyLookupCache};
use crate::bytecode::instruction::OpCode;
use crate::bytecode::instruction_at;
use crate::bytecode::op;
use crate::bytecode::operand::Register;
use crate::bytecode::property_access::{
    Got, TakeAccessors, cached_property_slot, call_cached_getter, get_after_property_cache_miss_as,
    remember_vm_cache_get,
};
use crate::gc::root::MarkedVec;
use crate::interpreter::runtime_functions::{SlowPathControl, asm_try, handle_asm_exception};
use crate::interpreter::slow_paths::calls::{
    ArgumentStorage, CallType, call_with_spread_of_rest_parameter, execute_call_with_arguments, field_initializer,
    record_callback, super_call_with_arguments, throw_if_needed_for_call,
};
use crate::interpreter::slow_paths::feedback::record_forwarded_call;
use crate::interpreter::slow_paths::property_access::call_found_getter_from_jit;
use crate::interpreter::slow_paths::{self, throw_error};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::execution_context::ExecutionContext;
use crate::layout::feedback::CallFeedbackForwarding;
use crate::layout::function_object::{EcmascriptFunctionObject, FunctionObject, NativeFunction, RawNativeFunction};
use crate::layout::object::{IndexedStorageKind, Object};
use crate::layout::value::Value;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::abstract_operations::{
    call_function_object, create_unmapped_arguments_object, function_object_as_object, length_of_array_like,
    throw_if_too_many_arguments,
};
use crate::runtime::array::Array;
use crate::runtime::bound_function::BoundFunction;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::ecmascript_function_object::{as_ecmascript_function_object, value_as_ecmascript_function_object};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_prototype::{self, with_list_from_array_like};
use crate::runtime::iterator::get_iterator_values;
use crate::runtime::math_object;
use crate::runtime::native_javascript_backed_function::NativeJavaScriptBackedFunction;
use crate::runtime::property_attributes::DEFAULT_ATTRIBUTES;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::proxy_object::ProxyObject;
use crate::runtime::reflect_object;
use crate::runtime::shared_function_instance_data::{ConstructorKind, FunctionKind, ThisMode};
use crate::runtime::symbol_prototype::SymbolPrototype;
use crate::runtime::temporal::now::system_utc_epoch_milliseconds;
use crate::runtime::value_conversions;
use crate::runtime::{date, date_prototype};

/// Calls through Function.prototype.call/apply and bound functions are unwrapped this many times before the generic
/// call machinery takes over.
const MAX_JIT_CALL_UNWRAP_DEPTH: u32 = 4;

/// Where the result of a call from JIT code goes once the callee returns.
struct JitCallSite {
    frame: NonNull<ExecutionContext>,
    pc: u32,
    return_pc: u32,
    dst: u32,
}

impl JitCallSite {
    fn store_result(&self, value: Value) -> SlowPathControl {
        frame_of(self.frame).slots()[self.dst as usize].set(value);
        SlowPathControl::continue_at(self.return_pc)
    }
}

fn throw_call_stack_size_exceeded(vm: &Vm, pc: u32) -> SlowPathControl {
    throw_error(vm, pc, ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[])
}

/// Finishes a call from JIT code after the interpreter (or the callee's JIT code) is done with the callee frame: either
/// the callee returned into the call site's frame, or an exception stopped at the callee frame.
fn finish_call_from_jit(vm: &Vm, frame: NonNull<ExecutionContext>, pc: u32, return_pc: u32) -> SlowPathControl {
    let running = vm.running_execution_context().expect("a frame is running");
    if running == frame {
        return SlowPathControl::continue_at(return_pc);
    }
    let running_ref = frame_of(running);
    assert!(running_ref.returns_to_native_caller.get());
    assert_eq!(running_ref.caller_frame.get(), frame.as_ptr());
    let exception = running_ref.register(register::EXCEPTION).get();
    assert!(exception != Value::EMPTY);
    vm.unwind_inline_frame_for_exception();
    handle_asm_exception(vm, pc, exception)
}

/// Runs the frame pushed for a call from JIT code, the running execution context, to completion in its JIT code or
/// the interpreter, and finishes the call.
fn run_callee_frame_from_jit(vm: &Vm, site: &JitCallSite, callee_frame: NonNull<ExecutionContext>) -> SlowPathControl {
    frame_of(callee_frame).returns_to_native_caller.set(true);
    let executable = Executable::from_head(
        frame_of(callee_frame)
            .executable
            .get()
            .expect("the callee frame runs an executable"),
    );
    if can_enter_jit_code(vm, &executable) {
        let result = enter_jit_code(vm, callee_frame);
        match result.status {
            EntryStatus::Returned => {
                vm.return_from_running_frame(Value::from_bits(result.value));
                return finish_call_from_jit(vm, site.frame, site.pc, site.return_pc);
            }
            EntryStatus::ExitInterpreter => return finish_call_from_jit(vm, site.frame, site.pc, site.return_pc),
            EntryStatus::Resume => {}
        }
    } else {
        super::tier_up::charge_call_from_compiled_code(vm, &executable);
    }
    vm.run_running_frame_in_interpreter();
    finish_call_from_jit(vm, site.frame, site.pc, site.return_pc)
}

/// Calls an ECMAScript function the way the interpreter's call fast path does, in an inline frame linked to the call
/// site's frame, and runs it to completion in its JIT code or the interpreter.
fn call_ecmascript_function_from_jit(
    vm: &Vm,
    site: &JitCallSite,
    function: Gc<EcmascriptFunctionObject>,
    this_value: Value,
    arguments: &[Value],
) -> SlowPathControl {
    if vm.did_reach_stack_space_limit() {
        return throw_call_stack_size_exceeded(vm, site.pc);
    }
    let executable = function.inline_call_executable();
    let argument_count = u32::try_from(arguments.len()).expect("the argument count fits in u32");
    let Some(callee_frame) = vm.push_inline_frame_without_this(
        function,
        executable,
        arguments,
        argument_count,
        site.return_pc,
        site.dst,
        None,
        false,
    ) else {
        return throw_call_stack_size_exceeded(vm, site.pc);
    };
    vm.bind_this_in_inline_frame(function, frame_of(callee_frame), this_value);
    run_callee_frame_from_jit(vm, site, callee_frame)
}

/// Calls a builtin written in JavaScript the way the interpreter's call slow path does, in an inline frame linked to
/// the call site's frame, and runs it to completion in its JIT code or the interpreter. Returns None for builtins the
/// interpreter cannot call inline.
fn call_builtin_from_jit(
    vm: &Vm,
    site: &JitCallSite,
    builtin: Gc<NativeJavaScriptBackedFunction>,
    this_value: Value,
    arguments: &[Value],
) -> Option<SlowPathControl> {
    if !vm.is_in_current_realm(builtin.as_function_object_gc()) {
        return None;
    }
    let executable = builtin.inline_call_executable(vm)?;
    record_callback(vm, frame_of(site.frame), site.pc, builtin, arguments);
    if vm.did_reach_stack_space_limit() {
        return Some(throw_call_stack_size_exceeded(vm, site.pc));
    }
    let argument_count = u32::try_from(arguments.len()).expect("the argument count fits in u32");
    let Some(callee_frame) = vm.push_builtin_inline_frame(
        builtin,
        executable,
        arguments,
        argument_count,
        site.return_pc,
        site.dst,
        this_value,
    ) else {
        return Some(throw_call_stack_size_exceeded(vm, site.pc));
    };
    Some(run_callee_frame_from_jit(vm, site, callee_frame))
}

/// Whether constructs from JIT code with `function` as the constructor run its bytecode in an inline frame.
fn constructs_in_inline_frame(vm: &Vm, function: Gc<EcmascriptFunctionObject>) -> bool {
    function.kind() == FunctionKind::Normal
        && function.has_constructor()
        && vm.is_in_current_realm(function.as_function_object_gc())
        && function.bytecode_executable().is_some()
}

/// The frame of a construct from JIT code, pushed by push_construct_frame() and running next.
struct PushedConstruct {
    callee_frame: NonNull<ExecutionContext>,
    /// The this value of a base constructor.
    this_argument: Option<Gc<Object>>,
    /// Whether the this value of a derived constructor is in its frame (see
    /// ExecutionContext::caller_is_derived_construct).
    this_is_in_frame: bool,
    constructor_environment: Gc<crate::layout::environment::Environment>,
}

// 10.2.2 [[Construct]] ( argumentsList, newTarget ), https://tc39.es/ecma262/#sec-ecmascript-function-objects-construct-argumentslist-newtarget
/// Steps 2 to 7 of a construct with an ECMAScript function from JIT code: pushes its frame, an inline frame linked to
/// the call site's frame like a call, which runs next.
fn push_construct_frame(
    vm: &Vm,
    site: &JitCallSite,
    function: Gc<EcmascriptFunctionObject>,
    new_target: Gc<FunctionObject>,
    arguments: &[Value],
) -> Result<PushedConstruct, SlowPathControl> {
    if vm.did_reach_stack_space_limit() {
        return Err(throw_call_stack_size_exceeded(vm, site.pc));
    }

    // 2. Let kind be F.[[ConstructorKind]].
    let kind = function.constructor_kind();

    // 3. If kind is base, then
    let mut this_argument = None;
    if kind == ConstructorKind::Base {
        // a. Let thisArgument be ? OrdinaryCreateFromConstructor(newTarget, "%Object.prototype%").
        // NB: With room for the properties the constructor is known to add.
        match Object::create_from_constructor_for_construct(vm, new_target, function.shared_data()) {
            Ok(object) => this_argument = Some(object),
            Err(throw) => return Err(handle_asm_exception(vm, site.pc, throw.value())),
        }
    }

    // 4. Let calleeContext be PrepareForOrdinaryCall(F, newTarget).
    // NB: The frame of a base constructor does not use the construct return rule of Return; steps 10 to 17 are in
    //     finish_construct().
    // NB: The prototype lookup above may have run code and collected garbage, which may have flushed the
    //     constructor's code (see `bytecode::flushing`).
    let executable = match function.compiled_executable(vm) {
        Ok(executable) => executable,
        Err(throw) => return Err(handle_asm_exception(vm, site.pc, throw.value())),
    };
    let argument_count = u32::try_from(arguments.len()).expect("the argument count fits in u32");
    let Some(callee_frame) = vm.push_inline_frame_without_this(
        function,
        executable,
        arguments,
        argument_count,
        site.return_pc,
        site.dst,
        Some(function_object_as_object(new_target)),
        false,
    ) else {
        return Err(throw_call_stack_size_exceeded(vm, site.pc));
    };
    let callee_frame_ref = frame_of(callee_frame);
    // NB: The frame of a derived constructor without an environment for `this` has the this value, which step 15
    //     needs after the frame is gone. Returning undefined from the frame returns it instead (see
    //     ExecutionContext::caller_is_derived_construct).
    let this_is_in_frame =
        kind == ConstructorKind::Derived && !function.shared_data().function_environment_has_this_binding();
    callee_frame_ref.caller_is_construct.set(this_is_in_frame);
    callee_frame_ref.caller_is_derived_construct.set(this_is_in_frame);

    // 6. If kind is base, then
    if let Some(this_argument) = this_argument {
        // a. Perform OrdinaryCallBindThis(F, calleeContext, thisArgument).
        vm.bind_this_in_inline_frame(function, callee_frame_ref, Value::from_object(this_argument));

        // b. Let initializeResult be Completion(InitializeInstanceElements(thisArgument, F)).
        // c. If initializeResult is an abrupt completion, then
        //    i. Remove calleeContext from the execution context stack and restore callerContext as the running execution context.
        //    ii. Return ? initializeResult.
        // NB: The bytecode of the constructor does this before anything else.
    }

    // 7. Let constructorEnv be the LexicalEnvironment of calleeContext.
    let constructor_environment = callee_frame_ref
        .lexical_environment
        .get()
        .expect("a constructor runs in an environment");

    Ok(PushedConstruct {
        callee_frame,
        this_argument,
        this_is_in_frame,
        constructor_environment,
    })
}

/// Steps 11 to 17 of a construct from JIT code (see push_construct_frame()), once its frame returned the value now in
/// the call site's destination slot.
fn finish_construct(
    vm: &Vm,
    site: &JitCallSite,
    this_argument: Option<Gc<Object>>,
    this_is_in_frame: bool,
    constructor_environment: Option<Gc<crate::layout::environment::Environment>>,
    control: SlowPathControl,
) -> SlowPathControl {
    // 11. Assert: result is a return completion.
    let result_slot = &frame_of(site.frame).slots()[site.dst as usize];
    let result = result_slot.get();

    // 12. If Type(result.[[Value]]) is Object, return result.[[Value]].
    if result.is_object() {
        return control;
    }

    // 13. If kind is base, return thisArgument.
    if let Some(this_argument) = this_argument {
        result_slot.set(Value::from_object(this_argument));
        return control;
    }

    // OPTIMIZATION: The frame returned its this value for undefined, which is empty if it is not initialized.
    if this_is_in_frame && result.is_empty() {
        result_slot.set(Value::UNDEFINED);
        return throw_error(
            vm,
            site.pc,
            ErrorKind::ReferenceError,
            ErrorType::ThisHasNotBeenInitialized,
            &[],
        );
    }

    // 14. If result.[[Value]] is not undefined, throw a TypeError exception.
    if !result.is_undefined() {
        return throw_error(
            vm,
            site.pc,
            ErrorKind::TypeError,
            ErrorType::DerivedConstructorReturningInvalidValue,
            &[],
        );
    }

    // 15. Let thisBinding be ? constructorEnv.GetThisBinding().
    let constructor_environment =
        constructor_environment.expect("a frame without the this value has an environment for it");
    let this_binding = match constructor_environment.get_this_binding(vm) {
        Ok(this_binding) => this_binding,
        Err(throw) => return handle_asm_exception(vm, site.pc, throw.value()),
    };

    // 16. Assert: Type(thisBinding) is Object.
    debug_assert!(this_binding.is_object());

    // 17. Return thisBinding.
    result_slot.set(this_binding);
    control
}

// 10.2.2 [[Construct]] ( argumentsList, newTarget ), https://tc39.es/ecma262/#sec-ecmascript-function-objects-construct-argumentslist-newtarget
/// Constructs with an ECMAScript function as the new target, in an inline frame linked to the call site's frame like a
/// call.
fn construct_ecmascript_function_from_jit(
    vm: &Vm,
    site: &JitCallSite,
    function: Gc<EcmascriptFunctionObject>,
    new_target: Gc<FunctionObject>,
    arguments: &[Value],
) -> SlowPathControl {
    let pushed = match push_construct_frame(vm, site, function, new_target, arguments) {
        Ok(pushed) => pushed,
        Err(control) => return control,
    };

    // 8. Let result be Completion(OrdinaryCallEvaluateBody(F, argumentsList)).
    // 9. Remove calleeContext from the execution context stack and restore callerContext as the running execution context.
    // 10. If result is a throw completion, then
    //     a. Return ? result.
    let control = run_callee_frame_from_jit(vm, site, pushed.callee_frame);
    if !control.continues_in_frame() {
        return control;
    }
    finish_construct(
        vm,
        site,
        pushed.this_argument,
        pushed.this_is_in_frame,
        Some(pushed.constructor_environment),
        control,
    )
}

/// Calls `callee` from JIT code. Calls of ECMAScript functions avoid the generic call machinery, and calls through
/// bound functions and Function.prototype.call/apply call their target directly. Returns nothing if the caller should
/// make the call through the generic call machinery instead, which only happens before anything observable was done.
fn call_from_jit(
    vm: &Vm,
    site: &JitCallSite,
    callee: Value,
    this_value: Value,
    arguments: &[Value],
    unwrap_depth: u32,
) -> Option<SlowPathControl> {
    if !callee.is_object() {
        return None;
    }
    if let Some(function) = value_as_ecmascript_function_object(callee) {
        if (function.can_inline_call() || function.can_inline_async_call())
            && vm.is_in_current_realm(function.as_function_object_gc())
        {
            return Some(call_ecmascript_function_from_jit(
                vm, site, function, this_value, arguments,
            ));
        }
        return None;
    }
    if unwrap_depth >= MAX_JIT_CALL_UNWRAP_DEPTH {
        return None;
    }
    call_other_function_from_jit(vm, site, callee, this_value, arguments, unwrap_depth)
}

/// The part of call_from_jit() for callees that are not ECMAScript functions.
#[inline(never)]
fn call_other_function_from_jit(
    vm: &Vm,
    site: &JitCallSite,
    callee: Value,
    this_value: Value,
    arguments: &[Value],
    unwrap_depth: u32,
) -> Option<SlowPathControl> {
    let callee_object = callee.as_object();
    if let Some(builtin) = callee_object.downcast::<NativeJavaScriptBackedFunction>() {
        return call_builtin_from_jit(vm, site, builtin, this_value, arguments);
    }
    if let Some(function) = callee_object.downcast::<RawNativeFunction>() {
        // NB: The builtins below forward their calls. Which builtin the function is, if any, is read once for all of
        //     them, as every other raw native function the code calls generically comes this way too. They take
        //     their steps in their own realm, like the errors they throw, so this forwards only the calls of those of
        //     the current realm. Others are native calls like any other.
        let native_function = function.native_function(vm).map(|pointer| pointer as usize);
        let is = |builtin: RawNativeFunctionPointer| {
            native_function == builtin.map(|pointer| pointer as usize) && Some(function.realm()) == vm.current_realm()
        };
        if is(function_prototype::CALL_FUNCTION) {
            // 20.2.3.3 Function.prototype.call ( thisArg, ...args ), https://tc39.es/ecma262/#sec-function.prototype.call
            if !this_value.is_function() {
                return None;
            }
            if unwrap_depth == 0 {
                record_forwarded_call(
                    vm,
                    frame_of(site.frame),
                    site.pc,
                    callee.as_cell(),
                    this_value.as_cell(),
                    CallFeedbackForwarding::Call,
                    arguments.len().saturating_sub(1),
                );
            }
            let target_this = arguments.first().copied().unwrap_or(Value::UNDEFINED);
            let rest = arguments.get(1..).unwrap_or(&[]);
            return call_from_jit(vm, site, this_value, target_this, rest, unwrap_depth + 1);
        }

        if is(function_prototype::APPLY_FUNCTION) {
            // 20.2.3.1 Function.prototype.apply ( thisArg, argArray ), https://tc39.es/ecma262/#sec-function.prototype.apply
            if !this_value.is_function() {
                return None;
            }
            let target_this = arguments.first().copied().unwrap_or(Value::UNDEFINED);
            let argument_array = arguments.get(1).copied().unwrap_or(Value::UNDEFINED);
            if argument_array.is_nullish() {
                return call_from_jit(vm, site, this_value, target_this, &[], unwrap_depth + 1);
            }
            return call_with_array_like_from_jit(
                vm,
                site,
                callee,
                this_value,
                target_this,
                argument_array,
                unwrap_depth,
            );
        }

        if is(reflect_object::APPLY_FUNCTION) {
            // 28.1.1 Reflect.apply ( target, thisArgument, argumentsList ), https://tc39.es/ecma262/#sec-reflect.apply
            let target = arguments.first().copied().unwrap_or(Value::UNDEFINED);
            if !target.is_function() {
                return None;
            }
            let target_this = arguments.get(1).copied().unwrap_or(Value::UNDEFINED);
            let argument_array = arguments.get(2).copied().unwrap_or(Value::UNDEFINED);
            return call_with_array_like_from_jit(vm, site, callee, target, target_this, argument_array, unwrap_depth);
        }

        if is(reflect_object::CONSTRUCT_FUNCTION) {
            return construct_through_reflect_from_jit(vm, site, callee, arguments, unwrap_depth);
        }
    }

    if let Some(bound_function) = callee_object.downcast::<BoundFunction>() {
        // 10.4.1.1 [[Call]] ( thisArgument, argumentsList ), https://tc39.es/ecma262/#sec-bound-function-exotic-objects-call-thisargument-argumentslist
        let target = Value::from_object(bound_function.bound_target_function());
        let bound_argument_count = bound_function.bound_arguments_count();
        if unwrap_depth == 0 {
            record_forwarded_call(
                vm,
                frame_of(site.frame),
                site.pc,
                callee.as_cell(),
                target.as_cell(),
                CallFeedbackForwarding::Bound,
                bound_argument_count + arguments.len(),
            );
        }
        if bound_argument_count == 0 {
            return call_from_jit(
                vm,
                site,
                target,
                bound_function.bound_this(),
                arguments,
                unwrap_depth + 1,
            );
        }
        let mut argument_list = ArgumentStorage::empty();
        argument_list.fill(vm, bound_argument_count + arguments.len(), |slots| {
            let (bound_slots, argument_slots) = slots.split_at_mut(bound_argument_count);
            for (index, slot) in bound_slots.iter_mut().enumerate() {
                *slot = bound_function.bound_argument(index);
            }
            argument_slots.copy_from_slice(arguments);
        });
        return call_from_jit(
            vm,
            site,
            target,
            bound_function.bound_this(),
            &argument_list.values(),
            unwrap_depth + 1,
        );
    }

    if let Some(function) = callee_object.downcast::<NativeFunction>() {
        return Some(
            match call_function_object(vm, function.upcast(), this_value, arguments) {
                Ok(value) => site.store_result(value),
                Err(throw) => handle_asm_exception(vm, site.pc, throw.value()),
            },
        );
    }

    None
}

/// Calls `function` with `target_this` and the elements of the array-like `argument_array` as the arguments, as
/// Function.prototype.apply and Reflect.apply (the callee) do, from JIT code. Returns nothing, having done nothing
/// observable, where `argument_array` is no object, which both throw for, so that the generic call throws.
fn call_with_array_like_from_jit(
    vm: &Vm,
    site: &JitCallSite,
    callee: Value,
    function: Value,
    target_this: Value,
    argument_array: Value,
    unwrap_depth: u32,
) -> Option<SlowPathControl> {
    if !argument_array.is_object() {
        return None;
    }
    let array_like = argument_array.as_object();

    // NB: From here on, reading the argument list may run JS code, so the call cannot fall back to the
    //     generic slow path anymore.
    let length = match length_of_array_like(vm, &array_like) {
        Ok(length) => length,
        Err(throw) => return Some(handle_asm_exception(vm, site.pc, throw.value())),
    };
    if let Err(throw) = throw_if_too_many_arguments(vm, length) {
        return Some(handle_asm_exception(vm, site.pc, throw.value()));
    }
    if unwrap_depth == 0 {
        record_forwarded_call(
            vm,
            frame_of(site.frame),
            site.pc,
            callee.as_cell(),
            function.as_cell(),
            CallFeedbackForwarding::Apply,
            usize::try_from(length).unwrap_or(usize::MAX),
        );
    }
    let control = with_list_from_array_like(vm, &array_like, length, |arguments| {
        call_from_jit_or_generic(vm, site, function, target_this, arguments, unwrap_depth + 1)
    });
    Some(control.unwrap_or_else(|throw| handle_asm_exception(vm, site.pc, throw.value())))
}

// 28.1.2 Reflect.construct ( target, argumentsList [ , newTarget ] ), https://tc39.es/ecma262/#sec-reflect.construct
/// Reflect.construct (the callee) of an ECMAScript constructor that constructs in an inline frame, with itself as the
/// new target, from JIT code. Returns nothing, having done nothing observable, for other calls and for argument lists
/// that are no objects, which the generic call makes.
fn construct_through_reflect_from_jit(
    vm: &Vm,
    site: &JitCallSite,
    callee: Value,
    arguments: &[Value],
    unwrap_depth: u32,
) -> Option<SlowPathControl> {
    let target = arguments.first().copied().unwrap_or(Value::UNDEFINED);
    let argument_array = arguments.get(1).copied().unwrap_or(Value::UNDEFINED);
    if arguments.get(2).is_some_and(|new_target| *new_target != target) {
        return None;
    }
    let constructor =
        value_as_ecmascript_function_object(target).filter(|function| constructs_in_inline_frame(vm, *function))?;
    if !argument_array.is_object() {
        return None;
    }
    let array_like = argument_array.as_object();

    // NB: From here on, reading the argument list may run JS code, so the call cannot fall back to the
    //     generic slow path anymore.
    let length = match length_of_array_like(vm, &array_like) {
        Ok(length) => length,
        Err(throw) => return Some(handle_asm_exception(vm, site.pc, throw.value())),
    };
    if let Err(throw) = throw_if_too_many_arguments(vm, length) {
        return Some(handle_asm_exception(vm, site.pc, throw.value()));
    }
    if unwrap_depth == 0 {
        record_forwarded_call(
            vm,
            frame_of(site.frame),
            site.pc,
            callee.as_cell(),
            target.as_cell(),
            CallFeedbackForwarding::Construct,
            usize::try_from(length).unwrap_or(usize::MAX),
        );
    }
    let control = with_list_from_array_like(vm, &array_like, length, |arguments| {
        construct_ecmascript_function_from_jit(vm, site, constructor, constructor.as_function_object_gc(), arguments)
    });
    Some(control.unwrap_or_else(|throw| handle_asm_exception(vm, site.pc, throw.value())))
}

/// Like call_from_jit(), but makes the call through the generic call machinery if call_from_jit() does not.
fn call_from_jit_or_generic(
    vm: &Vm,
    site: &JitCallSite,
    callee: Value,
    this_value: Value,
    arguments: &[Value],
    unwrap_depth: u32,
) -> SlowPathControl {
    if let Some(control) = call_from_jit(vm, site, callee, this_value, arguments, unwrap_depth) {
        return control;
    }
    match execute_call_with_arguments(CallType::Call, vm, callee, this_value, arguments) {
        Ok(result) => site.store_result(result),
        Err(throw) => handle_asm_exception(vm, site.pc, throw.value()),
    }
}

/// Store the result of a generic call or run the frame the slow path pushed. The caller's JIT code
/// waits here until the call completes.
fn finish_generic_call(vm: &Vm, site: &JitCallSite, control: SlowPathControl, result: Value) -> SlowPathControl {
    if control.continues_in_frame() {
        frame_of(site.frame).slots()[site.dst as usize].set(result);
    } else if control == SlowPathControl::ENTER_FRAME {
        let callee = vm.running_execution_context().expect("the callee is running");
        return run_callee_frame_from_jit(vm, site, callee);
    }
    control
}

/// `i64 libjs_jit_call(VM*, ExecutionContext*, u32 pc)`: runs the call instruction at `pc` of the frame, the running
/// execution context, to completion, writes its result into its destination slot, and returns a slow path control
/// word.
///
/// # Safety
///
/// JIT code calls this with its VM, its frame and the pc of one of its executable's call instructions.
#[jit_abi]
pub unsafe extern "C" fn libjs_jit_call(vm: *const Vm, frame: *mut ExecutionContext, pc: u32) -> i64 {
    // SAFETY: JIT code passes live pointers.
    let vm = unsafe { &*vm };
    let frame = NonNull::new(frame).expect("JIT code passes its frame");
    assert_eq!(vm.running_execution_context(), Some(frame));
    let frame_ref = frame_of(frame);
    frame_ref.program_counter.set(pc);
    let executable = Executable::from_head(frame_ref.executable.get().expect("the frame runs an executable"));
    let slots = frame_ref.slots();
    let load = |operand: Operand| slots[operand.0 as usize].get();
    let opcode = executable.bytecode()[pc as usize];

    macro_rules! instruction {
        ($op:ident) => {
            instruction_at::<op::$op>(&executable, pc)
        };
    }
    let site = |dst: Operand, length: u32| JitCallSite {
        frame,
        pc,
        return_pc: pc + length,
        dst: dst.0.into(),
    };

    let control = match opcode {
        _ if opcode == OpCode::Call as u8 => {
            let call = instruction!(Call);
            let site = site(call.dst, call.length());
            let operands = call.arguments();
            let mut storage = ArgumentStorage::empty();
            storage.fill_from(vm, operands.iter().map(|operand| load(*operand)));
            let arguments = storage.values();
            let callee = load(call.callee);
            let this_value = load(call.this_value);
            if let Some(control) = call_from_jit(vm, &site, callee, this_value, &arguments, 0) {
                return control.to_bits();
            }
            let mut values = op::CallValues {
                dst: Value::EMPTY,
                callee,
                this_value,
                arguments: [],
            };
            let control = slow_paths::calls::call_impl(vm, pc, call, &mut values, &arguments);
            finish_generic_call(vm, &site, control, values.dst)
        }
        _ if opcode == OpCode::CallConstruct as u8 => {
            let call = instruction!(CallConstruct);
            let site = site(call.dst, call.length());
            let operands = call.arguments();
            let mut storage = ArgumentStorage::empty();
            storage.fill_from(vm, operands.iter().map(|operand| load(*operand)));
            construct_from_jit(vm, &site, call, load(call.callee), &storage.values())
        }
        _ if opcode == OpCode::SuperCall as u8 => {
            let call = instruction!(SuperCall);
            let site = site(call.dst, call.length());
            let operands = call.arguments();
            let mut storage = ArgumentStorage::empty();
            storage.fill_from(vm, operands.iter().map(|operand| load(*operand)));
            let arguments = storage.values();
            let super_constructor = load(call.super_constructor);
            super_call_from_jit(vm, &site, call.call_feedback, super_constructor, &arguments)
        }
        _ if opcode == OpCode::SuperCallWithForwardedArguments as u8 => {
            let call = instruction!(SuperCallWithForwardedArguments);
            let site = site(call.dst, op::SuperCallWithForwardedArguments::LENGTH);
            let mut storage = ArgumentStorage::empty();
            storage.fill_from_passed_arguments(vm, frame_ref);
            let arguments = storage.values();
            let super_constructor = load(call.super_constructor);
            super_call_from_jit(vm, &site, call.call_feedback, super_constructor, &arguments)
        }
        _ if opcode == OpCode::CallFieldInitializer as u8 => {
            let call = instruction!(CallFieldInitializer);
            let site = site(call.dst, op::CallFieldInitializer::LENGTH);
            let initializer = Value::from_object(field_initializer(vm, call.index));
            call_from_jit_or_generic(vm, &site, initializer, load(call.object), &[], 0)
        }
        _ if opcode == OpCode::CallDirectEval as u8 => {
            let call = instruction!(CallDirectEval);
            let site = site(call.dst, call.length());
            let operands = call.arguments();
            let mut storage = ArgumentStorage::empty();
            storage.fill_from(vm, operands.iter().map(|operand| load(*operand)));
            let arguments = storage.values();
            let mut values = op::CallDirectEvalValues {
                dst: Value::EMPTY,
                callee: load(call.callee),
                this_value: load(call.this_value),
                arguments: [],
            };
            let control = slow_paths::call_direct_eval(vm, pc, call, &mut values, &arguments);
            finish_generic_call(vm, &site, control, values.dst)
        }
        _ if opcode == OpCode::CallWithArgumentArray as u8 => {
            let call = instruction!(CallWithArgumentArray);
            let site = site(call.dst, op::CallWithArgumentArray::LENGTH);
            let mut values = op::CallWithArgumentArrayValues {
                dst: Value::EMPTY,
                callee: load(call.callee),
                this_value: load(call.this_value),
                arguments: load(call.arguments),
            };
            let control = slow_paths::call_with_argument_array(vm, pc, call, &mut values);
            finish_generic_call(vm, &site, control, values.dst)
        }
        _ if opcode == OpCode::CallWithRestArguments as u8 => {
            let call = instruction!(CallWithRestArguments);
            let site = site(call.dst, op::CallWithRestArguments::LENGTH);
            let callee = load(call.callee);
            let this_value = load(call.this_value);
            slow_paths::feedback::record_call(
                vm,
                call.call_feedback,
                callee,
                crate::bytecode::feedback::call_feedback_flags::NONE,
            );
            call_with_spread_of_rest_parameter(vm, pc, call.rest_index, load(call.rest), |arguments| {
                if let Err(throw) = throw_if_needed_for_call(vm, callee, CallType::Call) {
                    return handle_asm_exception(vm, pc, throw.value());
                }
                call_from_jit_or_generic(vm, &site, callee, this_value, arguments, 0)
            })
        }
        _ if opcode == OpCode::CallDirectEvalWithArgumentArray as u8 => {
            let call = instruction!(CallDirectEvalWithArgumentArray);
            let site = site(call.dst, op::CallDirectEvalWithArgumentArray::LENGTH);
            let mut values = op::CallDirectEvalWithArgumentArrayValues {
                dst: Value::EMPTY,
                callee: load(call.callee),
                this_value: load(call.this_value),
                arguments: load(call.arguments),
            };
            let control = slow_paths::call_direct_eval_with_argument_array(vm, pc, call, &mut values);
            finish_generic_call(vm, &site, control, values.dst)
        }
        _ if opcode == OpCode::CallConstructWithArgumentArray as u8 => {
            let call = instruction!(CallConstructWithArgumentArray);
            let site = site(call.dst, op::CallConstructWithArgumentArray::LENGTH);
            let mut values = op::CallConstructWithArgumentArrayValues {
                dst: Value::EMPTY,
                callee: load(call.callee),
                arguments: load(call.arguments),
            };
            let control = slow_paths::call_construct_with_argument_array(vm, pc, call, &mut values);
            finish_generic_call(vm, &site, control, values.dst)
        }
        _ if opcode == OpCode::SuperCallWithArgumentArray as u8 => {
            let call = instruction!(SuperCallWithArgumentArray);
            let site = site(call.dst, op::SuperCallWithArgumentArray::LENGTH);
            let mut values = op::SuperCallWithArgumentArrayValues {
                dst: Value::EMPTY,
                super_constructor: load(call.super_constructor),
                arguments: load(call.arguments),
            };
            let control = slow_paths::super_call_with_argument_array(vm, pc, call, &mut values);
            finish_generic_call(vm, &site, control, values.dst)
        }
        _ => unreachable!("libjs_jit_call runs call instructions only"),
    };
    control.to_bits()
}

/// Runs the CallConstruct instruction `call` at the site with `callee` and `arguments` to completion, like
/// `libjs_jit_call()` does.
fn construct_from_jit(
    vm: &Vm,
    site: &JitCallSite,
    call: &op::CallConstruct,
    callee: Value,
    arguments: &[Value],
) -> SlowPathControl {
    if let Some(function) = value_as_ecmascript_function_object(callee)
        && constructs_in_inline_frame(vm, function)
    {
        return construct_ecmascript_function_from_jit(vm, site, function, function.as_function_object_gc(), arguments);
    }
    let mut values = op::CallConstructValues {
        dst: Value::EMPTY,
        callee,
        arguments: [],
    };
    let control = slow_paths::calls::call_construct_impl(vm, site.pc, call, &mut values, arguments);
    finish_generic_call(vm, site, control, values.dst)
}

/// Steps 1, 2, 5 and 6 of the evaluation of `super(...)` from JIT code. A super constructor that is an ECMAScript
/// function constructs in an inline frame linked to the call site's frame, like a construct. BindThisFromSuperCall does
/// steps 7 and later.
fn super_call_from_jit(
    vm: &Vm,
    site: &JitCallSite,
    call_feedback: u16,
    super_constructor: Value,
    arguments: &[Value],
) -> SlowPathControl {
    if let Some(function) = value_as_ecmascript_function_object(super_constructor)
        && constructs_in_inline_frame(vm, function)
    {
        let new_target = vm.get_new_target();
        assert!(new_target.is_object());
        slow_paths::feedback::record_call(
            vm,
            call_feedback,
            super_constructor,
            crate::bytecode::feedback::call_feedback_flags::SAW_CONSTRUCT,
        );
        return construct_ecmascript_function_from_jit(vm, site, function, new_target.as_function(), arguments);
    }
    let mut result = Value::EMPTY;
    let control = super_call_with_arguments(
        vm,
        site.pc,
        site.return_pc,
        site.dst,
        super_constructor,
        arguments,
        call_feedback,
        &mut result,
    );
    finish_generic_call(vm, site, control, result)
}

/// `g(...arguments)`, built as NewArray, ArrayAppend of the arguments object the code never created and
/// CallWithArgumentArray at pc.
fn call_spreading_arguments_from_jit(
    vm: &Vm,
    frame: NonNull<ExecutionContext>,
    pc: u32,
    call: &op::CallWithArgumentArray,
) -> SlowPathControl {
    let frame_ref = frame_of(frame);
    let slots = frame_ref.slots();
    let site = JitCallSite {
        frame,
        pc,
        return_pc: pc + op::CallWithArgumentArray::LENGTH,
        dst: call.dst.0.into(),
    };
    // NB: Iterate an arguments object (whose iterator is the original one, since nothing saw it) like the spread does,
    //     which is observable if %ArrayIteratorPrototype%.next is not the original.
    let passed_arguments = &frame_ref.arguments()[..frame_ref.passed_argument_count.get() as usize];
    let arguments_object = create_unmapped_arguments_object(vm, passed_arguments);
    let spread_arguments = MarkedVec::with_capacity(vm, passed_arguments.len());
    let completion = get_iterator_values(vm, Value::from_object(arguments_object), |value| {
        spread_arguments.push(value);
        None
    });
    if completion.is_error() {
        return handle_asm_exception(vm, pc, completion.value());
    }
    let callee = slots[call.callee.0 as usize].get();
    if let Err(throw) = throw_if_needed_for_call(vm, callee, CallType::Call) {
        return handle_asm_exception(vm, pc, throw.value());
    }
    let this_value = slots[call.this_value.0 as usize].get();
    call_from_jit_or_generic(vm, &site, callee, this_value, &spread_arguments.values(), 0)
}

/// `i64 libjs_jit_call_forwarding_arguments(VM*, ExecutionContext* frame, u32 pc)`: runs the Call instruction at `pc`
/// of the frame, `f.apply(this_arg, arguments)` whose callee is Function.prototype.apply and whose last argument is the
/// frame's arguments object, which the compiled code never created: calls `f` with `this_arg` and the frame's passed
/// arguments. Or runs `g(...arguments)` (see call_spreading_arguments_from_jit()). Returns a slow path control word
/// like libjs_jit_call().
///
/// # Safety
///
/// JIT code calls this with its VM, its frame and the pc of such an instruction.
#[jit_abi]
pub unsafe extern "C" fn libjs_jit_call_forwarding_arguments(
    vm: *const Vm,
    frame: *mut ExecutionContext,
    pc: u32,
) -> i64 {
    // SAFETY: JIT code passes live pointers.
    let vm = unsafe { &*vm };
    let frame = NonNull::new(frame).expect("JIT code passes its frame");
    assert_eq!(vm.running_execution_context(), Some(frame));
    let frame_ref = frame_of(frame);
    frame_ref.program_counter.set(pc);
    let executable = Executable::from_head(frame_ref.executable.get().expect("the frame runs an executable"));
    if executable.bytecode()[pc as usize] == OpCode::CallWithArgumentArray as u8 {
        let call = instruction_at::<op::CallWithArgumentArray>(&executable, pc);
        return call_spreading_arguments_from_jit(vm, frame, pc, call).to_bits();
    }
    let call = instruction_at::<op::Call>(&executable, pc);
    let argument_count = call.argument_count;
    assert_eq!(argument_count, 2);
    let slots = frame_ref.slots();
    let site = JitCallSite {
        frame,
        pc,
        return_pc: pc + call.length(),
        dst: call.dst.0.into(),
    };

    // 20.2.3.1 Function.prototype.apply ( thisArg, argArray ), https://tc39.es/ecma262/#sec-function.prototype.apply
    // 1. Let func be the this value.
    let function = slots[call.this_value.0 as usize].get();
    // 2. If IsCallable(func) is false, throw a TypeError exception.
    if !function.is_function() {
        return throw_error(vm, pc, ErrorKind::TypeError, ErrorType::NotAFunction, &[&function]).to_bits();
    }
    // NB: The argument list of the arguments object is the frame's passed arguments, which nothing changed.
    let operands = call.arguments();
    let this_argument = slots[operands[0].0 as usize].get();
    let passed_argument_count = frame_ref.passed_argument_count.get() as usize;
    let callee = slots[call.callee.0 as usize].get();
    if callee.is_cell() {
        record_forwarded_call(
            vm,
            frame_ref,
            pc,
            callee.as_cell(),
            function.as_cell(),
            CallFeedbackForwarding::Apply,
            passed_argument_count,
        );
    }
    let mut arguments = ArgumentStorage::empty();
    arguments.fill_from(
        vm,
        frame_ref.arguments()[..passed_argument_count]
            .iter()
            .map(core::cell::Cell::get),
    );
    call_from_jit_or_generic(vm, &site, function, this_argument, &arguments.values(), 1).to_bits()
}

/// `i64 libjs_jit_finish_direct_call(VM*, ExecutionContext* frame, u32 pc, u64 status)`: finishes a direct call made
/// for the Call instruction (or for the accessor of the GetById or PutById) at `pc` of `frame` that did not return to
/// JIT code: `status` is the `EntryStatus` the callee's JIT code returned (Resume or ExitInterpreter), or Returned if
/// JIT code did not enter the callee's frame, which is the running execution context. Runs the callee's frame to
/// completion in the interpreter as needed, and returns a slow path control word for the call, whose result is in its
/// destination slot.
///
/// # Safety
///
/// JIT code calls this with its VM and frame, and the pc of the instruction.
#[jit_abi]
pub unsafe extern "C" fn libjs_jit_finish_direct_call(
    vm: *const Vm,
    frame: *mut ExecutionContext,
    pc: u32,
    status: u64,
) -> i64 {
    // SAFETY: JIT code passes live pointers.
    let vm = unsafe { &*vm };
    let frame = NonNull::new(frame).expect("JIT code passes its frame");
    let frame_ref = frame_of(frame);
    let executable = Executable::from_head(frame_ref.executable.get().expect("the frame runs an executable"));
    // NB: The call stub makes the calls of CallWithRestArguments instructions too.
    let opcode = executable.bytecode()[pc as usize];
    let (length, dst) = if opcode == OpCode::CallWithRestArguments as u8 {
        let call = instruction_at::<op::CallWithRestArguments>(&executable, pc);
        (op::CallWithRestArguments::LENGTH, call.dst.0.into())
    } else if opcode == OpCode::GetById as u8 {
        let get = instruction_at::<op::GetById>(&executable, pc);
        (op::GetById::LENGTH, get.dst.0.into())
    } else if opcode == OpCode::PutById as u8 {
        // NB: Nothing reads a setter's result.
        (op::PutById::LENGTH, Register::ACCUMULATOR.0)
    } else {
        let call = instruction_at::<op::Call>(&executable, pc);
        (call.length(), call.dst.0.into())
    };
    let site = JitCallSite {
        frame,
        pc,
        return_pc: pc + length,
        dst,
    };
    finish_direct_call_frames(vm, frame, &site, status).to_bits()
}

/// `i64 libjs_jit_finish_async_call(VM*, ExecutionContext* frame, ExecutionContext* callee_frame, u64 value)`: finishes
/// a call of an async function from `frame`, whose JIT code returned `value` from `callee_frame`, the frame the call
/// stub pushed for it: the function returned the value or awaits it. Pops the callee's frame, and returns a slow path
/// control word for the call, whose result, the function's promise, is in its destination slot.
///
/// # Safety
///
/// JIT code calls this with its VM and frame, and the frame it pushed for the call.
#[jit_abi]
pub unsafe extern "C" fn libjs_jit_finish_async_call(
    vm: *const Vm,
    frame: *mut ExecutionContext,
    callee_frame: *mut ExecutionContext,
    value: u64,
) -> i64 {
    // SAFETY: JIT code passes live pointers.
    let vm = unsafe { &*vm };
    let frame = NonNull::new(frame).expect("JIT code passes its frame");
    // NB: JIT code makes its frame the running one only where something may see it.
    vm.set_running_frame_in_current_realm(callee_frame);
    // NB: The frame may go on in the interpreter before its call returns.
    vm.running_execution_context_ref().runs_jit_code.set(false);
    vm.return_promise_from_running_frame(Ok(Value::from_bits(value)));
    assert_eq!(vm.running_execution_context(), Some(frame));
    SlowPathControl::continue_at(frame_of(frame).program_counter.get()).to_bits()
}

/// Runs the callee frame of a direct call or construct from JIT code that did not return to it to completion (see
/// `libjs_jit_finish_direct_call()`), and finishes the call.
fn finish_direct_call_frames(
    vm: &Vm,
    frame: NonNull<ExecutionContext>,
    site: &JitCallSite,
    status: u64,
) -> SlowPathControl {
    run_direct_call_frames(vm, frame, status);
    finish_call_from_jit(vm, frame, site.pc, site.return_pc)
}

/// Runs the callee frame of a direct call or construct from JIT code running `frame` that did not return to it to
/// completion, as needed (see `libjs_jit_finish_direct_call()`).
pub(super) fn run_direct_call_frames(vm: &Vm, frame: NonNull<ExecutionContext>, status: u64) {
    // NB: The callee's frame, and the frames of the calls it inlined that its exit materialized, run in the
    //     interpreter from now on.
    visit_frames_above(vm, frame, |callee_frame| {
        frame_of(callee_frame).runs_jit_code.set(false);
    })
    .expect("the calling frame is on the running frame's chain");
    if status != EntryStatus::ExitInterpreter as u64 {
        let callee_frame = vm.running_execution_context().expect("the callee frame is running");
        if frame_of(callee_frame).program_counter.get() == 0 {
            super::tier_up::charge_call_from_compiled_code(vm, &super::executable_of(frame_of(callee_frame)));
        }
        vm.run_running_frame_in_interpreter();
    }
}

/// The call site of the CallConstruct, SuperCall or SuperCallWithForwardedArguments instruction at `pc` of `frame`.
fn construct_site(frame: NonNull<ExecutionContext>, pc: u32) -> JitCallSite {
    let executable = super::executable_of(frame_of(frame));
    let opcode = executable.bytecode()[pc as usize];
    let (dst, length) = if opcode == OpCode::CallConstruct as u8 {
        let call = instruction_at::<op::CallConstruct>(&executable, pc);
        (call.dst, call.length())
    } else if opcode == OpCode::SuperCall as u8 {
        let call = instruction_at::<op::SuperCall>(&executable, pc);
        (call.dst, call.length())
    } else {
        assert_eq!(opcode, OpCode::SuperCallWithForwardedArguments as u8);
        let call = instruction_at::<op::SuperCallWithForwardedArguments>(&executable, pc);
        (call.dst, op::SuperCallWithForwardedArguments::LENGTH)
    };
    JitCallSite {
        frame,
        pc,
        return_pc: pc + length,
        dst: dst.0.into(),
    }
}

/// What `libjs_jit_prepare_construct()` returns, in two registers.
#[repr(C)]
pub struct PreparedConstruct {
    /// The frame of the construct, or null if the construct is done.
    pub callee_frame: u64,
    /// With a frame, the value of the construct if the frame returns something other than an object: the this value
    /// of a base constructor, or the empty value. Without one, the slow path control word of the construct.
    pub value: u64,
}

/// `PreparedConstruct libjs_jit_prepare_construct(VM*, ExecutionContext* frame, u32 pc)`: starts the CallConstruct,
/// SuperCall or SuperCallWithForwardedArguments instruction at `pc` of the frame, the running execution context. A
/// construct with an ECMAScript function whose this value is not in an environment gets its frame pushed, linked to
/// the frame and running next, which JIT code enters and pops, and whose result it finishes with the value returned
/// here (see `finish_construct()`) or `libjs_jit_construct_result_error()`. Every other construct runs to completion
/// like `libjs_jit_call()`.
///
/// # Safety
///
/// JIT code calls this with its VM, its frame and the pc of such an instruction.
#[jit_abi]
pub unsafe extern "C" fn libjs_jit_prepare_construct(
    vm: *const Vm,
    frame: *mut ExecutionContext,
    pc: u32,
) -> PreparedConstruct {
    // SAFETY: JIT code passes live pointers.
    let vm_ref = unsafe { &*vm };
    let frame_pointer = NonNull::new(frame).expect("JIT code passes its frame");
    assert_eq!(vm_ref.running_execution_context(), Some(frame_pointer));
    let frame_ref = frame_of(frame_pointer);
    frame_ref.program_counter.set(pc);
    let executable = super::executable_of(frame_ref);
    let slots = frame_ref.slots();
    let load = |operand: Operand| slots[operand.0 as usize].get();
    let opcode = executable.bytecode()[pc as usize];
    let takes_frame = |function: Gc<EcmascriptFunctionObject>| {
        constructs_in_inline_frame(vm_ref, function)
            && (function.constructor_kind() == ConstructorKind::Base
                || !function.shared_data().function_environment_has_this_binding())
    };
    let site = |dst: Operand, length: u32| JitCallSite {
        frame: frame_pointer,
        pc,
        return_pc: pc + length,
        dst: dst.0.into(),
    };
    let done = |control: SlowPathControl| PreparedConstruct {
        callee_frame: 0,
        value: control.to_bits() as u64,
    };

    // NB: Constructs without a frame run to completion here, with the instruction decoded once.
    let mut storage = ArgumentStorage::empty();
    let (site, function, new_target) = if opcode == OpCode::CallConstruct as u8 {
        let call = instruction_at::<op::CallConstruct>(&executable, pc);
        let site = site(call.dst, call.length());
        storage.fill_from(vm_ref, call.arguments().iter().map(|operand| load(*operand)));
        let callee = load(call.callee);
        match value_as_ecmascript_function_object(callee) {
            Some(function) if takes_frame(function) => (site, function, function.as_function_object_gc()),
            _ => return done(construct_from_jit(vm_ref, &site, call, callee, &storage.values())),
        }
    } else {
        // NB: The arguments of a SuperCallWithForwardedArguments are the passed arguments of the frame.
        let (site, super_constructor, call_feedback) = if opcode == OpCode::SuperCall as u8 {
            let call = instruction_at::<op::SuperCall>(&executable, pc);
            storage.fill_from(vm_ref, call.arguments().iter().map(|operand| load(*operand)));
            (
                site(call.dst, call.length()),
                load(call.super_constructor),
                call.call_feedback,
            )
        } else {
            let call = instruction_at::<op::SuperCallWithForwardedArguments>(&executable, pc);
            storage.fill_from_passed_arguments(vm_ref, frame_ref);
            (
                site(call.dst, op::SuperCallWithForwardedArguments::LENGTH),
                load(call.super_constructor),
                call.call_feedback,
            )
        };
        let Some(function) =
            value_as_ecmascript_function_object(super_constructor).filter(|function| takes_frame(*function))
        else {
            return done(super_call_from_jit(
                vm_ref,
                &site,
                call_feedback,
                super_constructor,
                &storage.values(),
            ));
        };
        let new_target = vm_ref.get_new_target();
        assert!(new_target.is_object());
        slow_paths::feedback::record_call(
            vm_ref,
            call_feedback,
            super_constructor,
            crate::bytecode::feedback::call_feedback_flags::SAW_CONSTRUCT,
        );
        (site, function, new_target.as_function())
    };
    match push_construct_frame(vm_ref, &site, function, new_target, &storage.values()) {
        Ok(pushed) => {
            let callee_frame = frame_of(pushed.callee_frame);
            callee_frame.returns_to_native_caller.set(true);
            callee_frame.runs_jit_code.set(true);
            PreparedConstruct {
                callee_frame: pushed.callee_frame.as_ptr() as u64,
                value: pushed.this_argument.map_or(Value::EMPTY, Value::from_object).0,
            }
        }
        Err(control) => done(control),
    }
}

/// What `libjs_jit_construct_this()` returns, in two registers.
#[repr(C)]
pub struct ConstructThis {
    pub this_value: u64,
    pub new_target: u64,
}

// 10.2.2 [[Construct]] ( argumentsList, newTarget ), https://tc39.es/ecma262/#sec-ecmascript-function-objects-construct-argumentslist-newtarget
/// `ConstructThis libjs_jit_construct_this(VM*, ECMAScriptFunctionObject*, u64 new_target, u32 pc)`: step 3 of a
/// construct from JIT code with the function as the constructor and `new_target` (or the empty value for the
/// new.target of the running execution context, JIT code's frame), whose frame the construct stub builds like the
/// frame of a call: the this value (the empty value for a derived constructor) and the new target. Returns 0 for
/// constructs whose frame the stub must not build, before doing anything observable, or 1 and the slow path control
/// word of the exception if step 3 threw.
///
/// # Safety
///
/// JIT code calls this with its VM, an ECMAScript function and the pc of the construct instruction in its frame.
#[jit_abi]
pub unsafe extern "C" fn libjs_jit_construct_this(
    vm: *const Vm,
    function: *const EcmascriptFunctionObject,
    new_target: u64,
    pc: u32,
) -> ConstructThis {
    // SAFETY: JIT code passes live pointers.
    let (vm, function) = unsafe {
        (
            &*vm,
            Gc::from_non_null(NonNull::new(function.cast_mut()).expect("a function")),
        )
    };
    let declined = ConstructThis {
        this_value: 0,
        new_target: 0,
    };
    if !constructs_in_inline_frame(vm, function) || vm.did_reach_stack_space_limit() {
        return declined;
    }
    let shared_data = function.shared_data();
    let new_target = match Value::from_bits(new_target) {
        new_target if new_target.is_empty() => {
            let new_target = vm.get_new_target();
            assert!(new_target.is_object());
            new_target
        }
        new_target => new_target,
    };

    // 2. Let kind be F.[[ConstructorKind]].
    // 3. If kind is base, then
    if function.constructor_kind() == ConstructorKind::Base {
        // a. Let thisArgument be ? OrdinaryCreateFromConstructor(newTarget, "%Object.prototype%").
        // NB: With room for the properties the constructor is known to add.
        let this_argument =
            match Object::create_from_constructor_for_construct(vm, new_target.as_function(), shared_data) {
                Ok(object) => object,
                Err(throw) => {
                    return ConstructThis {
                        this_value: 1,
                        new_target: handle_asm_exception(vm, pc, throw.value()).to_bits() as u64,
                    };
                }
            };
        // NB: The prototype lookup above may have run code and collected garbage, which may have flushed the
        //     constructor's code (see `bytecode::flushing`).
        if let Err(throw) = function.compiled_executable(vm) {
            return ConstructThis {
                this_value: 1,
                new_target: handle_asm_exception(vm, pc, throw.value()).to_bits() as u64,
            };
        }
        return ConstructThis {
            this_value: Value::from_object(this_argument).0,
            new_target: new_target.0,
        };
    }
    if shared_data.function_environment_has_this_binding() {
        return declined;
    }
    ConstructThis {
        this_value: Value::EMPTY.0,
        new_target: new_target.0,
    }
}

/// `i64 libjs_jit_throw_call_stack_size_exceeded(VM*, ExecutionContext* frame, u32 pc)`: throws the error of a call
/// at `pc` of the frame, the running execution context, with too little stack left.
///
/// # Safety
///
/// JIT code calls this with its VM, its frame and the pc of the call instruction.
#[jit_abi]
pub unsafe extern "C" fn libjs_jit_throw_call_stack_size_exceeded(
    vm: *const Vm,
    frame: *mut ExecutionContext,
    pc: u32,
) -> i64 {
    // SAFETY: JIT code passes live pointers.
    let vm = unsafe { &*vm };
    assert_eq!(vm.running_execution_context(), NonNull::new(frame));
    throw_call_stack_size_exceeded(vm, pc).to_bits()
}

/// `u64 libjs_jit_proxy_get_may_report_any_value(u64 target, u64 property_name)`: 1 if the `get` trap of a proxy of the
/// object value `target` may report any value for the property with the name (a fly string's word, which is the word of
/// its property key), so that [[Get]] needs no check of it, or 0.
#[jit_abi]
pub extern "C" fn libjs_jit_proxy_get_may_report_any_value(target: u64, property_name: u64) -> u64 {
    // SAFETY: The code that names the property keeps its key alive, and the borrow is not dropped.
    let property_key = unsafe { &*core::ptr::from_ref(&property_name).cast::<PropertyKey>() };
    let target = Value::from_bits(target).as_object();
    u64::from(ProxyObject::get_trap_may_report_any_value(target, property_key))
}

/// `i64 libjs_jit_check_proxy_get_result(VM*, ExecutionContext* frame, u32 pc, u64 target, u64 result)`: goes on with
/// the GetById at `pc` of the frame, the running execution context, after JIT code called the `get` trap of a proxy of
/// the object value `target`, which returned `result`: throws if the target does not allow the trap to report that
/// value, or puts it in the destination. Returns the slow path control word.
///
/// # Safety
///
/// JIT code calls this with its VM, its frame and the pc of a GetById.
#[jit_abi]
pub unsafe extern "C" fn libjs_jit_check_proxy_get_result(
    vm: *const Vm,
    frame: *mut ExecutionContext,
    pc: u32,
    target: u64,
    result: u64,
) -> i64 {
    // SAFETY: JIT code passes live pointers.
    let vm = unsafe { &*vm };
    let frame = NonNull::new(frame).expect("JIT code passes its frame");
    assert_eq!(vm.running_execution_context(), Some(frame));
    let frame = frame_of(frame);
    let executable = Executable::from_head(frame.executable.get().expect("the frame runs an executable"));
    assert_eq!(executable.bytecode()[pc as usize], OpCode::GetById as u8);
    let instruction = instruction_at::<op::GetById>(&executable, pc);
    // NB: The runtime moved it on if it finished the call of the trap.
    frame.program_counter.set(pc);
    let (target, result) = (Value::from_bits(target).as_object(), Value::from_bits(result));
    let property_key = executable.get_property_key(&instruction.property);
    if let Err(throw) = ProxyObject::check_get_trap_result(vm, target, property_key, result) {
        return handle_asm_exception(vm, pc, throw.value()).to_bits();
    }
    frame.slots()[instruction.dst.0 as usize].set(result);
    SlowPathControl::continue_at(pc + op::GetById::LENGTH).to_bits()
}

/// `i64 libjs_jit_construct_result_error(VM*, ExecutionContext* frame, u32 pc, u64 result)`: throws the error of a
/// construct prepared by `libjs_jit_prepare_construct()` (for the instruction at `pc` of the frame, which runs again)
/// whose derived constructor's frame returned `result`, which is not an object, and returns its slow path control word.
///
/// # Safety
///
/// JIT code calls this with its VM, its frame and the pc of the construct instruction.
#[jit_abi]
pub unsafe extern "C" fn libjs_jit_construct_result_error(
    vm: *const Vm,
    frame: *mut ExecutionContext,
    pc: u32,
    result: u64,
) -> i64 {
    // SAFETY: JIT code passes live pointers.
    let vm = unsafe { &*vm };
    let frame = NonNull::new(frame).expect("JIT code passes its frame");
    let site = construct_site(frame, pc);
    frame_of(frame).slots()[site.dst as usize].set(Value::from_bits(result));
    finish_construct(
        vm,
        &site,
        None,
        true,
        None,
        SlowPathControl::continue_at(site.return_pc),
    )
    .to_bits()
}

/// `i64 libjs_jit_finish_direct_construct(VM*, ExecutionContext* frame, u32 pc, u64 status, u64 value)`: like
/// `libjs_jit_finish_direct_call()` for a construct prepared by `libjs_jit_prepare_construct()` whose frame did not
/// return to JIT code, which finishes the construct with the `value` that returned.
///
/// # Safety
///
/// JIT code calls this with its VM and frame, the pc of the construct instruction, the callee's status and the value.
#[jit_abi]
pub unsafe extern "C" fn libjs_jit_finish_direct_construct(
    vm: *const Vm,
    frame: *mut ExecutionContext,
    pc: u32,
    status: u64,
    value: u64,
) -> i64 {
    // SAFETY: JIT code passes live pointers.
    let vm = unsafe { &*vm };
    let frame = NonNull::new(frame).expect("JIT code passes its frame");
    let site = construct_site(frame, pc);
    let control = finish_direct_call_frames(vm, frame, &site, status);
    if !control.continues_in_frame() {
        return control.to_bits();
    }
    let value = Value::from_bits(value);
    let this_argument = value.is_object().then(|| value.as_object());
    finish_construct(vm, &site, this_argument, this_argument.is_none(), None, control).to_bits()
}

/// What `libjs_jit_prepare_call_environment()` returns, in two registers.
#[repr(C)]
pub struct CallEnvironment {
    pub environment: u64,
    pub this_value: u64,
}

/// `CallEnvironment libjs_jit_prepare_call_environment(VM*, ECMAScriptFunctionObject*, u64 this_argument)`: the
/// environment of a call that needs a new function environment, and its this value (empty if it has none), or a
/// null environment to take the generic path.
///
/// # Safety
///
/// JIT code calls this with its VM and an ECMAScript function that can be called inline.
#[jit_abi]
pub unsafe extern "C" fn libjs_jit_prepare_call_environment(
    vm: *const Vm,
    function: *const EcmascriptFunctionObject,
    this_argument: u64,
) -> CallEnvironment {
    // SAFETY: JIT code passes live pointers.
    let (vm, function) = unsafe {
        (
            &*vm,
            Gc::from_non_null(NonNull::new(function.cast_mut()).expect("a function")),
        )
    };
    let argument = Value::from_bits(this_argument);
    // NB: ToObject would make a wrapper of the caller's realm.
    if function.uses_this()
        && function.this_mode() == ThisMode::Global
        && !argument.is_nullish()
        && !argument.is_object()
        && function.realm() != vm.current_realm()
    {
        return CallEnvironment {
            environment: 0,
            this_value: 0,
        };
    }
    let environment = function.inline_call_environment(vm, None);
    let this_value = if function.uses_this() {
        function.resolve_and_bind_this(vm, environment, argument)
    } else {
        Value::EMPTY
    };
    if let Some(environment) = environment
        && function.function_environment_needed()
    {
        super::allocation::make_call_environment_template(vm, function, environment);
    }
    // NB: The allocations may have collected garbage and flushed the function's code (see `bytecode::flushing`),
    //     which the calling stub loads again from the function. The call takes the generic path if it cannot compile.
    if function.compiled_executable(vm).is_err() {
        return CallEnvironment {
            environment: 0,
            this_value: 0,
        };
    }
    CallEnvironment {
        environment: environment.map_or(0, |environment| environment.as_ptr() as u64),
        this_value: this_value.0,
    }
}

/// `u64 libjs_jit_array_push(Array*, u64 value)`: appends `value` to the array, which Array.prototype.push would
/// append it to without any observable step, and returns the new length as a value.
///
/// JIT code calls this with a live array whose elements are packed.
#[jit_abi]
pub extern "C" fn libjs_jit_array_push(array: &Array, value: u64) -> u64 {
    assert!(matches!(
        array.indexed_storage_kind(),
        IndexedStorageKind::None | IndexedStorageKind::Packed
    ));
    array.indexed_append(Value::from_bits(value), DEFAULT_ATTRIBUTES);
    Value::from_f64(f64::from(array.indexed_array_like_size())).0
}

/// `void libjs_jit_store_holey_element(Object*, u32 index, u64 value)`: stores `value` at `index`, below the length of
/// the holey elements of the object, growing the elements where they have no room for it (or making them a dictionary,
/// where the store is sparse), and makes them packed if it filled their last hole.
///
/// JIT code calls this with a live array whose prototype chain is the realm's default one without indexed properties,
/// so that the store runs no code.
#[jit_abi]
pub extern "C" fn libjs_jit_store_holey_element(object: &Object, index: u32, value: u64) {
    // NB: Branches on holey elements take packed ones too.
    assert!(matches!(
        object.indexed_storage_kind(),
        IndexedStorageKind::Holey | IndexedStorageKind::Packed
    ));
    assert!(index < object.indexed_array_like_size());
    object.indexed_put(index, Value::from_bits(value), DEFAULT_ATTRIBUTES);
}

/// `u64 libjs_jit_primitive_to_string(VM*, u64 primitive)`: `String(primitive)`, which is ToString of the primitive,
/// but the descriptive string of a symbol, or the empty value if it would be too long.
///
/// JIT code calls this with its VM and a primitive.
#[jit_abi]
pub extern "C" fn libjs_jit_primitive_to_string(vm: &Vm, primitive: u64) -> u64 {
    let primitive = Value::from_bits(primitive);
    assert!(!primitive.is_object());
    // 22.1.1.1 String ( value ), https://tc39.es/ecma262/#sec-string-constructor-string-value
    if primitive.is_symbol() {
        return SymbolPrototype::descriptive_string(vm, primitive.as_symbol())
            .unwrap_or(Value::EMPTY)
            .0;
    }
    // NB: ToString of other primitives runs no code and cannot throw.
    Value::from_string(primitive.to_primitive_string(vm).must()).0
}

/// Defines `float64_function_address()`, the address of the runtime's function that computes a `Float64Function`,
/// which JIT code calls with numbers (see `Op::CallFloat64Function`), with a row per function. Every variant has a
/// row, and each row checks at build time that the function takes and returns what JIT code passes and expects.
macro_rules! float64_functions {
    ($($variant:ident $(($getter:ident))? => $function:ident;)*) => {
        pub fn float64_function_address(function: Float64Function) -> u64 {
            match function {
                $(Float64Function::$variant $((DateGetter::$getter))? => jit_function_address!($function),)*
            }
        }

        $(
            const _: () = assert!(
                float64_function_takes(
                    Float64Function::$variant $((DateGetter::$getter))?,
                    jit_function_signature!($function),
                ),
                concat!(stringify!($function), " does not take or return what JIT code passes and expects"),
            );
        )*
    };
}

/// Whether a function of the parameter and return types `signature` (see `jit_function_signature!`) takes what JIT
/// code passes to the function of `function` and returns what it expects: a number for each of its numbers, or the
/// `Math.random` function for `Random`, and a number back.
const fn float64_function_takes(function: Float64Function, signature: (&[&str], &str)) -> bool {
    const NUMBERS: &[&str] = &["f64"; 4];
    let parameters = match function {
        Float64Function::Random => &["&Object"],
        _ => NUMBERS.split_at(function.argument_count()).0,
    };
    signature_is(signature, parameters, "f64")
}

float64_functions! {
    Exp => libjs_jit_math_exp;
    Log => libjs_jit_math_log;
    Sin => libjs_jit_math_sin;
    Cos => libjs_jit_math_cos;
    Tan => libjs_jit_math_tan;
    Pow => libjs_jit_math_pow;
    Acos => libjs_jit_math_acos;
    Acosh => libjs_jit_math_acosh;
    Asin => libjs_jit_math_asin;
    Asinh => libjs_jit_math_asinh;
    Atan => libjs_jit_math_atan;
    Atanh => libjs_jit_math_atanh;
    Atan2 => libjs_jit_math_atan2;
    Hypot2 => libjs_jit_math_hypot2;
    Hypot3 => libjs_jit_math_hypot3;
    Hypot4 => libjs_jit_math_hypot4;
    Cbrt => libjs_jit_math_cbrt;
    Cosh => libjs_jit_math_cosh;
    Expm1 => libjs_jit_math_expm1;
    Log1p => libjs_jit_math_log1p;
    Log10 => libjs_jit_math_log10;
    Log2 => libjs_jit_math_log2;
    Sinh => libjs_jit_math_sinh;
    Tanh => libjs_jit_math_tanh;
    Random => libjs_jit_math_random;
    DateNow => libjs_jit_date_now;
    TimeClip => libjs_jit_time_clip;
    DateGetter(Date) => libjs_jit_date_get_date;
    DateGetter(Day) => libjs_jit_date_get_day;
    DateGetter(FullYear) => libjs_jit_date_get_full_year;
    DateGetter(Year) => libjs_jit_date_get_year;
    DateGetter(Hours) => libjs_jit_date_get_hours;
    DateGetter(Milliseconds) => libjs_jit_date_get_milliseconds;
    DateGetter(Minutes) => libjs_jit_date_get_minutes;
    DateGetter(Month) => libjs_jit_date_get_month;
    DateGetter(Seconds) => libjs_jit_date_get_seconds;
    DateGetter(TimezoneOffset) => libjs_jit_date_get_timezone_offset;
    DateGetter(UtcDate) => libjs_jit_date_get_utc_date;
    DateGetter(UtcDay) => libjs_jit_date_get_utc_day;
    DateGetter(UtcFullYear) => libjs_jit_date_get_utc_full_year;
    DateGetter(UtcHours) => libjs_jit_date_get_utc_hours;
    DateGetter(UtcMilliseconds) => libjs_jit_date_get_utc_milliseconds;
    DateGetter(UtcMinutes) => libjs_jit_date_get_utc_minutes;
    DateGetter(UtcMonth) => libjs_jit_date_get_utc_month;
    DateGetter(UtcSeconds) => libjs_jit_date_get_utc_seconds;
}

/// `Date.now()`: reads the system clock like the builtin does.
#[jit_abi]
extern "C" fn libjs_jit_date_now() -> f64 {
    system_utc_epoch_milliseconds()
}

/// TimeClip(time), which the Date constructor and `Date.prototype.setTime` apply to numbers.
#[jit_abi]
extern "C" fn libjs_jit_time_clip(time: f64) -> f64 {
    date::time_clip(time)
}

// The getters of Date.prototype, of the time value of a Date object, with the functions the builtins compute them
// with.

#[jit_abi]
extern "C" fn libjs_jit_date_get_date(time: f64) -> f64 {
    date_prototype::get_date_of_time_value(time)
}

#[jit_abi]
extern "C" fn libjs_jit_date_get_year(time: f64) -> f64 {
    date_prototype::get_year_of_time_value(time).map_or(f64::NAN, f64::from)
}

#[jit_abi]
extern "C" fn libjs_jit_date_get_day(time: f64) -> f64 {
    date_prototype::get_day_of_time_value(time)
}

#[jit_abi]
extern "C" fn libjs_jit_date_get_full_year(time: f64) -> f64 {
    date_prototype::get_full_year_of_time_value(time)
}

#[jit_abi]
extern "C" fn libjs_jit_date_get_hours(time: f64) -> f64 {
    date_prototype::get_hours_of_time_value(time)
}

#[jit_abi]
extern "C" fn libjs_jit_date_get_milliseconds(time: f64) -> f64 {
    date_prototype::get_milliseconds_of_time_value(time)
}

#[jit_abi]
extern "C" fn libjs_jit_date_get_minutes(time: f64) -> f64 {
    date_prototype::get_minutes_of_time_value(time)
}

#[jit_abi]
extern "C" fn libjs_jit_date_get_month(time: f64) -> f64 {
    date_prototype::get_month_of_time_value(time)
}

#[jit_abi]
extern "C" fn libjs_jit_date_get_seconds(time: f64) -> f64 {
    date_prototype::get_seconds_of_time_value(time)
}

#[jit_abi]
extern "C" fn libjs_jit_date_get_timezone_offset(time: f64) -> f64 {
    date_prototype::get_timezone_offset_of_time_value(time)
}

#[jit_abi]
extern "C" fn libjs_jit_date_get_utc_date(time: f64) -> f64 {
    date_prototype::get_utc_date_of_time_value(time)
}

#[jit_abi]
extern "C" fn libjs_jit_date_get_utc_day(time: f64) -> f64 {
    date_prototype::get_utc_day_of_time_value(time)
}

#[jit_abi]
extern "C" fn libjs_jit_date_get_utc_full_year(time: f64) -> f64 {
    date_prototype::get_utc_full_year_of_time_value(time)
}

#[jit_abi]
extern "C" fn libjs_jit_date_get_utc_hours(time: f64) -> f64 {
    date_prototype::get_utc_hours_of_time_value(time)
}

#[jit_abi]
extern "C" fn libjs_jit_date_get_utc_milliseconds(time: f64) -> f64 {
    date_prototype::get_utc_milliseconds_of_time_value(time)
}

#[jit_abi]
extern "C" fn libjs_jit_date_get_utc_minutes(time: f64) -> f64 {
    date_prototype::get_utc_minutes_of_time_value(time)
}

#[jit_abi]
extern "C" fn libjs_jit_date_get_utc_month(time: f64) -> f64 {
    date_prototype::get_utc_month_of_time_value(time)
}

#[jit_abi]
extern "C" fn libjs_jit_date_get_utc_seconds(time: f64) -> f64 {
    date_prototype::get_utc_seconds_of_time_value(time)
}

/// JIT code calls this with the Math.random function it calls, where the generator of the function's realm is not
/// seeded yet: seeds it and draws its first number. JIT code draws the next ones itself.
#[jit_abi]
extern "C" fn libjs_jit_math_random(function: &Object) -> f64 {
    let realm = function.function_realm().expect("a native function has a realm");
    realm.random_number()
}

#[jit_abi]
extern "C" fn libjs_jit_math_exp(number: f64) -> f64 {
    math_object::exp_of_number(number)
}

#[jit_abi]
extern "C" fn libjs_jit_math_log(number: f64) -> f64 {
    math_object::log_of_number(number)
}

#[jit_abi]
extern "C" fn libjs_jit_math_sin(number: f64) -> f64 {
    math_object::sin_of_number(number)
}

#[jit_abi]
extern "C" fn libjs_jit_math_cos(number: f64) -> f64 {
    math_object::cos_of_number(number)
}

#[jit_abi]
extern "C" fn libjs_jit_math_tan(number: f64) -> f64 {
    math_object::tan_of_number(number)
}

#[jit_abi]
extern "C" fn libjs_jit_math_pow(base: f64, exponent: f64) -> f64 {
    value_conversions::exp_double(base, exponent)
}

#[jit_abi]
extern "C" fn libjs_jit_math_acos(number: f64) -> f64 {
    math_object::acos_of_number(number)
}

#[jit_abi]
extern "C" fn libjs_jit_math_acosh(number: f64) -> f64 {
    math_object::acosh_of_number(number)
}

#[jit_abi]
extern "C" fn libjs_jit_math_asin(number: f64) -> f64 {
    math_object::asin_of_number(number)
}

#[jit_abi]
extern "C" fn libjs_jit_math_asinh(number: f64) -> f64 {
    math_object::asinh_of_number(number)
}

#[jit_abi]
extern "C" fn libjs_jit_math_atan(number: f64) -> f64 {
    math_object::atan_of_number(number)
}

#[jit_abi]
extern "C" fn libjs_jit_math_atanh(number: f64) -> f64 {
    math_object::atanh_of_number(number)
}

#[jit_abi]
extern "C" fn libjs_jit_math_atan2(y: f64, x: f64) -> f64 {
    math_object::atan2_of_numbers(y, x)
}

#[jit_abi]
extern "C" fn libjs_jit_math_hypot2(a: f64, b: f64) -> f64 {
    math_object::hypot_of_numbers(&[a, b])
}

#[jit_abi]
extern "C" fn libjs_jit_math_hypot3(a: f64, b: f64, c: f64) -> f64 {
    math_object::hypot_of_numbers(&[a, b, c])
}

#[jit_abi]
extern "C" fn libjs_jit_math_hypot4(a: f64, b: f64, c: f64, d: f64) -> f64 {
    math_object::hypot_of_numbers(&[a, b, c, d])
}

#[jit_abi]
extern "C" fn libjs_jit_math_cbrt(number: f64) -> f64 {
    math_object::cbrt_of_number(number)
}

#[jit_abi]
extern "C" fn libjs_jit_math_cosh(number: f64) -> f64 {
    math_object::cosh_of_number(number)
}

#[jit_abi]
extern "C" fn libjs_jit_math_expm1(number: f64) -> f64 {
    math_object::expm1_of_number(number)
}

#[jit_abi]
extern "C" fn libjs_jit_math_log1p(number: f64) -> f64 {
    math_object::log1p_of_number(number)
}

#[jit_abi]
extern "C" fn libjs_jit_math_log10(number: f64) -> f64 {
    math_object::log10_of_number(number)
}

#[jit_abi]
extern "C" fn libjs_jit_math_log2(number: f64) -> f64 {
    math_object::log2_of_number(number)
}

#[jit_abi]
extern "C" fn libjs_jit_math_sinh(number: f64) -> f64 {
    math_object::sinh_of_number(number)
}

#[jit_abi]
extern "C" fn libjs_jit_math_tanh(number: f64) -> f64 {
    math_object::tanh_of_number(number)
}

/// `u64 libjs_jit_to_object(VM*, u64 primitive, u64 function)`: ToObject of a primitive other than undefined and
/// null, as the builtin function `function` makes it, or the empty value if that function is of another realm.
///
/// JIT code calls this with its VM, a function object and such a primitive.
#[jit_abi]
pub extern "C" fn libjs_jit_to_object(vm: &Vm, primitive: u64, function: u64) -> u64 {
    let (function, primitive) = (Value::from_bits(function).as_object(), Value::from_bits(primitive));
    assert!(!primitive.is_object() && !primitive.is_nullish());
    if vm.current_realm() != Some(function.shape().realm()) {
        return Value::EMPTY.0;
    }
    // NB: ToObject of other primitives runs no code and cannot throw.
    Value::from_object(primitive.to_object(vm).must()).0
}

/// `void libjs_jit_remember_vm_cache_get(VM*, u64 base, PropertyLookupCache*, u64 name)`: copies the entry of the VM's
/// keyed property lookup cache that a megamorphic named get of `base` found after missing the tables of its cache into
/// those tables (see `remember_vm_cache_get()`), if `base` is an object. Runs no code.
///
/// # Safety
///
/// JIT code calls this with its VM, a value, the property lookup cache of the get and the identity of its name.
#[jit_abi]
pub unsafe extern "C" fn libjs_jit_remember_vm_cache_get(
    vm: &Vm,
    base: u64,
    cache: *const PropertyLookupCache,
    name: u64,
) {
    // NB: Gets of the properties of primitives find them on their prototypes, and their caches do not learn them.
    let base = Value::from_bits(base);
    if !base.is_object() {
        return;
    }
    // SAFETY: JIT code passes the address of a live property lookup cache.
    let cache = unsafe { &*cache };
    remember_vm_cache_get(vm, base.as_object(), cache, name as usize);
}

/// `u64 libjs_jit_array_create(VM*, u32 length, u64 function)`: ArrayCreate(length) as the builtin function `function`
/// (the Array constructor) makes it, or the empty value if that function is of another realm.
///
/// JIT code calls this with its VM, a length below 2^31 and a function object.
#[jit_abi]
pub extern "C" fn libjs_jit_array_create(vm: &Vm, length: u32, function: u64) -> u64 {
    let realm = Value::from_bits(function).as_object().shape().realm();
    if vm.current_realm() != Some(realm) {
        return Value::EMPTY.0;
    }
    // NB: Lengths below 2^32 are valid.
    Value::from_object(Array::create(vm, realm, u64::from(length), None).must()).0
}

/// `u64 libjs_jit_slice_arguments(VM*, ExecutionContext* frame, i32 start)`: `Array.prototype.slice.call(arguments,
/// start)` with the arguments object of the frame, which the code never created, as an array value.
///
/// JIT code calls this with its VM and its frame.
#[jit_abi]
pub extern "C" fn libjs_jit_slice_arguments(vm: &Vm, frame: &ExecutionContext, start: i32) -> u64 {
    // 23.1.3.28 Array.prototype.slice ( start, end ), https://tc39.es/ecma262/#sec-array.prototype.slice
    // NB: The arguments object has every passed argument, and its length is their count.
    let length = i64::from(frame.passed_argument_count.get());
    let start = i64::from(start);
    let first = if start < 0 {
        (length + start).max(0)
    } else {
        start.min(length)
    };
    let mut arguments = ArgumentStorage::empty();
    arguments.fill_from(
        vm,
        frame.arguments()[first as usize..length as usize]
            .iter()
            .map(core::cell::Cell::get),
    );
    let realm = vm.current_realm().expect("JIT code runs in a realm");
    Value::from_object(Array::create_from(vm, realm, &arguments.values())).0
}

/// The GetById slow path of JIT code, before the full one. Generic GetById nodes have no inline cache check, so this
/// tries the property lookup cache first, like the interpreter's GetById does. Getters found there are called the way
/// calls from JIT code call their callees where they can be, and called as the full slow path calls them otherwise.
/// Returns nothing if the full slow path should run.
pub fn get_by_id_from_jit(
    vm: &Vm,
    pc: u32,
    instruction: &op::GetById,
    values: &mut op::GetByIdValues,
) -> Option<SlowPathControl> {
    if !values.base.is_object() {
        return None;
    }
    let object = values.base.as_object();
    let executable = vm.current_executable();
    let cache = executable.property_lookup_cache(instruction.cache as usize);
    let mut finish = |result: ThrowCompletionOr<Value>| {
        Some(match result {
            Ok(result) => {
                values.dst = result;
                SlowPathControl::continue_at(pc + op::GetById::LENGTH)
            }
            Err(throw) => handle_asm_exception(vm, pc, throw.value()),
        })
    };
    let Some(value) = cached_property_slot(object, cache, 0) else {
        // We already know the base is an object and this access missed the cache.
        // Going through get_by_id() would probe the same entries again.
        let key = executable.get_property_key(&instruction.property);
        if object.is_proxy_object() {
            return finish(object.get(vm, key));
        }
        let got = match get_after_property_cache_miss_as::<TakeAccessors>(vm, object, key, values.base, cache, 0, true)
        {
            Ok(got) => got,
            Err(throw) => return Some(handle_asm_exception(vm, pc, throw.value())),
        };
        return match got {
            Got::Value(value) => finish(Ok(value)),
            Got::CachedAccessor(accessor) => Some(call_found_getter_from_jit(
                vm,
                pc,
                pc + op::GetById::LENGTH,
                instruction.dst,
                values.base,
                accessor,
                &mut values.dst,
            )),
        };
    };
    if value == Value::EMPTY {
        return None;
    }
    if !value.is_accessor() {
        return finish(Ok(value));
    }
    Some(call_getter_from_jit(
        vm,
        pc,
        pc + op::GetById::LENGTH,
        instruction.dst,
        values.base,
        value,
        &mut values.dst,
    ))
}

/// Call a getter cached by GetById or GetByValue. Use an inline frame for eligible getters in the current realm.
pub fn call_getter_from_jit(
    vm: &Vm,
    pc: u32,
    return_pc: u32,
    dst: Operand,
    receiver: Value,
    value: Value,
    result: &mut Value,
) -> SlowPathControl {
    let getter = value.as_accessor().getter(vm);
    if let Some(getter) = getter
        && let Some(control) =
            call_accessor_function_in_inline_frame(vm, pc, return_pc, dst.0.into(), getter, receiver, &[], Some(result))
    {
        return control;
    }
    *result = asm_try!(vm, pc, call_cached_getter(vm, getter, receiver));
    SlowPathControl::continue_at(return_pc)
}

/// Call `setter`, the setter of an accessor that the property lookup cache of a PutById or PutByValue found, with
/// `value`, the way `call_getter_from_jit()` calls getters.
pub fn call_setter_from_jit(
    vm: &Vm,
    pc: u32,
    return_pc: u32,
    receiver: Value,
    setter: Gc<FunctionObject>,
    value: Value,
) -> SlowPathControl {
    // NB: Nothing reads a setter's result, so it goes where the result of an inlined setter call goes.
    let dst = Register::ACCUMULATOR.0;
    if let Some(control) =
        call_accessor_function_in_inline_frame(vm, pc, return_pc, dst, setter, receiver, &[value], None)
    {
        return control;
    }
    let this_value = crate::runtime::object::accessor_this_value(&setter, receiver);
    asm_try!(vm, pc, call_function_object(vm, setter, this_value, &[value]));
    SlowPathControl::continue_at(return_pc)
}

/// Call `function`, the getter or the setter of an accessor, with `receiver` and `arguments` in an inline frame, if it
/// is an ECMAScript function of the current realm that can run in one. Its result goes into the slot `dst` of the
/// frame of the call site, and into `result` if there is one. Returns nothing, having done nothing, for other
/// functions.
#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn call_accessor_function_in_inline_frame(
    vm: &Vm,
    pc: u32,
    return_pc: u32,
    dst: u32,
    function: Gc<FunctionObject>,
    receiver: Value,
    arguments: &[Value],
    result: Option<&mut Value>,
) -> Option<SlowPathControl> {
    let function = as_ecmascript_function_object(function)
        .filter(|function| function.can_inline_call() && vm.is_in_current_realm(function.as_function_object_gc()))?;
    let frame = vm.running_execution_context().expect("a frame is running");
    let site = JitCallSite {
        frame,
        pc,
        return_pc,
        dst,
    };
    let receiver = crate::runtime::object::accessor_this_value(&function.as_function_object_gc(), receiver);
    let control = call_ecmascript_function_from_jit(vm, &site, function, receiver, arguments);
    if let Some(result) = result
        && control.continues_in_frame()
    {
        *result = frame_of(frame).slots()[site.dst as usize].get();
    }
    Some(control)
}
