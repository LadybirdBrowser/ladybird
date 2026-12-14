/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The [[ErrorData]] of host objects.

use core::ffi::c_void;

use crate::embedding::abi_types::{error_data_cell_from_abi, error_data_from_abi};
use crate::interpreter::vm::Vm;
use crate::layout::object::Object;
use crate::runtime::error_data::ErrorData;

/// The error data that the error_data hook of a host class returned for `object`: error data, an error data
/// cell, or null for none.
///
/// # Safety
///
/// `error_data` must be null or the error data or error data cell of a cell that `object` keeps alive.
pub unsafe fn error_data_from_host_hook(object: &Object, error_data: *mut c_void) -> Option<&ErrorData> {
    if error_data.is_null() {
        return None;
    }
    // NB: The objects of several realms may give the same error data cell, whose frames script of the realm of the
    //     object may not see.
    // SAFETY: The caller guarantees that the object keeps the error data alive, as long as the object itself.
    if let Some(cell) = unsafe { error_data_cell_from_abi(error_data.cast_const().cast()) } {
        return Some(cell.error_data_for(Vm::of_cell(object), object.shape().realm()));
    }
    // SAFETY: As above.
    Some(unsafe { error_data_from_abi(error_data.cast_const().cast()) })
}
