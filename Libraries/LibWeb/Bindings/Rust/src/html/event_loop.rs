/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Handles to the C++ event loops, https://html.spec.whatwg.org/multipage/webappapis.html#event-loop

use core::ffi::c_void;

use libjs_rust::api::Trace;

use crate::bindings::cpp_cell::CppCell;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;

unsafe extern "C" {
    fn web_html_responsible_event_loop(settings_object: *mut c_void) -> *mut c_void;
    fn web_html_event_loop_execution_paused(event_loop: *mut c_void) -> bool;
    fn web_html_event_loop_remove_all_tasks(event_loop: *mut c_void);
    fn web_html_event_loop_discard_further_tasks(event_loop: *mut c_void);
    fn web_html_event_loop_destroy_once_script_has_finished(event_loop: *mut c_void);
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#event-loop
#[derive(Clone, Trace)]
pub(crate) struct CppEventLoop(CppCell);

/// https://html.spec.whatwg.org/multipage/webappapis.html#responsible-event-loop
pub(crate) fn responsible_event_loop(settings_object: &CppEnvironmentSettingsObject) -> CppEventLoop {
    // SAFETY: The settings object is live, and LibWeb returns its live event loop.
    CppEventLoop(unsafe { CppCell::from_raw(web_html_responsible_event_loop(settings_object.as_ptr())) })
}

impl CppEventLoop {
    pub(crate) fn execution_paused(&self) -> bool {
        // SAFETY: The event loop is live.
        unsafe { web_html_event_loop_execution_paused(self.0.as_ptr()) }
    }

    pub(crate) fn remove_all_tasks(&self) {
        // SAFETY: The event loop is live.
        unsafe { web_html_event_loop_remove_all_tasks(self.0.as_ptr()) };
    }

    pub(crate) fn discard_further_tasks(&self) {
        // SAFETY: The event loop is live.
        unsafe { web_html_event_loop_discard_further_tasks(self.0.as_ptr()) };
    }

    pub(crate) fn destroy_once_script_has_finished(&self) {
        // SAFETY: The event loop is live.
        unsafe { web_html_event_loop_destroy_once_script_has_finished(self.0.as_ptr()) };
    }
}
