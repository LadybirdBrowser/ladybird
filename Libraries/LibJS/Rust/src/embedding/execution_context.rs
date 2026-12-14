/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Execution contexts, the execution context stack and the interpreter stack.
//!
//! A JSExecutionContext is the runtime's ExecutionContext. LibJS/Embedding/Layout.h gives the offset and size of each
//! of its fields as JS_LAYOUT_EXECUTION_CONTEXT_*, and its value slots, the arguments last, follow it directly. An
//! embedder reads and writes the fields there, among them the this value and the skip-when-determining-incumbent
//! counter. The realm and the ScriptOrModule of a context with a function come from the function: it reads the realm
//! of an ECMAScript function from its shape and that of another function with js_execution_context_realm(), and the
//! ScriptOrModule of an ECMAScript function from its shared data at
//! JS_LAYOUT_SHARED_FUNCTION_INSTANCE_DATA_SCRIPT_OR_MODULE_OFFSET. It also finds the running context at
//! JS_LAYOUT_VM_RUNNING_EXECUTION_CONTEXT_OFFSET in the VM, and with it the current realm and the arguments and this
//! value of the running code, without a call.
//!
//! Every function here must be called on the thread that runs the VM.

use core::ptr::NonNull;

use crate::embedding::abi_types::{JSRealm, optional_cell_into_abi, vm_from_abi};
use crate::interpreter::execution_context::OwnedExecutionContext;
use crate::layout::execution_context::ExecutionContext;
use crate::layout::host_class::JSVM;

/// An execution context, laid out as the JS_LAYOUT_EXECUTION_CONTEXT_* values of LibJS/Embedding/Layout.h describe.
pub struct JSExecutionContext {
    _opaque: [u8; 0],
}

fn execution_context_from_abi(execution_context: *mut JSExecutionContext) -> NonNull<ExecutionContext> {
    NonNull::new(execution_context.cast()).expect("the embedder passes an execution context")
}

fn execution_context_to_abi(execution_context: Option<NonNull<ExecutionContext>>) -> *mut JSExecutionContext {
    execution_context.map_or(core::ptr::null_mut(), |execution_context| {
        execution_context.as_ptr().cast()
    })
}

/// ExecutionContext::create(): a new execution context with room for `registers_and_locals_count` registers and locals,
/// `constant_count` constants and `argument_count` arguments. The caller owns it and frees it with
/// js_execution_context_destroy(). Its argument slots are uninitialized, and the caller fills them before the context
/// is pushed. The garbage collector only sees what the context holds while the context is on an execution
/// context stack.
///
/// # Safety
///
/// Must be called on the thread that runs the VM.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_execution_context_create(
    registers_and_locals_count: u32,
    constant_count: u32,
    argument_count: u32,
) -> *mut JSExecutionContext {
    let execution_context = OwnedExecutionContext::create(registers_and_locals_count, constant_count, argument_count);
    execution_context_to_abi(Some(execution_context.into_raw()))
}

/// Frees an execution context that js_execution_context_create() returned.
///
/// # Safety
///
/// `execution_context` must come from that function, must not be freed already, and must not be on an
/// execution context stack, a saved one included. Must be called on the thread that runs the VM.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_execution_context_destroy(execution_context: *mut JSExecutionContext) {
    // SAFETY: The caller passes a context that js_execution_context_create() gave up ownership of.
    drop(unsafe { OwnedExecutionContext::from_raw(execution_context_from_abi(execution_context)) });
}

/// VM::push_execution_context(): pushes `execution_context` onto the execution context stack, which makes it the
/// running execution context. The stack does not own it.
///
/// # Safety
///
/// `vm` must be a live VM, and `execution_context` a live execution context that stays live until it is popped. Must be
/// called on the thread that runs the VM.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_execution_context_push(vm: *mut JSVM, execution_context: *mut JSExecutionContext) {
    // SAFETY: The caller passes a live VM.
    let vm = unsafe { vm_from_abi(vm) };
    vm.push_execution_context(execution_context_from_abi(execution_context));
}

/// ExecutionContext::realm(): the [[Realm]] of `execution_context`, or null. That of a context with a function is the
/// function's, and the field holds it only for a context without one.
///
/// # Safety
///
/// `execution_context` must be a live execution context. Must be called on the thread that runs the VM.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_execution_context_realm(execution_context: *const JSExecutionContext) -> *mut JSRealm {
    assert!(!execution_context.is_null(), "the embedder passes an execution context");
    // SAFETY: The caller passes a live execution context.
    let execution_context = unsafe { &*execution_context.cast::<ExecutionContext>() };
    optional_cell_into_abi::<JSRealm>(execution_context.realm())
}
