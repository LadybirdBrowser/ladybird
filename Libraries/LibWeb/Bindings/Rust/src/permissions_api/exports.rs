/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry points through which LibWeb's C++ code reaches the Permissions API, declared in
//! Libraries/LibWeb/PermissionsAPI/Permissions.cpp.

use libjs_rust::api::Vm;

use crate::permissions_api::permission_store::{FfiPermissionSnapshot, apply_snapshot, store_snapshot};

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_permissions_api_store_snapshot(snapshot: &FfiPermissionSnapshot<'_>) -> bool {
    store_snapshot(snapshot)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_permissions_api_apply_snapshot(snapshot: &FfiPermissionSnapshot<'_>) -> bool {
    apply_snapshot(Vm::of_this_thread(), snapshot)
}
