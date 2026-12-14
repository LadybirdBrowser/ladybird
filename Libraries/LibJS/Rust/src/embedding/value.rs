/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Values and their conversions. Every function runs on the thread that owns the VM, and the conversions that can
//! throw follow the completion conventions of abi_types.rs.

use crate::embedding::abi_types::{
    JSOwnedUtf16String, completion_writing_result_to, owned_utf16_string_into_abi, value_from_abi, vm_from_abi,
};
use crate::layout::host_class::{JSCompletion, JSVM, JSValue};

/// ToInt32(value), written to `out`. Call on the VM's thread.
///
/// # Safety
///
/// `vm` must be the embedder's VM, `value` a value of it, and `out` valid for writing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_value_to_i32(vm: *mut JSVM, value: JSValue, out: *mut i32) -> JSCompletion {
    // SAFETY: The caller passes its VM.
    let vm = unsafe { vm_from_abi(vm) };
    let result = value_from_abi(value).to_i32(vm);
    // SAFETY: The caller passes an out parameter valid for writing.
    unsafe { completion_writing_result_to(result, out) }
}

/// ToString(value), written to `out`. The caller owns the string. Call on the VM's thread.
///
/// # Safety
///
/// `vm` must be the embedder's VM, `value` a value of it, and `out` valid for writing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_value_to_utf16_string(
    vm: *mut JSVM,
    value: JSValue,
    out: *mut JSOwnedUtf16String,
) -> JSCompletion {
    // SAFETY: The caller passes its VM.
    let vm = unsafe { vm_from_abi(vm) };
    let result = value_from_abi(value)
        .to_utf16_string(vm)
        .map(owned_utf16_string_into_abi);
    // SAFETY: The caller passes an out parameter valid for writing.
    unsafe { completion_writing_result_to(result, out) }
}
