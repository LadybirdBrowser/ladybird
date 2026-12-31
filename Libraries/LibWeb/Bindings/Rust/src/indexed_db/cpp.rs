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

unsafe extern "C" {
    fn web_indexed_db_queue_a_database_task(cell: *mut c_void, steps: unsafe extern "C" fn(*mut c_void));
    fn web_indexed_db_current_event_loop() -> *mut c_void;
    fn web_indexed_db_responsible_document_is_fully_active(settings_object: *mut c_void) -> bool;
    fn web_indexed_db_enqueue_close_collected_connections();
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
