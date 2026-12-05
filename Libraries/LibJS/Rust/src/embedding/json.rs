/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! JSON parsing.
//!
//! The functions here follow the contract object.rs states for the embedding module, and run in the current realm,
//! whose intrinsics the values they create use.

#![allow(
    clippy::missing_safety_doc,
    reason = "object.rs states the contract every exported function shares"
)]

use crate::embedding::abi_types::{JSUtf16View, completion_into_abi, vm_from_abi};
use crate::layout::host_class::{JSCompletion, JSVM};
use crate::runtime::json_object::JSONObject;

/// ParseJSON ( text ) without a reviver, whose payload is the value the JSON text describes. Text that is not JSON
/// throws a SyntaxError. The text is borrowed for the call. Main thread only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_json_parse(vm: *mut JSVM, text: JSUtf16View) -> JSCompletion {
    // SAFETY: See the module documentation; the view is of code units that outlive the call.
    let (vm, text) = unsafe { (vm_from_abi(vm), text.as_view()) };
    completion_into_abi(JSONObject::parse_json(vm, text, None))
}
