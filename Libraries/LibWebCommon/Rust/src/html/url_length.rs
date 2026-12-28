/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use liburl_rust::url::ExcludeFragment;
use liburl_rust::{RustUrl, Url};

use crate::rust_panic::abort_on_panic;

// INTEROP: The spec puts no limit on the length of a URL. Other engines don't navigate to a URL past a limit, and each
//          session history entry keeps its URL. A javascript: URL never becomes the URL of an entry.
// NB: The fragment has a limit of its own, since a redirect can inherit it from another URL. The length of the one then
//     doesn't decide if the other is too long.
pub fn is_url_too_long_to_navigate_to(url: &Url) -> bool {
    const MAXIMUM_LENGTH: usize = 2 * 1024 * 1024;
    const MAXIMUM_DATA_URL_LENGTH: usize = 32 * 1024 * 1024;
    const MAXIMUM_FRAGMENT_LENGTH: usize = 2 * 1024 * 1024;

    let maximum_length = match url.scheme() {
        "javascript" => return false,
        "data" => MAXIMUM_DATA_URL_LENGTH,
        _ => MAXIMUM_LENGTH,
    };
    let length_without_fragment = url.serialize_bytes(ExcludeFragment::Yes).len();
    length_without_fragment > maximum_length || url.as_str().len() - length_without_fragment > MAXIMUM_FRAGMENT_LENGTH
}

/// # Safety
///
/// `url` must be a valid URL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn html_is_url_too_long_to_navigate_to(url: &RustUrl) -> bool {
    // SAFETY: Guaranteed by the caller.
    abort_on_panic(|| is_url_too_long_to_navigate_to(&unsafe { url.to_url() }))
}
