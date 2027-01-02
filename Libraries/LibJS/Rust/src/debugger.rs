/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Pauses the code a VM runs at breakpoints, debugger statements, exceptions and steps, so that its host can inspect
//! the paused frames and evaluate code in them.

use core::cell::{Cell, RefCell};
use core::ops::ControlFlow;
use core::ptr::NonNull;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Weak};

use ak::{ScopeGuard, Utf16FlyString};
use indexmap::IndexMap;
use libgc_api::Trace;

use crate::breakpoint::{Breakpoint, BreakpointID};
use crate::breakpoint_positions::{BreakpointPosition, breakpoint_positions_of_program};
use crate::bytecode::executable::{Executable, LocalVariableScopeRange};
use crate::bytecode::operand::Register;
use crate::compile::parse_with_options;
use crate::gc::defer_gc::DeferGc;
use crate::gc::gc_ref_cell::ref_cell_for_trace;
use crate::gc::root::MarkedVec;
use crate::gc::sweep::Sweep;
use crate::gc::visitor::Visitor;
use crate::gc::weak::SweptAfterCollection;
use crate::interpreter::vm::{EvalMode, StackTraceElement, Vm};
use crate::jit::translate::{SuspendedFrame, copy_suspended_frames, suspended_frame_count};
use crate::layout::cell::Gc;
use crate::layout::execution_context::ExecutionContext;
use crate::layout::value::Value;
use crate::parser::SourcePositions;
use crate::runtime::abstract_operations::{CallerMode, new_declarative_environment, perform_eval};
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::ecmascript_function_object::EcmascriptFunctionObject;
use crate::runtime::environment::{Environment, InitializeBindingHint, ThisBindingStatus};
use crate::runtime::function_environment::FunctionEnvironment;
use crate::source_code::SourceCode;
use crate::source_range::{Position, SourceRange};
use crate::utf16::Utf16View;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseReason {
    Entry,
    Breakpoint,
    DebuggerStatement,
    Exception,
    Step,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseOnExceptions {
    None,
    All,
    Uncaught,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateOriginalBindings {
    No,
    Yes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumeMode {
    Continue,
    StepInto,
    StepOut,
    StepOver,
}

/// What the debugger tells its pause callback about where execution paused. It only lives on the stack while the
/// callback runs, where the collector finds the cells it holds.
pub struct PauseInfo<'a> {
    pub executable: Gc<Executable>,
    pub bytecode_offset: u32,
    pub source_range: Option<SourceRange>,
    /// The frames from the paused one down, the first of which is where execution paused.
    pub stack_trace: &'a [StackTraceElement],
    pub breakpoint_ids: Vec<BreakpointID>,
    pub exception: Option<Value>,
    pub exception_will_be_caught: bool,
    pub reason: PauseReason,
    /// Only the debugger makes these, while execution is paused and the frames are on the stack.
    vm: &'a Vm,
    debugger: &'a Debugger,
}

impl<'a> PauseInfo<'a> {
    /// The frame at `index` of the stack trace, or a copy of it if compiled code runs it, which has its values.
    ///
    /// NB: Copying a frame may make its code continue in the interpreter. The stack trace says what each frame runs.
    pub fn execution_context(&self, index: usize) -> &'a ExecutionContext {
        if let Some(copy) = self.debugger.copy_of_compiled_frame(self.vm, self.stack_trace, index) {
            return copy;
        }
        // SAFETY: The frames of the stack trace stay on the stack while execution is paused, which it is while the
        //         debugger lends this.
        unsafe { self.stack_trace[index].execution_context.as_ref() }
    }
}

#[derive(Clone, Trace)]
pub struct FrameBinding {
    pub name: Utf16FlyString,
    pub value: Value,
    pub is_mutable: bool,
}

/// The callback must call continue_execution() before it returns. It may evaluate JavaScript, in which case any pause
/// triggered by that evaluation is ignored.
pub type PauseCallback = Rc<dyn Fn(&Vm, &PauseInfo<'_>)>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BindingStorage {
    Argument,
    Local,
}

#[derive(Clone, Copy)]
struct BindingLocation {
    /// Whether the binding is one that moves to the environment of the function once that exists.
    is_captured: bool,
    storage: BindingStorage,
    index: usize,
    is_mutable: bool,
    scope_start: Option<Position>,
}

impl BindingLocation {
    fn value(&self, context: &ExecutionContext, executable: &Executable) -> Value {
        if self.storage == BindingStorage::Argument {
            return context.argument(self.index);
        }
        let value = local_variables(context, executable)[self.index].get();
        // NB: A breakpoint can expose a `var` before the code that initializes its slot runs.
        if value.is_empty() && executable.local_variable_metadata()[self.index].starts_undefined {
            return Value::UNDEFINED;
        }
        value
    }
}

struct StepState {
    mode: ResumeMode,
    frame_id: u64,
    source_range: Option<SourceRange>,
}

pub struct Debugger {
    vm: NonNull<Vm>,
    pause_callback: RefCell<Option<PauseCallback>>,
    /// GC::WeakHashSet<Executable>, by the identity of each executable, which moves do not change. The VM forgets the
    /// ones that die after each collection, and a collection that moves an executable rewrites its entry.
    executables: RefCell<ExecutableSet>,
    breakpoints: RefCell<Vec<Breakpoint>>,
    breakpoint_positions: BreakpointPositionCache,
    next_breakpoint_id: Cell<BreakpointID>,
    step_state: RefCell<Option<StepState>>,
    pause_on_exceptions: Cell<PauseOnExceptions>,
    /// The VM keeps it alive.
    last_paused_exception: Cell<Option<Value>>,
    paused_execution_context: Cell<*const ExecutionContext>,
    paused_source_range: RefCell<Option<SourceRange>>,
    /// Copies of the frames of the stack trace of the pause that compiled code runs, by their index there, as far as
    /// something looked into them.
    copies_of_compiled_frames: RefCell<Vec<Option<SuspendedFrame>>>,
    is_paused: Cell<bool>,
    pause_on_next_bytecode_execution: Cell<bool>,
    /// Set when execution paused before a `debugger` statement, such as at a breakpoint, so that the statement doesn't
    /// pause a second time.
    did_pause_before_debugger_statement: Cell<bool>,
    /// Whether a frame that runs in the interpreter may have got its first breakpoint since. Such a frame keeps the
    /// dispatch table it runs with, so every table checks for breakpoints until no frame is left.
    has_breakpoints_in_running_frames: Cell<bool>,
    /// What the VM's dispatch tables do now (see checks_every_instruction()).
    dispatch_tables_check_every_instruction: Cell<bool>,
}

/// The executables the debugger knows of, by identity, which does not keep them alive.
#[derive(Default)]
struct ExecutableSet(HashSet<Gc<Executable>, foldhash::fast::RandomState>);

// SAFETY: The VM's sweep callback calls Debugger::remove_dead_executables() after each collection, which forgets the
//         executables that died.
unsafe impl SweptAfterCollection for ExecutableSet {}

impl core::ops::Deref for ExecutableSet {
    type Target = HashSet<Gc<Executable>, foldhash::fast::RandomState>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl core::ops::DerefMut for ExecutableSet {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// The breakpoint positions of the sources that breakpoints got looked for in. Finding those of a source parses and
/// compiles all of it, so each source only goes through that once.
#[derive(Default)]
struct BreakpointPositionCache {
    /// By the address of the source, which stays taken as long as the weak reference beside the positions is there.
    sources: RefCell<HashMap<*const SourcePositions, CachedPositions, foldhash::fast::RandomState>>,
}

struct CachedPositions {
    source: Weak<SourcePositions>,
    positions: Rc<[BreakpointPosition]>,
}

impl BreakpointPositionCache {
    fn positions_of(&self, source: &Arc<SourcePositions>) -> Rc<[BreakpointPosition]> {
        if let Some(cached) = self.sources.borrow().get(&Arc::as_ptr(source)) {
            return Rc::clone(&cached.positions);
        }
        let parsed = parse_with_options(&source.source.get(), source.options);
        let positions: Rc<[BreakpointPosition]> = breakpoint_positions_of_program(parsed).into();
        // NB: A source that runs has no syntax errors, but near the end of the stack there may be no room to parse it.
        if positions.is_empty() {
            return positions;
        }
        self.sources.borrow_mut().insert(
            Arc::as_ptr(source),
            CachedPositions {
                source: Arc::downgrade(source),
                positions: Rc::clone(&positions),
            },
        );
        positions
    }

    fn remove_dead_sources(&self) {
        self.sources
            .borrow_mut()
            .retain(|_, cached| cached.source.strong_count() != 0);
    }
}

impl Debugger {
    /// The debugger of `vm`, which owns it.
    #[cfg_attr(
        ladybird_gc_lints,
        expect(gc_container_on_stack, reason = "a new debugger holds no copies of frames")
    )]
    pub(crate) fn new(vm: &Vm) -> Self {
        Self {
            vm: NonNull::from(vm),
            pause_callback: RefCell::new(None),
            executables: RefCell::new(ExecutableSet::default()),
            breakpoints: RefCell::new(Vec::new()),
            breakpoint_positions: BreakpointPositionCache::default(),
            next_breakpoint_id: Cell::new(1),
            step_state: RefCell::new(None),
            pause_on_exceptions: Cell::new(PauseOnExceptions::None),
            last_paused_exception: Cell::new(None),
            paused_execution_context: Cell::new(core::ptr::null()),
            paused_source_range: RefCell::new(None),
            copies_of_compiled_frames: RefCell::new(Vec::new()),
            is_paused: Cell::new(false),
            pause_on_next_bytecode_execution: Cell::new(false),
            did_pause_before_debugger_statement: Cell::new(false),
            has_breakpoints_in_running_frames: Cell::new(false),
            dispatch_tables_check_every_instruction: Cell::new(false),
        }
    }

    fn vm(&self) -> &Vm {
        // SAFETY: The VM owns the debugger, and does not move.
        unsafe { self.vm.as_ref() }
    }

    pub fn set_pause_callback(&self, callback: impl Fn(&Vm, &PauseInfo<'_>) + 'static) {
        *self.pause_callback.borrow_mut() = Some(Rc::new(callback));
    }

    pub fn pause_execution(
        &self,
        vm: &Vm,
        executable: Gc<Executable>,
        bytecode_offset: u32,
        reason: PauseReason,
        exception: Option<Value>,
        exception_will_be_caught: bool,
    ) -> bool {
        // The pause callback is free to evaluate JavaScript, which may pause again. Only the outermost
        // pause is reported; nested ones are ignored so that the callback can't deadlock against itself.
        if self.is_paused.get() {
            return false;
        }

        let Some(pause_callback) = self.pause_callback.borrow().clone() else {
            return false;
        };

        if reason == PauseReason::Entry {
            self.pause_on_next_bytecode_execution.set(false);
        }
        self.is_paused.set(true);

        let stack_trace = vm.stack_trace();
        let paused_frame = stack_trace.get(0).expect("execution pauses in a frame");
        let source_range = executable.source_range_at(bytecode_offset);
        stack_trace.set(
            0,
            StackTraceElement {
                source_range: source_range.clone(),
                ..paused_frame
            },
        );
        // NB: Frames that JIT code creates get their ids when the debugger first needs them, which is when it steps
        //     from a paused frame.
        // SAFETY: The frames of the stack trace are live while execution is paused.
        vm.frame_id_of(unsafe { paused_frame.execution_context.as_ref() });
        self.paused_execution_context
            .set(paused_frame.execution_context.as_ptr().cast_const());
        *self.paused_source_range.borrow_mut() = source_range.clone();
        pause_callback(
            vm,
            &PauseInfo {
                executable,
                bytecode_offset,
                source_range,
                stack_trace: &stack_trace.values(),
                breakpoint_ids: executable.debugger_breakpoints_at(bytecode_offset),
                exception,
                exception_will_be_caught,
                reason,
                vm,
                debugger: self,
            },
        );
        assert!(!self.is_paused.get(), "the pause callback continues execution");
        self.paused_execution_context.set(core::ptr::null());
        *self.paused_source_range.borrow_mut() = None;
        drop(self.copies_of_compiled_frames.take());
        // NB: The pause may have ended or started a step.
        self.did_change_checks();
        true
    }

    /// Whether code must run in the interpreter, and not in JIT code: the debugger has to see every instruction or every
    /// exception. Being attached alone is no reason, and neither are breakpoints: those only keep the executables that
    /// have them, and code that inlined these, from running in JIT code.
    pub fn must_interpret(&self) -> bool {
        self.must_check_every_frame() || self.pause_on_exceptions.get() != PauseOnExceptions::None
    }

    /// Whether the next instruction of any frame may be where execution pauses.
    fn must_check_every_frame(&self) -> bool {
        self.pause_on_next_bytecode_execution.get() || self.step_state.borrow().is_some()
    }

    /// Whether the interpreter checks before each instruction of every frame whether execution pauses there. Otherwise,
    /// it only does in frames of executables with breakpoints.
    pub fn checks_every_instruction(&self, vm: &Vm) -> bool {
        // NB: Without the JIT, calls and returns keep the dispatch table, whatever executable they continue in.
        self.must_check_every_frame()
            || self.has_breakpoints_in_running_frames.get()
            || (!vm.jit.collects_feedback() && !self.breakpoints.borrow().is_empty())
    }

    /// Has the code that runs already follow a change of must_interpret() or checks_every_instruction().
    fn did_change_checks(&self) {
        let vm = self.vm();
        let checks_every_instruction = self.checks_every_instruction(vm);
        if self
            .dispatch_tables_check_every_instruction
            .replace(checks_every_instruction)
            != checks_every_instruction
        {
            vm.update_dispatch_tables();
        }
        if self.must_interpret() {
            crate::jit::debugging::leave_running_code(vm);
        }
    }

    /// Continue after the host filters out a pause without cancelling an active step operation.
    pub fn continue_execution_preserving_step_state(&self) {
        assert!(self.is_paused.get());
        self.is_paused.set(false);
    }

    pub fn continue_execution(&self, mode: ResumeMode) {
        assert!(self.is_paused.get());
        if mode == ResumeMode::Continue {
            *self.step_state.borrow_mut() = None;
        } else {
            let paused_execution_context = self.paused_execution_context.get();
            assert!(!paused_execution_context.is_null());
            // SAFETY: The paused context is the running one, which stays live until execution continues.
            let frame_id = unsafe { &*paused_execution_context }.frame_id.get();
            *self.step_state.borrow_mut() = Some(StepState {
                mode,
                frame_id,
                source_range: self.paused_source_range.borrow().clone(),
            });
        }
        self.is_paused.set(false);
    }

    pub fn is_paused(&self) -> bool {
        self.is_paused.get()
    }

    /// The copy of the frame at `index` of the paused stack trace, if compiled code runs the frame.
    fn copy_of_compiled_frame<'a>(
        &'a self,
        vm: &Vm,
        stack_trace: &[StackTraceElement],
        index: usize,
    ) -> Option<&'a ExecutionContext> {
        let is_copied = self
            .copies_of_compiled_frames
            .borrow()
            .get(index)
            .is_some_and(Option::is_some);
        if !is_copied {
            self.copy_compiled_frame(vm, stack_trace, index);
        }
        let copies = self.copies_of_compiled_frames.borrow();
        let context: *const ExecutionContext = &raw const *copies.get(index)?.as_ref()?.context;
        // SAFETY: The contexts stay where they are until the pause is over, which drops them, and the debugger lends
        //         them only until then.
        Some(unsafe { &*context })
    }

    /// Copies the frame at `index` of the paused stack trace if compiled code runs it, with the other frames that the
    /// same activation of the code runs.
    fn copy_compiled_frame(&self, vm: &Vm, stack_trace: &[StackTraceElement], index: usize) {
        // NB: The frames of calls that compiled code inlined come before the compiled function's, whether or not they
        //     have execution contexts of their own.
        let runs_jit_code = |element: &StackTraceElement| {
            // SAFETY: The frames of the stack trace stay on the stack while execution is paused.
            unsafe { element.execution_context.as_ref() }.runs_jit_code.get()
        };
        let Some(first) = (index..stack_trace.len()).find(|index| runs_jit_code(&stack_trace[*index])) else {
            return;
        };
        let context = stack_trace[first].execution_context;
        let inlined_count = stack_trace[first + 1..]
            .iter()
            .take_while(|element| element.execution_context == context)
            .count();
        let root = first + inlined_count;
        let defer_gc = DeferGc::new(vm);
        let Some(frame_count) = suspended_frame_count(vm, &stack_trace[..=root]) else {
            // NB: Such as for code that was compiled before the debugger was attached. Nothing says where the values are.
            if index == first {
                let frame = SuspendedFrame::without_values(&stack_trace[index], index != root);
                let mut copies = self.copies_of_compiled_frames.borrow_mut();
                copies.resize_with(stack_trace.len(), || None);
                copies[index] = Some(frame);
            }
            return;
        };
        let first = root + 1 - frame_count;
        if index < first {
            return;
        }
        let mut frames = copy_suspended_frames(vm, context, &defer_gc).expect("the code is suspended at a site");
        let mut copies = self.copies_of_compiled_frames.borrow_mut();
        copies.resize_with(stack_trace.len(), || None);
        for copy in copies[first..=root].iter_mut().rev() {
            *copy = frames.pop();
        }
    }

    pub fn evaluate_in_frame(
        &self,
        vm: &Vm,
        execution_context: &ExecutionContext,
        source_text: Utf16View<'_>,
        update_original_bindings: UpdateOriginalBindings,
    ) -> ThrowCompletionOr<Value> {
        assert!(self.is_paused.get());
        let executable = Executable::from_head(
            execution_context
                .executable
                .get()
                .expect("a paused frame runs an executable"),
        );

        // NB: The copy must hold the objects that a frame of an inlined call has markers for.
        crate::jit::translate::resolve_deferred_arguments(vm, execution_context);
        let context = execution_context.copy();
        // NB: The copy runs as a context without a function, which keeps its own environments: the evaluated code
        //     declares its variables in the local environment, and the variable environment of a frame of a function
        //     without a function environment would be the function's [[Environment]].
        context.function.set(None);
        context.set_realm(execution_context.realm());
        context.set_script_or_module(execution_context.script_or_module());
        context.set_private_environment(execution_context.private_environment());
        let lexical_environment = self
            .lexical_environment_for_frame(execution_context)
            .expect("a paused frame has a lexical environment");
        let local_environment = new_declarative_environment(
            vm,
            environment_with_this_value(vm, execution_context, lexical_environment),
        );

        let binding_locations = self.binding_locations_for_frame(execution_context);

        for (name, location) in &binding_locations {
            if location.is_mutable {
                local_environment.create_mutable_binding(vm, name, false)?;
            } else {
                local_environment.create_immutable_binding(vm, name, true)?;
            }
            let value = location.value(&context, &executable);
            if !value.is_empty() {
                local_environment.initialize_binding(vm, name, value, InitializeBindingHint::Normal)?;
            }
        }
        context.lexical_environment.set(Some(local_environment.upcast()));
        context.set_variable_environment(Some(local_environment.upcast()));
        vm.push_execution_context_checking_stack_space(context.as_non_null())?;
        let _pop_context = ScopeGuard::new(|| {
            vm.pop_execution_context();
        });

        let strict_caller = if executable.is_strict_mode() {
            CallerMode::Strict
        } else {
            CallerMode::NonStrict
        };
        let result = perform_eval(
            vm,
            Value::from_utf16_string(vm, source_text.to_utf16_string()),
            strict_caller,
            EvalMode::Direct,
        );

        for (name, location) in &binding_locations {
            // NB: Evaluated code always changes captured bindings, whether or not they are in an environment yet.
            if !location.is_mutable || (update_original_bindings == UpdateOriginalBindings::No && !location.is_captured)
            {
                continue;
            }
            let Ok(value) = local_environment.get_binding_value(vm, name, false) else {
                continue;
            };
            let slot = match location.storage {
                BindingStorage::Local => local_variables(execution_context, &executable).get(location.index),
                BindingStorage::Argument => execution_context.arguments().get(location.index),
            };
            if let Some(slot) = slot
                && slot.get() != value
            {
                slot.set(value);
                self.did_assign_slot(vm, execution_context, slot);
            }
        }
        result
    }

    /// The environment that the code of the frame sees. It is not always the running one: code that creates the
    /// environment of its function itself leaves it after the last use.
    pub fn lexical_environment_for_frame(&self, context: &ExecutionContext) -> Option<Gc<Environment>> {
        let running = context.lexical_environment.get();
        let outer = environment_of_closure(context);
        if outer.is_some() && running == outer {
            return own_environment(context).or(running);
        }
        running
    }

    /// Has compiled code follow an assignment to `slot` of `context`, if that is a copy of a frame that it runs.
    fn did_assign_slot(&self, vm: &Vm, context: &ExecutionContext, slot: &Cell<Value>) {
        let copies = self.copies_of_compiled_frames.borrow();
        let Some(frame) = copies
            .iter()
            .flatten()
            .find(|frame| core::ptr::eq(&raw const *frame.context, context))
        else {
            return;
        };
        let index = context
            .slots()
            .iter()
            .position(|candidate| core::ptr::eq(candidate, slot))
            .expect("the slot is one of the frame");
        crate::jit::translate::assign_in_suspended_frame(vm, frame, index as u32, slot.get());
    }

    fn binding_locations_for_frame(&self, context: &ExecutionContext) -> IndexMap<Utf16FlyString, BindingLocation> {
        let executable = Executable::from_head(context.executable.get().expect("a frame runs an executable"));

        let mut binding_locations = IndexMap::new();
        // NB: A frame that was never entered, such as the one an awaiting async function's settled promise resumes it
        //     from, holds no bindings.
        if !context.frame_initialized.get() {
            return binding_locations;
        }
        for (index, name) in executable.argument_variable_names().iter().enumerate() {
            if !name.is_empty() {
                binding_locations.insert(
                    name.clone(),
                    BindingLocation {
                        is_captured: false,
                        storage: BindingStorage::Argument,
                        index,
                        is_mutable: true,
                        scope_start: None,
                    },
                );
            }
        }

        let paused_source_range = if core::ptr::eq(self.paused_execution_context.get(), context) {
            self.paused_source_range.borrow().clone()
        } else {
            executable.source_range_at(context.program_counter.get())
        };
        let scope_is_active = |scope_range: Option<LocalVariableScopeRange>| {
            let (Some(scope_range), Some(paused_source_range)) = (scope_range, &paused_source_range) else {
                return true;
            };
            let position = paused_source_range.start;
            scope_range.start <= position && position < scope_range.end
        };

        let lazy_environment = executable.lazy_environment();
        let has_own_environment = lazy_environment.is_some() && own_environment(context).is_some();
        for (index, name) in executable.local_variable_names().iter().enumerate() {
            if name.is_empty() {
                continue;
            }
            // NB: Once the function has an environment, that has the captured bindings, and not the locals.
            if has_own_environment
                && lazy_environment.is_some_and(|environment| index >= environment.first_local as usize)
            {
                continue;
            }
            // NB: A variable can have the name of a parameter, and hides it from the start of the body.
            let variables = lazy_environment
                .and_then(|environment| environment.variable_environment.as_ref())
                .filter(|variables| index >= variables.first_local as usize);
            if variables.is_some_and(|variables| context.program_counter.get() < variables.body_start) {
                continue;
            }
            let scope_range = executable.local_variable_scope_range(index);
            if !scope_is_active(scope_range) {
                continue;
            }

            if let Some(existing) = binding_locations.get(name)
                && existing.storage == BindingStorage::Local
                && (variables.is_none() || existing.scope_start.is_some())
            {
                let Some(scope_range) = scope_range else {
                    continue;
                };
                if existing
                    .scope_start
                    .is_some_and(|scope_start| scope_start >= scope_range.start)
                {
                    continue;
                }
            }
            binding_locations.insert(
                name.clone(),
                BindingLocation {
                    is_captured: lazy_environment.is_some_and(|environment| index >= environment.first_local as usize),
                    storage: BindingStorage::Local,
                    index,
                    is_mutable: executable.local_variable_metadata()[index].is_mutable,
                    scope_start: scope_range.map(|range| range.start),
                },
            );
        }

        binding_locations
    }

    pub fn bindings_for_frame<'vm>(&self, vm: &'vm Vm, context: &ExecutionContext) -> MarkedVec<'vm, FrameBinding> {
        let executable = Executable::from_head(context.executable.get().expect("a frame runs an executable"));
        let binding_locations = self.binding_locations_for_frame(context);
        crate::jit::translate::resolve_deferred_arguments(vm, context);
        let bindings = MarkedVec::with_capacity(vm, binding_locations.len());
        for (name, location) in binding_locations {
            let value = location.value(context, &executable);
            bindings.push(FrameBinding {
                name,
                value,
                is_mutable: location.is_mutable,
            });
        }
        bindings
    }

    pub fn set_did_pause_before_debugger_statement(&self, value: bool) {
        self.did_pause_before_debugger_statement.set(value);
    }

    /// Whether execution paused before the `debugger` statement that is about to run.
    pub fn take_did_pause_before_debugger_statement(&self) -> bool {
        self.did_pause_before_debugger_statement.take()
    }

    pub fn request_pause_on_next_bytecode_execution(&self) {
        self.pause_on_next_bytecode_execution.set(true);
        self.did_change_checks();
    }

    pub fn should_pause_for_step(&self, vm: &Vm, executable: &Executable, bytecode_offset: u32) -> bool {
        let step_state = self.step_state.borrow();
        let Some(state) = step_state.as_ref() else {
            return false;
        };

        let Some(source_range) = executable.source_range_at(bytecode_offset) else {
            return false;
        };
        if source_range.start.line == 0 {
            return false;
        }

        let current_frame_id = vm.running_execution_context_ref().frame_id.get();

        let mut start_context_is_active = false;
        vm.for_each_execution_context_top_to_bottom(|context| {
            if context.frame_id.get() == state.frame_id {
                start_context_is_active = true;
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        });

        let has_moved = || {
            let Some(start_source_range) = &state.source_range else {
                return true;
            };
            !Rc::ptr_eq(&source_range.code, &start_source_range.code)
                || source_range.start.line != start_source_range.start.line
        };

        match state.mode {
            ResumeMode::Continue => unreachable!("continuing clears the step state"),
            ResumeMode::StepInto => current_frame_id != state.frame_id || has_moved(),
            ResumeMode::StepOver => {
                if current_frame_id == state.frame_id {
                    return has_moved();
                }
                !start_context_is_active
            }
            ResumeMode::StepOut => !start_context_is_active,
        }
    }

    pub fn pause_on_exception_if_needed(
        &self,
        vm: &Vm,
        executable: Gc<Executable>,
        bytecode_offset: u32,
        exception: Value,
        exception_will_be_caught: bool,
    ) -> bool {
        if self.pause_on_exceptions.get() == PauseOnExceptions::None {
            return false;
        }
        if self.pause_on_exceptions.get() == PauseOnExceptions::Uncaught && exception_will_be_caught {
            return false;
        }
        if self.last_paused_exception.get() == Some(exception) {
            return false;
        }

        if !self.pause_execution(
            vm,
            executable,
            bytecode_offset,
            PauseReason::Exception,
            Some(exception),
            exception_will_be_caught,
        ) {
            return false;
        }

        self.last_paused_exception.set(Some(exception));
        true
    }

    pub fn did_finish_exception_propagation(&self, exception: Value) {
        if self.last_paused_exception.get() == Some(exception) {
            self.last_paused_exception.set(None);
        }
    }

    pub fn did_finish_bytecode_execution(&self) {
        *self.step_state.borrow_mut() = None;
        self.last_paused_exception.set(None);
        self.has_breakpoints_in_running_frames.set(false);
        self.did_change_checks();
    }

    pub fn set_pause_on_exceptions(&self, mode: PauseOnExceptions) {
        self.pause_on_exceptions.set(mode);
        self.did_change_checks();
    }

    pub fn add_breakpoint(
        &self,
        filename: Utf16View<'_>,
        line: u32,
        column: Option<u32>,
    ) -> Result<BreakpointID, &'static str> {
        self.add_breakpoint_impl(None, filename, line, column)
    }

    pub fn add_breakpoint_for_source_code(
        &self,
        source_code: Rc<SourceCode>,
        line: u32,
        column: Option<u32>,
    ) -> Result<BreakpointID, &'static str> {
        let filename = source_code.filename().clone();
        self.add_breakpoint_impl(Some(source_code), Utf16View::of_string(&filename), line, column)
    }

    fn add_breakpoint_impl(
        &self,
        source_code: Option<Rc<SourceCode>>,
        filename: Utf16View<'_>,
        line: u32,
        column: Option<u32>,
    ) -> Result<BreakpointID, &'static str> {
        if line == 0 {
            return Err("Breakpoint line must be greater than zero");
        }

        for breakpoint in self.breakpoints.borrow().iter() {
            if is_same_source_code(breakpoint.source_code.as_ref(), source_code.as_ref())
                && Utf16View::of_string(&breakpoint.filename) == filename
                && breakpoint.line == line
                && breakpoint.column == column
            {
                return Ok(breakpoint.id);
            }
        }

        if self.next_breakpoint_id.get() == BreakpointID::MAX {
            return Err("Too many breakpoints");
        }

        let breakpoint = Breakpoint {
            id: self.next_breakpoint_id.get(),
            source_code,
            filename: filename.to_utf16_string(),
            line,
            column,
        };
        self.next_breakpoint_id.set(breakpoint.id + 1);
        self.breakpoints.borrow_mut().push(breakpoint.clone());
        self.resolve_breakpoint(&breakpoint);
        Ok(breakpoint.id)
    }

    pub fn remove_breakpoint(&self, breakpoint_id: BreakpointID) -> bool {
        let mut breakpoints = self.breakpoints.borrow_mut();
        let Some(index) = breakpoints.iter().position(|breakpoint| breakpoint.id == breakpoint_id) else {
            return false;
        };
        breakpoints.remove(index);
        drop(breakpoints);

        for executable in self.executables.borrow().iter() {
            executable.remove_debugger_breakpoint(breakpoint_id);
        }
        self.did_change_checks();
        true
    }

    pub fn breakpoints(&self) -> Vec<Breakpoint> {
        self.breakpoints.borrow().clone()
    }

    /// Whether the breakpoint has a place in any of the code that the debugger knows of, whether or not the function
    /// that the place is in has run yet.
    pub fn is_breakpoint_resolved(&self, breakpoint_id: BreakpointID) -> bool {
        let breakpoints = self.breakpoints.borrow();
        let Some(breakpoint) = breakpoints.iter().find(|breakpoint| breakpoint.id == breakpoint_id) else {
            return false;
        };
        self.executables
            .borrow()
            .iter()
            .any(|executable| self.position_of_breakpoint(breakpoint, executable).is_some())
    }

    pub fn register_executable(&self, executable: Gc<Executable>) {
        if !self.executables.borrow_mut().insert(executable) {
            return;
        }
        for breakpoint in self.breakpoints.borrow().iter() {
            self.resolve_breakpoint_in_executable(breakpoint, &executable);
        }
    }

    /// Forgets the executables that died in this collection, as LibGC prunes a WeakHashSet.
    pub fn remove_dead_executables(&self, sweep: &Sweep<'_>) {
        let mut executables = self.executables.borrow_mut();
        executables.retain(|executable| !sweep.is_dead(*executable));
        if sweep.moves_cells() {
            for executable in executables.iter() {
                // SAFETY: Only running and creating executables changes the set, which nothing does until the
                //         collection is over.
                unsafe { sweep.record_slot(executable) };
            }
        }
        self.breakpoint_positions.remove_dead_sources();
    }

    fn resolve_breakpoint(&self, breakpoint: &Breakpoint) {
        for executable in self.executables.borrow().iter() {
            self.resolve_breakpoint_in_executable(breakpoint, executable);
        }
    }

    fn resolve_breakpoint_in_executable(&self, breakpoint: &Breakpoint, executable: &Executable) {
        let Some(position) = self.position_of_breakpoint(breakpoint, executable) else {
            return;
        };
        if let Some(entry) = executable
            .source_positions()
            .find(|entry| entry.line == position.line && entry.column == position.column)
        {
            let had_breakpoints = executable.has_debugger_breakpoints();
            executable.add_debugger_breakpoint(entry.bytecode_offset, breakpoint.id);
            if !had_breakpoints {
                self.did_add_first_breakpoint(executable);
            }
        }
    }

    /// Has the frames of `executable` that run already check for its breakpoints.
    fn did_add_first_breakpoint(&self, executable: &Executable) {
        let vm = self.vm();
        crate::jit::debugging::did_add_first_breakpoint(vm, executable);
        vm.for_each_live_execution_context(|context| {
            if context
                .executable
                .get()
                .is_some_and(|running| core::ptr::eq(running.as_ptr(), &raw const executable.head))
            {
                self.has_breakpoints_in_running_frames.set(true);
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        });
        self.did_change_checks();
    }

    /// The place of the breakpoint in the source code of the executable, which may be in another executable of it: the
    /// first position at or after the line and column of the breakpoint.
    /// NB: This goes by all the positions of the source code, as functions that have not run yet have no executables.
    fn position_of_breakpoint(&self, breakpoint: &Breakpoint, executable: &Executable) -> Option<BreakpointPosition> {
        let source = executable.position_source();
        match &breakpoint.source_code {
            Some(source_code) => {
                if source_code_pointer(executable) != Rc::as_ptr(source_code) {
                    return None;
                }
            }
            None => {
                let filename = executable.source_code()?.filename();
                // NB: Every inline script of a document has the filename of the document, so a breakpoint that is
                //     before the first line of a script belongs to something else in the document.
                if *filename != breakpoint.filename || breakpoint.line < source.options.initial_line_number {
                    return None;
                }
            }
        }

        let positions = self.breakpoint_positions.positions_of(source);
        let requested_position = BreakpointPosition {
            line: breakpoint.line,
            column: breakpoint.column.unwrap_or(0),
        };
        let index = positions.partition_point(|position| *position < requested_position);
        positions.get(index).copied()
    }

    fn clear_executable_breakpoints(&self) {
        for executable in self.executables.borrow().iter() {
            executable.clear_debugger_breakpoints();
        }
    }

    pub fn should_pause_on_next_bytecode_execution(&self, executable: &Executable, bytecode_offset: u32) -> bool {
        if !self.pause_on_next_bytecode_execution.get() {
            return false;
        }

        if executable
            .source_range_at(bytecode_offset)
            .is_some_and(|source_range| source_range.start.line > 0)
        {
            return true;
        }

        for entry in executable.source_positions() {
            if entry.bytecode_offset > bytecode_offset && entry.line > 0 {
                return false;
            }
        }

        true
    }
}

