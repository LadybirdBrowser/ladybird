/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The session history entries of LibWeb's C++ code, which the Navigation API reads and writes,
//! https://html.spec.whatwg.org/multipage/browsing-the-web.html#session-history-entry

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use liburl_rust::{RustUrl, Url};

use crate::dom::document::CppDocument;

unsafe extern "C" {
    fn web_html_session_history_entry_ref(entry: *mut c_void);
    fn web_html_session_history_entry_unref(entry: *mut c_void);
    fn web_html_session_history_entry_navigation_api_key(entry: *mut c_void) -> usize;
    fn web_html_session_history_entry_navigation_api_id(entry: *mut c_void) -> usize;
    fn web_html_session_history_entry_url(entry: *mut c_void) -> RustUrl;
    fn web_html_session_history_entry_navigation_api_state(entry: *mut c_void, data: *mut *const u8) -> usize;
    fn web_html_session_history_entry_set_navigation_api_state(entry: *mut c_void, data: ak::Span<'_, u8>);
    fn web_html_session_history_entry_classic_history_api_state(entry: *mut c_void, data: *mut *const u8) -> usize;
    fn web_html_session_history_entry_shares_directive_state_with(entry: *mut c_void, other: *mut c_void) -> bool;
    fn web_html_session_history_entry_fragment_directive(entry: *mut c_void, data: *mut *const u8) -> usize;
    fn web_html_session_history_entry_document_is(entry: *mut c_void, document: *mut c_void) -> bool;
    fn web_html_session_history_entry_request_referrer_policy_hides_url(entry: *mut c_void) -> bool;
    fn web_html_session_history_entry_origin_is_same_origin_with(entry: *mut c_void, document: *mut c_void) -> bool;
}

/// A reference to an HTML::SessionHistoryEntry, which C++ counts references to.
pub(crate) struct SessionHistoryEntry(NonNull<c_void>);

impl Clone for SessionHistoryEntry {
    fn clone(&self) -> Self {
        // SAFETY: This holds a reference, so the entry is live.
        unsafe { Self::from_raw(self.0.as_ptr()) }
    }
}

impl Drop for SessionHistoryEntry {
    fn drop(&mut self) {
        // SAFETY: This holds a reference, which it gives up.
        unsafe { web_html_session_history_entry_unref(self.0.as_ptr()) };
    }
}

impl PartialEq for SessionHistoryEntry {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl SessionHistoryEntry {
    /// A new reference to the entry.
    ///
    /// # Safety
    ///
    /// `entry` must be a live HTML::SessionHistoryEntry.
    pub(crate) unsafe fn from_raw(entry: *mut c_void) -> Self {
        let entry = NonNull::new(entry).expect("C++ passes a session history entry");
        // SAFETY: The caller passes a live entry.
        unsafe { web_html_session_history_entry_ref(entry.as_ptr()) };
        Self(entry)
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-navigation-api-key
    pub(crate) fn navigation_api_key(&self) -> Utf16String {
        // SAFETY: The entry is live, and lends its key, which this copies.
        unsafe { Utf16String::from_raw_borrowed(web_html_session_history_entry_navigation_api_key(self.as_ptr())) }
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-navigation-api-id
    pub(crate) fn navigation_api_id(&self) -> Utf16String {
        // SAFETY: The entry is live, and lends its ID, which this copies.
        unsafe { Utf16String::from_raw_borrowed(web_html_session_history_entry_navigation_api_id(self.as_ptr())) }
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-url
    pub(crate) fn url(&self) -> Url {
        // SAFETY: The entry is live, and lends its URL, which this copies.
        unsafe { web_html_session_history_entry_url(self.as_ptr()).to_url() }
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-navigation-api-state
    pub(crate) fn navigation_api_state(&self) -> Vec<u8> {
        let mut data = core::ptr::null();
        // SAFETY: The entry is live, and lends the bytes of its state, which this copies before anything can change
        //         them.
        unsafe {
            let size = web_html_session_history_entry_navigation_api_state(self.as_ptr(), &raw mut data);
            ak::slice_from_raw_parts(data, size).to_vec()
        }
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-classic-history-api-state
    /// `callback` must not change the state.
    pub(crate) fn with_classic_history_api_state<R>(&self, callback: impl FnOnce(&[u8]) -> R) -> R {
        let mut data = core::ptr::null();
        // SAFETY: The entry is live, and lends the bytes of its state, which the callback leaves as they are.
        let state = unsafe {
            let size = web_html_session_history_entry_classic_history_api_state(self.as_ptr(), &raw mut data);
            ak::slice_from_raw_parts(data, size)
        };
        callback(state)
    }

    /// https://wicg.github.io/scroll-to-text-fragment/#she-directive-state
    pub(crate) fn shares_directive_state_with(&self, other: &SessionHistoryEntry) -> bool {
        // SAFETY: The entries are live.
        unsafe { web_html_session_history_entry_shares_directive_state_with(self.as_ptr(), other.as_ptr()) }
    }

    /// The value of the entry's directive state, which is empty if it is null.
    /// https://wicg.github.io/scroll-to-text-fragment/#directive-state-value
    pub(crate) fn fragment_directive(&self) -> Vec<u8> {
        let mut data = core::ptr::null();
        // SAFETY: The entry is live, and lends the bytes of the value, which this copies before anything can change
        //         them.
        unsafe {
            let size = web_html_session_history_entry_fragment_directive(self.as_ptr(), &raw mut data);
            ak::slice_from_raw_parts(data, size).to_vec()
        }
    }

    pub(crate) fn set_navigation_api_state(&self, state: &[u8]) {
        // SAFETY: The entry is live, and the bytes are lent for the call.
        unsafe { web_html_session_history_entry_set_navigation_api_state(self.as_ptr(), ak::Span::new(state)) };
    }

    /// Whether the entry's document is the document.
    pub(crate) fn document_is(&self, document: &CppDocument) -> bool {
        // SAFETY: The entry and the Document are live.
        unsafe { web_html_session_history_entry_document_is(self.as_ptr(), document.as_ptr()) }
    }

    /// Whether the entry's document state's request referrer policy is "no-referrer" or "origin".
    pub(crate) fn request_referrer_policy_is_no_referrer_or_origin(&self) -> bool {
        // SAFETY: The entry is live.
        unsafe { web_html_session_history_entry_request_referrer_policy_hides_url(self.as_ptr()) }
    }

    /// Whether the entry's document state's origin is same origin with the document's origin.
    pub(crate) fn origin_is_same_origin_with(&self, document: &CppDocument) -> bool {
        // SAFETY: The entry and the Document are live.
        unsafe { web_html_session_history_entry_origin_is_same_origin_with(self.as_ptr(), document.as_ptr()) }
    }
}
