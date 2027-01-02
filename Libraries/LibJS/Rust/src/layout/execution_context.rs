/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;
use core::mem::offset_of;
use core::ptr::NonNull;

use libjs_abi::SuspendKind;

use super::cell::Gc;
use super::environment::{Environment, PrivateEnvironment};
use super::executable::ExecutableHead;
use super::function_object::FunctionObject;
use super::realm::Realm;
use super::value::Value;
use crate::layout_forward::gc_member::remember;
use crate::layout_forward::{Module, Script};

/// [[ScriptOrModule]]: null, a Script Record or a Module Record.
#[derive(Clone, Copy)]
pub enum ScriptOrModule {
    Empty,
    Script(Gc<Script>),
    Module(Gc<Module>),
}

/// A ScriptOrModule in one word, which is what frames and shared function data keep: zero for Empty, otherwise the
/// pointer to the cell with its lowest bit set for a module. The interpreter copies it around and clears it by zeroing.
#[repr(transparent)]
pub struct ScriptOrModuleSlot(Cell<u64>);

pub const SCRIPT_OR_MODULE_SLOT_MODULE_BIT: u64 = 1;

impl ScriptOrModuleSlot {
    pub fn new(value: ScriptOrModule) -> Self {
        Self(Cell::new(Self::encode(value)))
    }

    fn encode(value: ScriptOrModule) -> u64 {
        match value {
            ScriptOrModule::Empty => 0,
            ScriptOrModule::Script(script) => script.as_ptr() as u64,
            ScriptOrModule::Module(module) => module.as_ptr() as u64 | SCRIPT_OR_MODULE_SLOT_MODULE_BIT,
        }
    }

    pub fn get(&self) -> ScriptOrModule {
        let word = self.0.get();
        let Some(pointer) = NonNull::new((word & !SCRIPT_OR_MODULE_SLOT_MODULE_BIT) as *mut u8) else {
            return ScriptOrModule::Empty;
        };
        // SAFETY: A slot holds what encode() made of a live script or module, which whoever holds the slot traces.
        unsafe {
            if word & SCRIPT_OR_MODULE_SLOT_MODULE_BIT != 0 {
                ScriptOrModule::Module(Gc::from_non_null(pointer.cast()))
            } else {
                ScriptOrModule::Script(Gc::from_non_null(pointer.cast()))
            }
        }
    }

    pub fn set(&self, value: ScriptOrModule) {
        // SAFETY: A slot in the heap is in a live cell of the heap of this thread, as the cell is borrowed.
        unsafe { remember(&raw const self.0) };
        self.0.set(Self::encode(value));
    }

    pub fn word(&self) -> u64 {
        self.0.get()
    }
}

