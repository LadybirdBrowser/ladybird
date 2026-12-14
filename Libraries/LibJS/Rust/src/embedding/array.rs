/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Reading and writing the indexed storage of objects.
//!
//! The functions here follow the contract object.rs states for the embedding module.

#![allow(
    clippy::missing_safety_doc,
    reason = "object.rs states the contract every exported function shares"
)]

use crate::embedding::abi_types::cell_from_abi;
use crate::layout::host_class::{JSObject, JSValue};
use crate::layout::value::Value;
use crate::runtime::property_attributes::DEFAULT_ATTRIBUTES;

/// The size of the object's indexed storage: the length of an array, or one past its highest index. Main thread only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_array_indexed_array_like_size(object: *mut JSObject) -> u32 {
    // SAFETY: See the module documentation.
    unsafe { cell_from_abi::<JSObject>(object) }.indexed_array_like_size()
}

/// Appends a writable, enumerable and configurable element to the object's indexed storage, without running any
/// internal method. Main thread only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_array_indexed_append(object: *mut JSObject, value: JSValue) {
    // SAFETY: See the module documentation.
    unsafe { cell_from_abi::<JSObject>(object) }.indexed_append(Value::from_bits(value), DEFAULT_ATTRIBUTES);
}

/// Removes the first element of the object's indexed storage, which must not be empty, shifting the others down. Main
/// thread only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_array_indexed_take_first(object: *mut JSObject) {
    // SAFETY: See the module documentation.
    unsafe { cell_from_abi::<JSObject>(object) }.indexed_take_first();
}
