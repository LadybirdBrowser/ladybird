/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;
use std::rc::Rc;

use ak::Utf16String;
use liburl_rust::{RustUrl, Url};
use libwebcommon_rust::html::serialization_records::{
    storage_serialization_record_for_null, storage_serialization_record_for_undefined,
};

use super::directive_state::{DirectiveState, DirectiveStateField};
use super::document_state::{DocumentState, DocumentStateField};
use crate::crypto::crypto::generate_random_uuid;
use crate::css::css_pixels::FfiCssPixelPoint;
use crate::dom::node_core::{BytesField, OptionalField, RefPtrField, UrlField, lend_until_set};
use crate::dom::strings::StringField;

pub type SessionHistoryEntryField = RefPtrField<SessionHistoryEntry>;
pub type OptionalStepField = OptionalField<i32>;
pub type OptionalCssPixelPointField = OptionalField<FfiCssPixelPoint>;

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#scroll-restoration-mode
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollRestorationMode {
    Auto = 0,
    Manual = 1,
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#session-history-entry
#[repr(C)]
pub struct SessionHistoryEntry {
    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-step
    // step, a non-negative integer or "pending", initially "pending".
    // NB: None is "pending".
    step: OptionalStepField,

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-url
    // URL, a URL
    url: UrlField,

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-document-state
    document_state: DocumentStateField,

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-classic-history-api-state
    // classic history API state, which is serialized state, initially StructuredSerializeForStorage(null).
    classic_history_api_state: BytesField,

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-navigation-api-state
    // navigation API state, which is a serialized state, initially StructuredSerializeForStorage(undefined).
    navigation_api_state: BytesField,

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-navigation-api-key
    // navigation API key, which is a string, initially set to the result of generating a random UUID.
    navigation_api_key: StringField,

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-navigation-api-id
    // navigation API ID, which is a string, initially set to the result of generating a random UUID.
    navigation_api_id: StringField,

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-scroll-restoration-mode
    // scroll restoration mode, a scroll restoration mode, initially "auto"
    scroll_restoration_mode: Cell<ScrollRestorationMode>,

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-scroll-position
    // scroll position data, which is scroll position data for the document's restorable scrollable regions
    // FIXME: Track all restorable scrollable regions. Currently only the viewport is persisted.
    viewport_scroll_position: OptionalCssPixelPointField,

    /// https://wicg.github.io/scroll-to-text-fragment/#she-directive-state
    directive_state: DirectiveStateField,
    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-other
    // FIXME: persisted user state, which is implementation-defined, initially null
    // NOTE: This is where we could remember the state of form controls, for example.
}

const _: () = assert!(size_of::<SessionHistoryEntry>() == 80);

impl Drop for SessionHistoryEntry {
    fn drop(&mut self) {
        // SAFETY: Nothing reads the strings of an entry that is being destroyed.
        unsafe {
            drop(self.navigation_api_key.take());
            drop(self.navigation_api_id.take());
        }
    }
}

impl SessionHistoryEntry {
    pub fn create(directive_state: Rc<DirectiveState>) -> Rc<Self> {
        Rc::new(Self {
            step: OptionalStepField::none(),
            url: UrlField::new(Url::default()),
            document_state: DocumentStateField::null(),
            classic_history_api_state: BytesField::new(storage_serialization_record_for_null()),
            navigation_api_state: BytesField::new(storage_serialization_record_for_undefined()),
            navigation_api_key: StringField::from_owned(generate_random_uuid()),
            navigation_api_id: StringField::from_owned(generate_random_uuid()),
            scroll_restoration_mode: Cell::new(ScrollRestorationMode::Auto),
            viewport_scroll_position: OptionalCssPixelPointField::none(),
            directive_state: DirectiveStateField::new(directive_state),
        })
    }

    /// A new reference to the entry.
    ///
    /// # Safety
    ///
    /// `entry` must be a live HTML::SessionHistoryEntry, and the call must be made on the main thread.
    pub unsafe fn from_raw(entry: *const Self) -> Rc<Self> {
        // SAFETY: Guaranteed by the caller.
        unsafe {
            Rc::increment_strong_count(entry);
            Rc::from_raw(entry)
        }
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-url
    pub fn url(&self) -> Rc<Url> {
        self.url.get()
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-url
    pub fn set_url(&self, url: Url) {
        self.url.set(url);
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-document-state
    pub fn document_state(&self) -> Option<Rc<DocumentState>> {
        self.document_state.get()
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-document-state
    pub fn set_document_state(&self, document_state: Option<Rc<DocumentState>>) {
        self.document_state.set(document_state);
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-document
    pub fn document_id(&self) -> Option<i64> {
        // To get the document of entry (a session history entry), return entry's document state's document.
        self.document_state()
            .expect("the entry has a document state")
            .document_id()
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-classic-history-api-state
    pub fn classic_history_api_state(&self) -> Rc<Vec<u8>> {
        self.classic_history_api_state.get()
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-classic-history-api-state
    pub fn set_classic_history_api_state(&self, classic_history_api_state: Vec<u8>) {
        self.classic_history_api_state.set(classic_history_api_state);
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-navigation-api-state
    pub fn navigation_api_state(&self) -> Rc<Vec<u8>> {
        self.navigation_api_state.get()
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-navigation-api-state
    pub fn set_navigation_api_state(&self, navigation_api_state: Vec<u8>) {
        self.navigation_api_state.set(navigation_api_state);
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-navigation-api-key
    pub fn navigation_api_key(&self) -> Utf16String {
        self.navigation_api_key.to_utf16_string()
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-navigation-api-key
    pub fn set_navigation_api_key(&self, navigation_api_key: Utf16String) {
        // SAFETY: The field holds a string, whose code units nothing borrows.
        drop(unsafe { self.navigation_api_key.replace(navigation_api_key) });
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-navigation-api-id
    pub fn navigation_api_id(&self) -> Utf16String {
        self.navigation_api_id.to_utf16_string()
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-scroll-restoration-mode
    pub fn scroll_restoration_mode(&self) -> ScrollRestorationMode {
        self.scroll_restoration_mode.get()
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-scroll-restoration-mode
    pub fn set_scroll_restoration_mode(&self, scroll_restoration_mode: ScrollRestorationMode) {
        self.scroll_restoration_mode.set(scroll_restoration_mode);
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-scroll-position
    pub fn viewport_scroll_position(&self) -> Option<FfiCssPixelPoint> {
        self.viewport_scroll_position.get()
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#she-scroll-position
    pub fn set_viewport_scroll_position(&self, viewport_scroll_position: Option<FfiCssPixelPoint>) {
        self.viewport_scroll_position.set(viewport_scroll_position);
    }

    /// https://wicg.github.io/scroll-to-text-fragment/#she-directive-state
    pub fn directive_state(&self) -> Rc<DirectiveState> {
        self.directive_state.get().expect("the entry has a directive state")
    }
}

/// The caller takes the reference.
///
/// # Safety
///
/// `directive_state` must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_session_history_entry_create(
    directive_state: *const DirectiveState,
) -> *const SessionHistoryEntry {
    // SAFETY: Guaranteed by the caller.
    let directive_state = unsafe {
        Rc::increment_strong_count(directive_state);
        Rc::from_raw(directive_state)
    };
    Rc::into_raw(SessionHistoryEntry::create(directive_state))
}

/// # Safety
///
/// `entry` must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_session_history_entry_ref(entry: *const SessionHistoryEntry) {
    // SAFETY: Guaranteed by the caller.
    unsafe { Rc::increment_strong_count(entry) };
}

/// # Safety
///
/// As for [`rust_html_session_history_entry_ref`], and the caller gives up a reference.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_session_history_entry_unref(entry: *const SessionHistoryEntry) {
    // SAFETY: Guaranteed by the caller.
    unsafe { Rc::decrement_strong_count(entry) };
}

/// Lends the URL until it is set.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_session_history_entry_url(entry: &SessionHistoryEntry) -> RustUrl {
    RustUrl::from_url(&entry.url.get())
}

/// # Safety
///
/// `url` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_session_history_entry_set_url(entry: &SessionHistoryEntry, url: &RustUrl) {
    // SAFETY: Guaranteed by the caller.
    entry.url.set(unsafe { url.to_url() });
}

/// Lends the state until it is set.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_session_history_entry_classic_history_api_state(
    entry: &SessionHistoryEntry,
    out_state: &mut ak::Span<'static, u8>,
) {
    // SAFETY: The entry holds the state until it is set.
    *out_state = unsafe { lend_until_set(&entry.classic_history_api_state.get()) };
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_session_history_entry_set_classic_history_api_state(
    entry: &SessionHistoryEntry,
    state: ak::Span<'_, u8>,
) {
    entry.classic_history_api_state.set(state.as_slice().to_vec());
}

/// Lends the state until it is set.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_session_history_entry_navigation_api_state(
    entry: &SessionHistoryEntry,
    out_state: &mut ak::Span<'static, u8>,
) {
    // SAFETY: The entry holds the state until it is set.
    *out_state = unsafe { lend_until_set(&entry.navigation_api_state.get()) };
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_session_history_entry_set_navigation_api_state(
    entry: &SessionHistoryEntry,
    state: ak::Span<'_, u8>,
) {
    entry.navigation_api_state.set(state.as_slice().to_vec());
}
