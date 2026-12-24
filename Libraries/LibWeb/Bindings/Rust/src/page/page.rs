/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use libjs_rust::api::Trace;

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::page::page_client::CppPageClient;

unsafe extern "C" {
    fn web_page_client(page: *mut c_void) -> *mut c_void;
    fn web_page_prepare_canvas_contexts_for_compositing(page: *mut c_void);
}

#[derive(Clone, Trace)]
pub(crate) struct CppPage(CppCell);

impl CppPage {
    pub(crate) fn from_lent(page: &LentCppCell<cpp_class::Page>) -> Self {
        Self(CppCell::from_lent(page))
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    pub(crate) fn client(&self) -> CppPageClient {
        // SAFETY: The page is live, and LibWeb returns its live client.
        unsafe { CppPageClient::from_raw(web_page_client(self.as_ptr())) }
    }

    pub(crate) fn prepare_canvas_contexts_for_compositing(&self) {
        // SAFETY: The page is live.
        unsafe { web_page_prepare_canvas_contexts_for_compositing(self.as_ptr()) };
    }
}
