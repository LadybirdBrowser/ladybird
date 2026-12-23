/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Creating native functions.
//!
//! The functions here follow the contract object.rs states for the embedding module.

#![allow(
    clippy::missing_safety_doc,
    reason = "object.rs states the contract every exported function shares"
)]

use core::ffi::{c_char, c_void};
use core::mem::offset_of;
use core::ptr::NonNull;
use std::sync::Arc;

use crate::embedding::abi_types::{
    JSRealm, completion_from_abi, object_into_abi, optional_cell_from_abi, property_key_from_abi, vm_from_abi,
    vm_into_abi,
};
use crate::gc::foreign::ForeignCellSlot;
use crate::gc::visitor::{Trace, Visitor};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::function_object::{EcmascriptFunctionObject, FunctionObject};
use crate::layout::host_class::{JSCompletion, JSObject, JSPropertyKey, JSVM};
use crate::layout::value::Value;
use crate::layout_forward::{RawNativeFunctionPointer, RawNativeFunctionResult};
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::native_function::{NativeFunction, RawNativeFunction};

/// A raw native function: LibJS's NativeFunctionPointer, ThrowCompletionOr<Value> (*)(VM&). It reads its arguments,
/// this value and callee from the running execution context. C++ returns the 16-byte ThrowCompletionOr in two
/// registers, as C returns a JSCompletion, except on Mach-O x86_64 and Windows, where it returns it through a buffer
/// the caller passes first.
#[cfg(not(any(all(target_arch = "x86_64", target_vendor = "apple"), target_os = "windows")))]
pub type JSNativeFunction = Option<unsafe extern "C" fn(vm: *mut JSVM) -> JSCompletion>;

/// A raw native function: LibJS's NativeFunctionPointer, ThrowCompletionOr<Value> (*)(VM&). It reads its arguments,
/// this value and callee from the running execution context. C++ returns the 16-byte ThrowCompletionOr in two
/// registers, as C returns a JSCompletion, except on Mach-O x86_64 and Windows, where it returns it through a buffer
/// the caller passes first.
#[cfg(any(all(target_arch = "x86_64", target_vendor = "apple"), target_os = "windows"))]
pub type JSNativeFunction = Option<unsafe extern "C" fn(result: *mut JSCompletion, vm: *mut JSVM)>;

const _: () = assert!(size_of::<JSNativeFunction>() == size_of::<RawNativeFunctionPointer>());
const _: () = assert!(size_of::<JSCompletion>() == size_of::<RawNativeFunctionResult>());
const _: () = assert!(offset_of!(JSCompletion, payload) == offset_of!(RawNativeFunctionResult, payload));
const _: () = assert!(offset_of!(JSCompletion, variant) == offset_of!(RawNativeFunctionResult, variant));

pub(crate) fn raw_native_function_from_abi(function: JSNativeFunction) -> RawNativeFunctionPointer {
    // SAFETY: The two types differ only in the names of the VM pointer and of the completion struct, which have the
    //         same layout, so they describe the same calling convention.
    unsafe { core::mem::transmute::<JSNativeFunction, RawNativeFunctionPointer>(function) }
}

/// The behaviour of a closure function: called with the context the closure was created with and the VM, it reads its
/// arguments like a raw native function.
pub type JSClosureCall = Option<unsafe extern "C" fn(context: *mut c_void, vm: *mut JSVM) -> JSCompletion>;

/// An embedder's closure: a call and the C++ GC cell it captures, which the function keeps alive.
struct HostClosure {
    call: unsafe extern "C" fn(context: *mut c_void, vm: *mut JSVM) -> JSCompletion,
    context: ForeignCellSlot,
}

// SAFETY: The context is the only cell a closure holds.
unsafe impl Trace for HostClosure {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.context.trace(visitor);
    }
}

/// # Safety
///
/// `context` must be null or a live cell of the VM's heap.
unsafe fn host_closure_from_abi(call: JSClosureCall, context: *mut c_void) -> HostClosure {
    let closure = HostClosure {
        call: call.expect("the closure has a call"),
        context: ForeignCellSlot::empty(),
    };
    // SAFETY: The caller passes null or a live cell, which the closure keeps alive from here on.
    unsafe { closure.context.set(NonNull::new(context)) };
    closure
}