impl Drop for Debugger {
    fn drop(&mut self) {
        self.clear_executable_breakpoints();
    }
}

// SAFETY: The debugger only keeps the last exception it paused at and its copies of frames alive.
unsafe impl Trace for Debugger {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.last_paused_exception.trace(visitor);
        // SAFETY: Nothing writes the list while a collection traces it.
        unsafe { ref_cell_for_trace(&self.copies_of_compiled_frames) }.trace(visitor);
    }
}

/// An environment for code that is evaluated in `environment` of the frame, which has the this value, the new target
/// and the home object of the frame's function if no environment of that does.
fn environment_with_this_value(vm: &Vm, context: &ExecutionContext, environment: Gc<Environment>) -> Gc<Environment> {
    let Some(function) = context.function.get() else {
        return environment;
    };
    if function
        .downcast::<EcmascriptFunctionObject>()
        .is_none_or(|function| function.is_arrow_function())
    {
        return environment;
    }
    let outer = environment_of_closure(context);
    let mut current = Some(environment);
    while let Some(inner) = current.filter(|_| current != outer) {
        if inner.downcast_ref::<FunctionEnvironment>().is_some() {
            return environment;
        }
        current = Environment::outer_environment(&inner);
    }
    let function_environment = FunctionEnvironment::create(vm, Some(environment), None);
    function_environment.set_function_object(function);
    function_environment.set_this_binding_status(ThisBindingStatus::Uninitialized);
    function_environment.set_new_target(context.new_target.get());
    let this_value = context.this_value.get();
    if !this_value.is_empty() {
        function_environment.bind_this_value(vm, this_value).must();
    }
    function_environment.upcast()
}

