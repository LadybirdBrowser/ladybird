/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Preloaded resources, https://html.spec.whatwg.org/multipage/links.html#map-of-preloaded-resources

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::Trace;

use crate::bindings::cpp_cell::CppCell;
use crate::dom::document::CppDocument;
use crate::fetch::infrastructure::fetch_controller::CppFetchController;
use crate::fetch::infrastructure::http::requests::{CppRequest, Destination};
use crate::fetch::infrastructure::http::responses::CppResponse;

unsafe extern "C" {
    fn web_html_preload_key_create(request: *mut c_void) -> *mut c_void;
    fn web_html_preload_key_free(key: *mut c_void);
    fn web_html_preload_entry_create(integrity_metadata: usize) -> *mut c_void;
    fn web_html_preload_entry_controller(entry: *mut c_void) -> *mut c_void;
    fn web_html_preload_entry_set_controller(entry: *mut c_void, controller: *mut c_void);
    fn web_html_preload_entry_has_response(entry: *mut c_void) -> bool;
    fn web_html_preload_entry_set_response(entry: *mut c_void, response: *mut c_void);
    fn web_html_preload_entry_has_on_response_available(entry: *mut c_void) -> bool;
    fn web_html_preload_entry_take_and_call_on_response_available(entry: *mut c_void, response: *mut c_void);
    fn web_html_preload_entry_cancelled(entry: *mut c_void) -> bool;
    fn web_html_preload_entry_cancel(entry: *mut c_void);
    fn web_html_preload_entry_set_is_speculative(entry: *mut c_void);
    fn web_html_has_preloaded_resource(document: *mut c_void, key: *mut c_void) -> bool;
    fn web_html_set_preloaded_resource(document: *mut c_void, key: *mut c_void, entry: *mut c_void);
}

/// https://html.spec.whatwg.org/multipage/links.html#preload-key
pub(crate) struct CppPreloadKey(NonNull<c_void>);

impl CppPreloadKey {
    /// https://html.spec.whatwg.org/multipage/links.html#create-a-preload-key
    pub(crate) fn create(request: &CppRequest) -> Self {
        // SAFETY: The request is live, and LibWeb hands over the key.
        let key = unsafe { web_html_preload_key_create(request.as_ptr()) };
        Self(NonNull::new(key).expect("LibWeb hands over a preload key"))
    }
}

impl Drop for CppPreloadKey {
    fn drop(&mut self) {
        // SAFETY: This owns the key.
        unsafe { web_html_preload_key_free(self.0.as_ptr()) };
    }
}

/// https://html.spec.whatwg.org/multipage/links.html#preload-entry
#[derive(Clone, Trace)]
pub(crate) struct CppPreloadEntry(CppCell);

impl CppPreloadEntry {
    /// A new preload entry whose integrity metadata is `integrity_metadata`.
    pub(crate) fn create(integrity_metadata: &Utf16String) -> Self {
        // SAFETY: The string is lent for the call, and LibWeb returns a new, live entry.
        Self(unsafe { CppCell::from_raw(web_html_preload_entry_create(integrity_metadata.raw_identity())) })
    }

    /// The controller of the fetch that loads this entry, once it is set.
    pub(crate) fn controller(&self) -> CppFetchController {
        // SAFETY: The entry is live, and so is its controller.
        unsafe { CppFetchController::from_raw(web_html_preload_entry_controller(self.0.as_ptr())) }
    }

    pub(crate) fn set_controller(&self, controller: &CppFetchController) {
        // SAFETY: The entry and the controller are live.
        unsafe { web_html_preload_entry_set_controller(self.0.as_ptr(), controller.as_ptr()) };
    }

    pub(crate) fn has_response(&self) -> bool {
        // SAFETY: The entry is live.
        unsafe { web_html_preload_entry_has_response(self.0.as_ptr()) }
    }

    pub(crate) fn set_response(&self, response: &CppResponse) {
        // SAFETY: The entry and the response are live.
        unsafe { web_html_preload_entry_set_response(self.0.as_ptr(), response.as_ptr()) };
    }

    pub(crate) fn has_on_response_available(&self) -> bool {
        // SAFETY: The entry is live.
        unsafe { web_html_preload_entry_has_on_response_available(self.0.as_ptr()) }
    }

    /// Sets the entry's on response available to null, and calls what it was with the response.
    pub(crate) fn take_and_call_on_response_available(&self, response: &CppResponse) {
        // SAFETY: The entry and the response are live.
        unsafe { web_html_preload_entry_take_and_call_on_response_available(self.0.as_ptr(), response.as_ptr()) };
    }

    pub(crate) fn cancelled(&self) -> bool {
        // SAFETY: The entry is live.
        unsafe { web_html_preload_entry_cancelled(self.0.as_ptr()) }
    }

    pub(crate) fn cancel(&self) {
        // SAFETY: The entry is live.
        unsafe { web_html_preload_entry_cancel(self.0.as_ptr()) };
    }

    /// Marks this entry as one that offers a speculative fetch's response to the normal parser's fetch.
    pub(crate) fn set_is_speculative(&self) {
        // SAFETY: The entry is live.
        unsafe { web_html_preload_entry_set_is_speculative(self.0.as_ptr()) };
    }
}

/// https://html.spec.whatwg.org/multipage/links.html#map-of-preloaded-resources
pub(crate) fn has_preloaded_resource(document: &CppDocument, key: &CppPreloadKey) -> bool {
    // SAFETY: The document is live, and the key is lent for the call.
    unsafe { web_html_has_preloaded_resource(document.as_ptr(), key.0.as_ptr()) }
}

/// https://html.spec.whatwg.org/multipage/links.html#map-of-preloaded-resources
pub(crate) fn set_preloaded_resource(document: &CppDocument, key: &CppPreloadKey, entry: &CppPreloadEntry) {
    // SAFETY: The document and the entry are live, and the key is lent for the call.
    unsafe { web_html_set_preloaded_resource(document.as_ptr(), key.0.as_ptr(), entry.0.as_ptr()) };
}

/// Null, or the translated destination, which is none for the empty string.
/// https://html.spec.whatwg.org/multipage/links.html#translate-a-preload-destination
pub(crate) fn translate_a_preload_destination(destination: &Utf16String) -> Option<Option<Destination>> {
    // 1. If destination is not a preload destination, then return null.
    // 2. Return the result of translating destination.
    // NB: Translating "fetch" gives the empty string.
    if *destination == "fetch" {
        return Some(None);
    }
    [
        ("font", Destination::Font),
        ("image", Destination::Image),
        ("script", Destination::Script),
        ("style", Destination::Style),
        ("track", Destination::Track),
    ]
    .into_iter()
    .find(|(keyword, _)| *destination == *keyword)
    .map(|(_, destination)| Some(destination))
}
