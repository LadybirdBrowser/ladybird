/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use libjs_rust::api::Trace;

use crate::bindings::cpp_cell::CppCell;
use crate::dom::document::CppDocument;

unsafe extern "C" {
    fn web_html_navigable_container_document(navigable: *mut c_void) -> *mut c_void;
    fn web_html_navigable_is_top_level_traversable(navigable: *mut c_void) -> bool;
    fn web_html_navigable_is_in_a_destroyed_subtree(navigable: *mut c_void) -> bool;
    fn web_html_navigable_reload(navigable: *mut c_void);
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#navigable
#[derive(Clone, Trace)]
pub(crate) struct CppNavigable(CppCell);

impl CppNavigable {
    /// # Safety
    ///
    /// `navigable` must be a live Navigable.
    pub(crate) unsafe fn from_raw(navigable: *mut c_void) -> Self {
        // SAFETY: The caller passes a live Navigable.
        Self(unsafe { CppCell::from_raw(navigable) })
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    pub(crate) fn as_cell(&self) -> &CppCell {
        &self.0
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-container-document
    pub(crate) fn container_document(&self) -> Option<CppDocument> {
        // SAFETY: The navigable is live, and LibWeb returns null or a live document.
        let document = unsafe { web_html_navigable_container_document(self.0.as_ptr()) };
        // SAFETY: The document is live.
        (!document.is_null()).then(|| unsafe { CppDocument::from_raw(document) })
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#top-level-traversable
    pub(crate) fn is_top_level_traversable(&self) -> bool {
        // SAFETY: The navigable is live.
        unsafe { web_html_navigable_is_top_level_traversable(self.0.as_ptr()) }
    }

    pub(crate) fn is_in_a_destroyed_subtree(&self) -> bool {
        // SAFETY: The navigable is live.
        unsafe { web_html_navigable_is_in_a_destroyed_subtree(self.0.as_ptr()) }
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#reload
    pub(crate) fn reload(&self) {
        // SAFETY: The navigable is live.
        unsafe { web_html_navigable_reload(self.0.as_ptr()) };
    }
}
