/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use libjs_rust::api::{MarkedVec, Trace};
use libweb_rust::html::navigable::NavigableRef;

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::global_object::CppWindow;
use crate::dom::document::CppDocument;
use crate::page::fullscreen::CrossProcessId;

unsafe extern "C" {
    fn web_html_navigable_container_document(navigable: *mut c_void) -> *mut c_void;
    fn web_html_navigable_is_top_level_traversable(navigable: *mut c_void) -> bool;
    fn web_html_navigable_reload(navigable: *mut c_void);
    fn web_html_navigable_id(navigable: *mut c_void, id: &mut CrossProcessId);
    /// The active browsing context of the navigable, or null if the navigable has been destroyed.
    fn web_html_navigable_active_browsing_context(navigable: *mut c_void) -> *mut c_void;
    fn web_html_navigable_is_local(navigable: *mut c_void) -> bool;
    fn web_html_navigable_active_window(navigable: *mut c_void) -> *mut c_void;
    /// The active document of the browsing context, or null if it has none.
    fn web_html_browsing_context_active_document(browsing_context: *mut c_void) -> *mut c_void;
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#navigable
#[derive(Clone, Trace)]
pub(crate) struct CppNavigable(CppCell);

/// Appends the navigable to `navigables`.
///
/// # Safety
///
/// `navigables` must be a `MarkedVec<CppNavigable>`, and `navigable` a live Navigable.
pub(crate) unsafe extern "C" fn append_navigable(navigables: *mut c_void, navigable: *mut c_void) {
    // SAFETY: Guaranteed by the caller.
    unsafe { (*navigables.cast::<MarkedVec<'_, CppNavigable>>()).push(CppNavigable::from_raw(navigable)) };
}

impl CppNavigable {
    /// # Safety
    ///
    /// `navigable` must be a live Navigable.
    pub(crate) unsafe fn from_raw(navigable: *mut c_void) -> Self {
        // SAFETY: The caller passes a live Navigable.
        Self(unsafe { CppCell::from_raw(navigable) })
    }

    pub(crate) fn from_lent(navigable: &LentCppCell<cpp_class::LocalNavigable>) -> Self {
        Self(CppCell::from_lent(navigable))
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    pub(crate) fn as_cell(&self) -> &CppCell {
        &self.0
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-id
    pub(crate) fn id(&self) -> CrossProcessId {
        let mut id = CrossProcessId::default();
        // SAFETY: The navigable is live.
        unsafe { web_html_navigable_id(self.0.as_ptr(), &mut id) };
        id
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-bc, unless the navigable has been destroyed.
    pub(crate) fn active_browsing_context(&self) -> Option<CppBrowsingContext> {
        // SAFETY: The navigable is live, and LibWeb returns null or a live browsing context.
        let browsing_context = unsafe { web_html_navigable_active_browsing_context(self.0.as_ptr()) };
        // SAFETY: The browsing context is live.
        (!browsing_context.is_null()).then(|| unsafe { CppBrowsingContext::from_raw(browsing_context) })
    }

    /// Whether this process hosts the active document of the navigable.
    pub(crate) fn is_local(&self) -> bool {
        // SAFETY: The navigable is live.
        unsafe { web_html_navigable_is_local(self.0.as_ptr()) }
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-window
    // NB: The navigable must be local.
    pub(crate) fn active_window(&self) -> Option<CppWindow> {
        // SAFETY: The navigable is live, and LibWeb returns null or a live Window.
        unsafe {
            let window = web_html_navigable_active_window(self.0.as_ptr());
            (!window.is_null()).then(|| CppWindow::from_raw(window))
        }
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
        // SAFETY: The cell keeps the navigable alive.
        unsafe { NavigableRef::from_cell(self.0.non_null()) }.is_in_a_destroyed_subtree()
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#reload
    pub(crate) fn reload(&self) {
        // SAFETY: The navigable is live.
        unsafe { web_html_navigable_reload(self.0.as_ptr()) };
    }
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#browsing-context
#[derive(Clone, Trace)]
pub(crate) struct CppBrowsingContext(CppCell);

impl CppBrowsingContext {
    pub(crate) fn from_lent(browsing_context: &LentCppCell<cpp_class::BrowsingContext>) -> Self {
        Self(CppCell::from_lent(browsing_context))
    }

    /// # Safety
    ///
    /// `browsing_context` must be a live BrowsingContext.
    pub(crate) unsafe fn from_raw(browsing_context: *mut c_void) -> Self {
        // SAFETY: The caller passes a live BrowsingContext.
        Self(unsafe { CppCell::from_raw(browsing_context) })
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// The active document, which stays that of the browsing context once its navigable has been destroyed.
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#active-document
    pub(crate) fn active_document(&self) -> Option<CppDocument> {
        // SAFETY: The browsing context is live, and LibWeb returns null or a live document.
        let document = unsafe { web_html_browsing_context_active_document(self.0.as_ptr()) };
        // SAFETY: The document is live.
        (!document.is_null()).then(|| unsafe { CppDocument::from_raw(document) })
    }

    /// https://w3c.github.io/webdriver/#dfn-no-longer-open
    pub(crate) fn is_no_longer_open(&self) -> bool {
        // A browsing context is said to be no longer open if its navigable has been destroyed.
        // NB: A navigable that has not been destroyed has an active browsing context.
        let navigable = self.active_document().and_then(|document| document.navigable());
        navigable.is_none_or(|navigable| navigable.active_browsing_context().is_none())
    }
}
