/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use liburl_rust::{RustUrl, Url};

use crate::dom::document::CppDocument;

unsafe extern "C" {
    fn web_loader_may_make_speculative_request() -> bool;

    fn web_loader_prefetch_dns(document: *mut c_void, url: *const RustUrl, source_url: *const RustUrl);

    /// The document can be null.
    fn web_loader_preconnect(
        document: *mut c_void,
        url: *const RustUrl,
        source_url: *const RustUrl,
        use_credentials: bool,
    );
}

/// Whether to make a request that nothing needs yet, which this counts for tests.
pub(crate) fn may_make_speculative_request() -> bool {
    // SAFETY: This is called on the main thread.
    unsafe { web_loader_may_make_speculative_request() }
}

/// Resolves the host of the URL, if there is a ResourceLoader.
pub(crate) fn prefetch_dns(document: &CppDocument, url: &Url, source_url: &Url) {
    // SAFETY: The document is live, and the URLs are lent for the call.
    unsafe {
        web_loader_prefetch_dns(
            document.as_ptr(),
            &RustUrl::from_url(url),
            &RustUrl::from_url(source_url),
        );
    }
}

/// Connects to the host of the URL, for requests that include credentials or for those that do not, if there is a
/// ResourceLoader.
pub(crate) fn preconnect(document: Option<&CppDocument>, url: &Url, source_url: &Url, use_credentials: bool) {
    // SAFETY: The document is null or live, and the URLs are lent for the call.
    unsafe {
        web_loader_preconnect(
            document.map_or(core::ptr::null_mut(), CppDocument::as_ptr),
            &RustUrl::from_url(url),
            &RustUrl::from_url(source_url),
            use_credentials,
        );
    }
}
