/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use liburl_rust::{RustUrl, Url};

use crate::rust_panic::abort_on_panic;

// INTEROP: The spec puts no limit on the length of a URL. Other engines don't navigate to a URL past a limit, and each
//          session history entry keeps its URL. A javascript: URL never becomes the URL of an entry.
pub fn is_url_too_long_to_navigate_to(url: &Url) -> bool {
    const MAXIMUM_LENGTH: usize = 2 * 1024 * 1024;
    const MAXIMUM_DATA_URL_LENGTH: usize = 32 * 1024 * 1024;

    match url.scheme() {
        "javascript" => false,
        "data" => url.as_str().len() > MAXIMUM_DATA_URL_LENGTH,
        _ => url.as_str().len() > MAXIMUM_LENGTH,
    }
}

/// # Safety
///
/// `url` must be a valid URL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn html_is_url_too_long_to_navigate_to(url: &RustUrl) -> bool {
    // SAFETY: Guaranteed by the caller.
    abort_on_panic(|| is_url_too_long_to_navigate_to(&unsafe { url.to_url() }))
}
