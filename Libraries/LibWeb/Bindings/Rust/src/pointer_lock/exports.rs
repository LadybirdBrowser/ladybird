/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry points through which LibWeb's C++ code tells the pointer lock of the chrome's answers, and of the input and
//! tree changes it follows, declared in Libraries/LibWeb/PointerLock/PointerLock.cpp.

use core::ffi::c_void;

use libjs_rust::api::Vm;

use super::{
    handle_lock_request_response, lose_pointer_lock, pointer_lock_state, pointer_lock_target, release_pointer_lock,
    removing_steps, unloading_cleanup_steps,
};
use crate::bindings::dom_node::DomNode;

/// https://w3c.github.io/pointerlock/#dfn-pointer-lock-target
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_pointer_lock_target(page_id: u64) -> *mut c_void {
    pointer_lock_target(page_id).map_or(core::ptr::null_mut(), |target| target.as_ptr())
}

/// The page ends its pointer lock, or its pending lock request, as it closes.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_pointer_lock_release(page_id: u64) {
    release_pointer_lock(Vm::of_this_thread(), page_id);
}

/// The chrome granted or denied the page's lock request.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_pointer_lock_handle_response(page_id: u64, response: u8) {
    handle_lock_request_response(Vm::of_this_thread(), page_id, response);
}

/// The chrome took the page's pointer lock away.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_pointer_lock_lost(page_id: u64) {
    lose_pointer_lock(Vm::of_this_thread(), page_id);
}

/// Exits pointer lock if the element left with the pointer-lock target.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_pointer_lock_removing_steps(page_id: u64) {
    removing_steps(Vm::of_this_thread(), page_id);
}

/// Exits pointer lock if the pointer-lock target is in the document.
///
/// # Safety
///
/// The pointer must be a live Document.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_pointer_lock_unloading_cleanup_steps(page_id: u64, document: *mut c_void) {
    // SAFETY: The caller passes a live Document.
    let document = unsafe { DomNode::from_ptr(document) }.expect("a document is passed");
    unloading_cleanup_steps(Vm::of_this_thread(), page_id, document);
}

/// The pointer-lock target of the page, with the position of its locked pointer, or null if the pointer is not locked.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_pointer_lock_locked_pointer(
    page_id: u64,
    screen_x: &mut f64,
    screen_y: &mut f64,
    visual_viewport_x: &mut f64,
    visual_viewport_y: &mut f64,
) -> *mut c_void {
    let Some(state) = pointer_lock_state(page_id) else {
        return core::ptr::null_mut();
    };
    (*screen_x, *screen_y) = state.cursor_position;
    (*visual_viewport_x, *visual_viewport_y) = state.cursor_visual_viewport_position;
    state.target.as_ptr()
}
