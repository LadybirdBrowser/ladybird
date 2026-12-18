/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What IndexedDB asks of LibWeb's C++ code, defined in Libraries/LibWeb/IndexedDB/RustIntegration.cpp.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{EmbedderCell, Gc, Realm, Vm};

use crate::bindings::cpp_cell::CppCell;
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::indexed_db::internal::function::{Function, FunctionCell, call_function};
use crate::indexed_db::internal::key::{Key, KeyValue};
use crate::indexed_db::internal::mutation_log::{TransactionChange, TransactionChanges};

unsafe extern "C" {
    fn web_indexed_db_queue_a_database_task(cell: *mut c_void, steps: unsafe extern "C" fn(*mut c_void));
    fn web_indexed_db_current_event_loop() -> *mut c_void;
    fn web_indexed_db_devtools_client_is_active(settings_object: *mut c_void) -> bool;
    fn web_indexed_db_responsible_document_is_fully_active(settings_object: *mut c_void) -> bool;
    fn web_indexed_db_enqueue_close_collected_connections();
    fn web_indexed_db_create_transaction_changes() -> *mut c_void;
    fn web_indexed_db_append_transaction_change(
        changes: *mut c_void,
        kind: u8,
        database_name: usize,
        object_store_name: usize,
        key: *mut c_void,
    );
    fn web_indexed_db_notify_devtools(settings_object: *mut c_void, changes: *mut c_void);
    fn web_indexed_db_json_number(value: f64) -> *mut c_void;
    fn web_indexed_db_json_string(value: usize) -> *mut c_void;
    fn web_indexed_db_json_binary(bytes: ak::Span<'_, u8>) -> *mut c_void;
    fn web_indexed_db_json_null() -> *mut c_void;
    fn web_indexed_db_json_array() -> *mut c_void;
    fn web_indexed_db_json_array_append(array: *mut c_void, value: *mut c_void);
}

unsafe extern "C" fn run_function(cell: *mut c_void) {
    // SAFETY: LibWeb passes the cell of the function, which it kept alive.
    let (vm, function) = unsafe {
        (
            crate::bindings::cpp_cell::vm_of_cell(cell),
            Function::from_cell(Gc::from_non_null(NonNull::new_unchecked(
                cell.cast::<EmbedderCell<FunctionCell>>(),
            ))),
        )
    };
    call_function(vm, function);
}

/// Queues the task with no document and no event loop, as the C++ did.
pub(crate) fn queue_a_task_on_the_database_access_task_source(_: &Vm, steps: Function) {
    // SAFETY: The function is live, and the task keeps it alive until it runs.
    unsafe { web_indexed_db_queue_a_database_task(steps.cell_as_ptr(), run_function) };
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#main-thread-event-loop
pub(crate) fn current_event_loop() -> CppCell {
    // SAFETY: LibWeb returns the live event loop.
    unsafe { CppCell::from_raw(web_indexed_db_current_event_loop()) }
}

/// Closes the connections that the garbage collector finalized once the collection is over. Must not allocate a cell.
pub(crate) fn enqueue_close_collected_connections() {
    // SAFETY: LibWeb only enqueues a task.
    unsafe { web_indexed_db_enqueue_close_collected_connections() };
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_indexed_db_close_collected_connections() {
    crate::indexed_db::remote::close_collected_connections();
}

/// A worker has no responsible document, and counts as fully active.
pub(crate) fn responsible_document_is_fully_active(realm: Gc<Realm>) -> bool {
    let settings_object = settings_object_of_realm(Vm::of_this_thread(), realm);
    // SAFETY: The settings object is live.
    unsafe { web_indexed_db_responsible_document_is_fully_active(settings_object.as_ptr()) }
}

pub(crate) fn devtools_client_is_active(realm: Gc<Realm>) -> bool {
    let settings_object = settings_object_of_realm(Vm::of_this_thread(), realm);
    // SAFETY: The settings object is live.
    unsafe { web_indexed_db_devtools_client_is_active(settings_object.as_ptr()) }
}

/// A JsonValue of the key, which the caller takes over.
pub(crate) fn json_value_of_key(key: &Key) -> *mut c_void {
    // SAFETY: Each call hands over a new JsonValue, which the array takes over when it is appended.
    unsafe {
        match key.value() {
            _ if key.is_invalid() => web_indexed_db_json_null(),
            KeyValue::Double(value) => web_indexed_db_json_number(*value),
            KeyValue::String(value) => web_indexed_db_json_string(value.raw_identity()),
            KeyValue::Bytes(value) => web_indexed_db_json_binary(ak::Span::new(value)),
            KeyValue::Keys(subkeys) => {
                let array = web_indexed_db_json_array();
                for subkey in subkeys {
                    web_indexed_db_json_array_append(array, json_value_of_key(subkey));
                }
                array
            }
        }
    }
}

pub(crate) fn notify_devtools_of_committed_changes(realm: Gc<Realm>, changes: &TransactionChanges) {
    // SAFETY: LibWeb returns new changes, which the notification takes over.
    let cpp_changes = unsafe { web_indexed_db_create_transaction_changes() };
    let append = |kind: u8, change: &TransactionChange| {
        let key = change
            .key
            .as_ref()
            .map_or(core::ptr::null_mut(), |key| json_value_of_key(key));
        // SAFETY: The changes are live, the names are lent for the call, and the call takes over the key.
        unsafe {
            web_indexed_db_append_transaction_change(
                cpp_changes,
                kind,
                change.database_name.raw_identity(),
                change.object_store_name.raw_identity(),
                key,
            );
        }
    };
    for change in &changes.added {
        append(0, change);
    }
    for change in &changes.changed {
        append(1, change);
    }
    for change in &changes.deleted {
        append(2, change);
    }
    let settings_object = settings_object_of_realm(Vm::of_this_thread(), realm);
    // SAFETY: The settings object is live, and the call takes over the changes.
    unsafe { web_indexed_db_notify_devtools(settings_object.as_ptr(), cpp_changes) };
}