/// The environment around the function of the frame.
fn environment_of_closure(context: &ExecutionContext) -> Option<Gc<Environment>> {
    context
        .function
        .get()?
        .downcast::<EcmascriptFunctionObject>()?
        .environment()
}

/// The innermost environment that the code of the frame created for its function, if it did so itself and already has.
fn own_environment(context: &ExecutionContext) -> Option<Gc<Environment>> {
    let executable = Executable::from_head(context.executable.get()?);
    let lazy_environment = executable.lazy_environment()?;
    if !context.frame_initialized.get() {
        return None;
    }
    let outer = environment_of_closure(context);
    let environment_inside = |register: u32, outer: Option<Gc<Environment>>| {
        // NB: The register is empty until the code creates the environment, or still has a temporary of the parameters.
        context
            .register(register)
            .get()
            .to_environment()
            .filter(|environment| Environment::outer_environment(environment) == outer)
    };
    // NB: Code leaves all scopes before it goes back to the environment around the function. The registers of a frame
    //     in compiled code may not be in memory.
    let running = context.lexical_environment.get();
    if running != outer {
        return running;
    }
    let environment = environment_inside(Register::SAVED_LEXICAL_ENVIRONMENT.0, outer)?;
    lazy_environment
        .variable_environment
        .as_ref()
        .filter(|variables| context.program_counter.get() >= variables.body_start)
        .and_then(|variables| environment_inside(variables.register, Some(environment)))
        .or(Some(environment))
}

/// ExecutionContext::local_variables()
fn local_variables<'context>(context: &'context ExecutionContext, executable: &Executable) -> &'context [Cell<Value>] {
    let local_index_base = executable.local_index_base() as usize;
    &context.slots()[local_index_base..local_index_base + executable.local_variable_names().len()]
}

fn source_code_pointer(executable: &Executable) -> *const SourceCode {
    executable.source_code().map_or(core::ptr::null(), Rc::as_ptr)
}

fn is_same_source_code(a: Option<&Rc<SourceCode>>, b: Option<&Rc<SourceCode>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Rc::ptr_eq(a, b),
        _ => false,
    }
}