fn call_host_closure(vm: &Vm, closure: &HostClosure) -> ThrowCompletionOr<Value> {
    // SAFETY: The embedder created the closure with a call that takes this context and the VM. Nothing of the
    //         runtime's state is borrowed while the call runs, as it may call back into the VM.
    let completion = unsafe { (closure.call)(closure.context.as_ptr(), vm_into_abi(vm)) };
    completion_from_abi(completion)
}

/// # Safety
///
/// `prefix` must be null or point to `prefix_length` bytes of UTF-8.
unsafe fn prefix_from_abi<'prefix>(prefix: *const c_char, prefix_length: usize) -> Option<&'prefix str> {
    if prefix.is_null() {
        return None;
    }
    // SAFETY: The caller passes `prefix_length` bytes at `prefix`.
    let bytes = unsafe { ak::slice_from_raw_parts(prefix.cast::<u8>(), prefix_length) };
    Some(core::str::from_utf8(bytes).expect("the prefix is UTF-8"))
}

// Creating native functions

/// CreateBuiltinFunction with a raw native function as its behaviour, as C++ NativeFunction::create() does: "length"
/// is the length, "name" is the key, after the prefix (null for none, or `prefix_length` bytes of UTF-8 such as
/// "get") and a space. Its [[Realm]] is the realm, or the current realm when that is null. Borrows the key. Returns an
/// unrooted function. Main thread only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_function_create_native(
    vm: *mut JSVM,
    behaviour: JSNativeFunction,
    length: i32,
    name: *const JSPropertyKey,
    realm: *mut JSRealm,
    prefix: *const c_char,
    prefix_length: usize,
) -> *mut JSObject {
    // SAFETY: See the module documentation.
    let (vm, name, realm, prefix) = unsafe {
        (
            vm_from_abi(vm),
            property_key_from_abi(name),
            optional_cell_from_abi::<JSRealm>(realm),
            prefix_from_abi(prefix, prefix_length),
        )
    };
    object_into_abi(RawNativeFunction::create(
        vm,
        raw_native_function_from_abi(behaviour),
        length,
        name,
        realm,
        prefix,
        None,
    ))
}

/// js_function_create_native() for a closure: the function calls `call` with `context`, which is null or a C++ GC cell
/// that the function keeps alive for as long as it lives, such as the GC::Function the facade wraps an AK::Function
/// in. Borrows the key. Returns an unrooted function. Main thread only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_function_create_closure(
    vm: *mut JSVM,
    call: JSClosureCall,
    context: *mut c_void,
    length: i32,
    name: *const JSPropertyKey,
    realm: *mut JSRealm,
    prefix: *const c_char,
    prefix_length: usize,
) -> *mut JSObject {
    // SAFETY: See the module documentation. The context is null or a live cell.
    let (vm, closure, name, realm, prefix) = unsafe {
        (
            vm_from_abi(vm),
            host_closure_from_abi(call, context),
            property_key_from_abi(name),
            optional_cell_from_abi::<JSRealm>(realm),
            prefix_from_abi(prefix, prefix_length),
        )
    };
    object_into_abi(NativeFunction::create(
        vm,
        closure,
        call_host_closure,
        length,
        name,
        realm,
        prefix,
        None,
    ))
}

/// Compiles an ECMAScript function right away from the feedback it has, unless it has code, as `jit.compile()` of
/// test-js does. Returns whether it has code afterwards, or true where the JIT compiles nothing, so that a test can
/// check that compiled code runs a site with the same expectation either way. Main thread only.
pub fn compile_function_now(vm: &Vm, function: Gc<FunctionObject>) -> bool {
    if !crate::jit::tier_up::compiles(vm) {
        return true;
    }
    function
        .downcast::<EcmascriptFunctionObject>()
        .is_some_and(|function| crate::jit::tier_up::compile_now(vm, function))
}

/// Whether two ECMAScript functions run the same compiled code, which compiles them if they did not run yet. Main
/// thread only.
pub fn functions_share_code(vm: &Vm, a: Gc<FunctionObject>, b: Gc<FunctionObject>) -> bool {
    let compiled_executable = |function: Gc<FunctionObject>| {
        function
            .downcast::<EcmascriptFunctionObject>()?
            .compiled_executable(vm)
            .ok()
    };
    match (compiled_executable(a), compiled_executable(b)) {
        (Some(a), Some(b)) => Arc::ptr_eq(a.code(), b.code()),
        _ => false,
    }
}
