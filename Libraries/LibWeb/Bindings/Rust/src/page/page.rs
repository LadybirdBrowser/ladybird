/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use libgfx_rust::{IntPoint, IntSize};
use libjs_rust::api::{MarkedVec, Trace, Vm};
use liburl_rust::origin::Origin;
use liburl_rust::{FfiOrigin, RustUrl, Url};

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::on_origin;
use crate::html::navigable::{CppNavigable, append_navigable};
use crate::page::page_client::CppPageClient;

unsafe extern "C" {
    fn web_page_client(page: *mut c_void) -> *mut c_void;
    fn web_page_blob_url_entry_origin(
        page: *mut c_void,
        url: *const RustUrl,
        origin: *mut c_void,
        on_origin: unsafe extern "C" fn(*mut c_void, *const FfiOrigin),
    );
    fn web_page_pdf_viewer_supported(page: *mut c_void) -> bool;
    fn web_page_is_webdriver_active(page: *mut c_void) -> bool;
    fn web_page_is_background_page_of_extension(page: *mut c_void) -> bool;
    fn web_page_is_frozen(page: *mut c_void) -> bool;
    fn web_page_holds_microtasks(page: *mut c_void) -> bool;
    fn web_page_preferred_color_scheme(page: *mut c_void) -> u8;
    fn web_page_window_position(page: *mut c_void, position: &mut IntPoint);
    fn web_page_window_size(page: *mut c_void, size: &mut IntSize);
    fn web_page_prepare_canvas_contexts_for_compositing(page: *mut c_void);
    fn web_page_hosted_navigables(
        page: *mut c_void,
        navigables: *mut c_void,
        on_navigable: unsafe extern "C" fn(*mut c_void, *mut c_void),
    );
}

#[derive(Clone, Trace)]
pub(crate) struct CppPage(CppCell);

impl CppPage {
    pub(crate) fn from_lent(page: &LentCppCell<cpp_class::Page>) -> Self {
        Self(CppCell::from_lent(page))
    }

    /// # Safety
    ///
    /// `page` must be a live Page.
    pub(crate) unsafe fn from_raw(page: *mut c_void) -> Self {
        // SAFETY: Guaranteed by the caller.
        Self(unsafe { CppCell::from_raw(page) })
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    pub(crate) fn client(&self) -> CppPageClient {
        // SAFETY: The page is live, and LibWeb returns its live client.
        unsafe { CppPageClient::from_raw(web_page_client(self.as_ptr())) }
    }

    /// The origin of the environment of the blob URL entry of the URL.
    pub(crate) fn blob_url_entry_origin(&self, url: &Url) -> Option<Origin> {
        let url = RustUrl::from_url(url);
        let mut origin: Option<Origin> = None;
        // SAFETY: The page is live, the URL is lent for the call, and the origin outlives it.
        unsafe { web_page_blob_url_entry_origin(self.as_ptr(), &raw const url, (&raw mut origin).cast(), on_origin) };
        origin
    }

    /// https://html.spec.whatwg.org/multipage/system-state.html#pdf-viewer-supported
    pub(crate) fn pdf_viewer_supported(&self) -> bool {
        // SAFETY: The page is live.
        unsafe { web_page_pdf_viewer_supported(self.as_ptr()) }
    }

    /// https://w3c.github.io/webdriver/#dfn-webdriver-active-flag
    pub(crate) fn is_webdriver_active(&self) -> bool {
        // SAFETY: The page is live.
        unsafe { web_page_is_webdriver_active(self.as_ptr()) }
    }

    pub(crate) fn is_background_page_of_extension(&self) -> bool {
        // SAFETY: The page is live.
        unsafe { web_page_is_background_page_of_extension(self.as_ptr()) }
    }

    /// Whether the page is frozen, see Page::freeze().
    pub(crate) fn is_frozen(&self) -> bool {
        // SAFETY: The page is live.
        unsafe { web_page_is_frozen(self.as_ptr()) }
    }

    /// Whether the microtasks of the page wait, as they do from after the page heard that it is frozen until it goes on.
    pub(crate) fn holds_microtasks(&self) -> bool {
        // SAFETY: The page is live.
        unsafe { web_page_holds_microtasks(self.as_ptr()) }
    }

    /// CSS::PreferredColorScheme.
    pub(crate) fn preferred_color_scheme(&self) -> u8 {
        // SAFETY: The page is live.
        unsafe { web_page_preferred_color_scheme(self.as_ptr()) }
    }

    /// The position of the client window, in device pixels.
    pub(crate) fn window_position(&self) -> IntPoint {
        let mut position = IntPoint::default();
        // SAFETY: The page is live.
        unsafe { web_page_window_position(self.as_ptr(), &mut position) };
        position
    }

    /// The size of the client window, in device pixels.
    pub(crate) fn window_size(&self) -> IntSize {
        let mut size = IntSize::default();
        // SAFETY: The page is live.
        unsafe { web_page_window_size(self.as_ptr(), &mut size) };
        size
    }

    pub(crate) fn prepare_canvas_contexts_for_compositing(&self) {
        // SAFETY: The page is live.
        unsafe { web_page_prepare_canvas_contexts_for_compositing(self.as_ptr()) };
    }

    /// The navigables whose documents the page hosts.
    pub(crate) fn hosted_navigables<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, CppNavigable> {
        let navigables = MarkedVec::new(vm);
        // SAFETY: The page is live, and the list outlives the call.
        unsafe {
            web_page_hosted_navigables(
                self.as_ptr(),
                (&raw const navigables).cast_mut().cast(),
                append_navigable,
            );
        }
        navigables
    }
}
