/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry points through which LibWeb's C++ code reaches the Permissions API, declared in
//! Libraries/LibWeb/PermissionsAPI/PermissionStore.cpp.

use libjs_rust::api::Vm;

use crate::permissions_api::permission_store::update_statuses_of_this_agent;

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_permissions_api_update_statuses_of_this_agent(revision: u64, store_changed: bool) -> bool {
    let vm = Vm::of_this_thread();
    update_statuses_of_this_agent(vm, revision, store_changed)
}
