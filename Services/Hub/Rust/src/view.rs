/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::ffi::c_void;
use std::ptr::NonNull;

unsafe extern "C" {
    pub fn hub_find_view(id: u64) -> *mut c_void;
    pub fn hub_view_accepts_input(view: *const c_void) -> bool;
    pub fn hub_view_has_traversable(view: *const c_void) -> bool;
    pub fn hub_push_view_state(view: *mut c_void);
}

// A view found on the main thread for one operation. Resolve its ID again after any call into LibWebView
// that may have closed it, including before sending its new state.
pub(crate) struct View(NonNull<c_void>);

impl View {
    pub(crate) fn find(id: u64) -> Option<Self> {
        // SAFETY: All view operations run on the application thread.
        NonNull::new(unsafe { hub_find_view(id) }).map(Self)
    }

    // An extension popup being prepared must not receive input meant for what is still on the screen. A reply
    // to a dialog or picker opened by the page itself must still reach it.
    pub(crate) fn accepting_input(id: u64) -> Option<Self> {
        // SAFETY: The view was just looked up and this only reads its input flag.
        Self::find(id).filter(|view| unsafe { hub_view_accepts_input(view.0.as_ptr()) })
    }

    pub(crate) fn with_traversable(id: u64) -> Option<Self> {
        // SAFETY: The view was just looked up and this only checks for a traversable.
        Self::find(id).filter(|view| unsafe { hub_view_has_traversable(view.0.as_ptr()) })
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    pub(crate) fn push_state(id: u64) {
        if let Some(view) = Self::find(id) {
            // SAFETY: This view still exists after the operation.
            unsafe { hub_push_view_state(view.as_ptr()) };
        }
    }
}