/// Mirrors JS::ExecutionContext field for field: the interpreter builds whole frames inline, so a field it does not
/// know about would be left uninitialized in those frames. The frame's value slots follow it directly.
#[repr(C)]
pub struct ExecutionContext {
    pub function: Cell<Option<Gc<FunctionObject>>>,
    /// The [[Realm]] of a frame without a function, which native code makes. A frame with a function runs in the
    /// function's realm, and this holds an old value: read it through `ExecutionContext::realm()`. The exception is
    /// the lightweight frame the interpreter or JIT code makes for a call of a native function, which has no
    /// executable: it keeps the caller's realm, which its return or unwinding makes current again.
    pub realm_without_function: Cell<Option<Gc<Realm>>>,
    /// The [[ScriptOrModule]] of a frame without a function, which native code makes. A frame with a function gets
    /// it from the function, and this holds an old value: read it through `ExecutionContext::script_or_module()`.
    pub script_or_module_without_function: ScriptOrModuleSlot,
    pub lexical_environment: Cell<Option<Gc<Environment>>>,
    /// The [[VariableEnvironment]] of a frame that keeps its own (see `ExecutionContext::keeps_variable_environment()`).
    /// Other frames get it from their function, and this holds an old value: read it through
    /// `ExecutionContext::variable_environment()`.
    pub variable_environment_in_frame: Cell<Option<Gc<Environment>>>,
    /// The [[PrivateEnvironment]] of a frame without a function, or of a frame whose code starts with
    /// `EnterWithOwnEnvironments`. Other frames get it from their function, and this holds an old value: read it
    /// through `ExecutionContext::private_environment()`.
    pub private_environment_in_frame: Cell<Option<Gc<PrivateEnvironment>>>,
    /// Tells frames apart for the debugger and the JIT. Frames have none (0) until something asks (see
    /// Vm::frame_id_of()).
    pub frame_id: Cell<u64>,
    // OPTIMIZATION: New frames start with a zero word here: the program counter, the flags and the suspend kind.
    pub program_counter: Cell<u32>,
    pub caller_is_construct: Cell<bool>,
    pub frame_initialized: Cell<bool>,
    /// Only valid while `is_suspended()` is true.
    pub suspend_kind: Cell<SuspendKind>,
    /// An async function's first suspension returned its promise to the caller.
    pub is_resumed_async_function: Cell<bool>,
    /// Only valid in frames of code that can yield or await.
    pub yield_continuation: Cell<u32>,
    /// Non-standard: The low half of the frame pointer of the JIT frame that runs the frame, which only code compiled for
    /// a debugger stores (see jit::debugging). Only valid while `runs_jit_code` is set.
    pub jit_frame_pointer_low_half: Cell<u32>,
    /// The empty value means the frame has no this value.
    pub this_value: Cell<Value>,
    pub executable: Cell<Option<Gc<ExecutableHead>>>,
    pub caller_frame: Cell<*mut ExecutionContext>,
    pub passed_argument_count: Cell<u32>,
    pub caller_return_pc: Cell<u32>,
    pub caller_dst_raw: Cell<u32>,
    pub registers_and_constants_and_locals_and_arguments_count: Cell<u32>,
    pub argument_count: Cell<u32>,
    /// Non-standard: Set on an inline frame whose caller is waiting for it in native code (a call made by JIT code)
    /// rather than in the interpreter. Returning from such a frame, or unwinding it for an exception, leaves the
    /// interpreter.
    pub returns_to_native_caller: Cell<bool>,
    /// Non-standard: Set while JIT code runs the frame. An executable keeps its discarded JIT code until no live
    /// frame of it is run by JIT code (see jit::code::detach_discarded_jit_code_if_unused()).
    pub runs_jit_code: Cell<bool>,
    /// Non-standard: Set on an inline frame of a derived constructor whose frame has its this value (see
    /// `function_with_frame_as_this_environment()`). Returning undefined from such a frame returns its this value,
    /// which is empty if super() was never called, so that its caller can finish [[Construct]] after the frame is
    /// gone. Such a frame has `caller_is_construct` set too, which keeps a single test on the return path of other
    /// frames.
    pub caller_is_derived_construct: Cell<bool>,
    /// Non-standard: Set on an inline frame of an async function until the function returns, throws or awaits for
    /// the first time, which returns the function's promise to the frame's caller (see
    /// `Vm::return_promise_from_running_frame()`). Such a frame has `caller_is_construct` set too, which keeps a
    /// single test on the return path of other frames.
    pub returns_promise_to_caller: Cell<bool>,
    /// The [[NewTarget]] of the call, or undefined. Frames of functions whose environment has no this binding read
    /// new.target and the new target of super() from here rather than from a function environment.
    pub new_target: Cell<Value>,
}

impl ExecutionContext {
    pub const NO_YIELD_CONTINUATION: u32 = u32::MAX;

    /// Whether the code of the context stopped at a yield or an await that it resumes from, rather than completing.
    pub fn is_suspended(&self) -> bool {
        self.yield_continuation.get() != Self::NO_YIELD_CONTINUATION
    }
}

const _: () = assert!(align_of::<ExecutionContext>() == size_of::<Value>());
const _: () = assert!(
    offset_of!(ExecutionContext, program_counter).is_multiple_of(8)
        && offset_of!(ExecutionContext, suspend_kind) + 1 == offset_of!(ExecutionContext, is_resumed_async_function)
        && offset_of!(ExecutionContext, is_resumed_async_function) + 1
            == offset_of!(ExecutionContext, yield_continuation)
);
