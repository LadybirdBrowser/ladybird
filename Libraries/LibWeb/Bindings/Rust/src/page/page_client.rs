/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use libjs_rust::api::Trace;

use crate::bindings::cpp_cell::CppCell;

unsafe extern "C" {
    fn web_page_client_id(page_client: *mut c_void) -> u64;
}

#[derive(Clone, Trace)]
pub(crate) struct CppPageClient(CppCell);

impl CppPageClient {
    /// # Safety
    ///
    /// `page_client` must be a live PageClient.
    pub(crate) unsafe fn from_raw(page_client: *mut c_void) -> Self {
        // SAFETY: The caller passes a live PageClient.
        Self(unsafe { CppCell::from_raw(page_client) })
    }

    pub(crate) fn id(&self) -> u64 {
        // SAFETY: The page client is live.
        unsafe { web_page_client_id(self.0.as_ptr()) }
    }
}
