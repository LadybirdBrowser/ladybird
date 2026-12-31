/*
 * Copyright (c) 2021, Idan Horowitz <idan.horowitz@serenityos.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2023, networkException <networkexception@serenityos.org>
 * Copyright (c) 2024-2025, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use liburl_rust::url::{BlobUrlEntry, UrlInput, UrlRef};
use liburl_rust::{BasicParseOptions, RustUrl, Url, basic_parse};

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    fn web_url_resolve_a_blob_url(url: &RustUrl) -> Option<BlobUrlEntry>;
}

// https://url.spec.whatwg.org/#concept-url-parser
pub fn parse<'a>(input: impl Into<UrlInput<'a>>, base: Option<UrlRef<'_>>, encoding: Option<&str>) -> Option<Url> {
    // 1. Let url be the result of running the basic URL parser on input with base and encoding.
    let mut options = BasicParseOptions::new().encoding(encoding);
    if let Some(base) = base {
        options = options.base_url(base);
    }
    let url = basic_parse(input, options);

    // 2. If url is failure, return failure.
    let mut url = url?;

    // 3. If url’s scheme is not "blob", return url.
    if url.scheme() != "blob" {
        return Some(url);
    }

    // 4. Set url’s blob URL entry to the result of resolving the blob URL url, if that did not return failure, and null otherwise.
    // SAFETY: C++ borrows the URL for the call and transfers one reference to the entry, if any.
    let entry = unsafe { web_url_resolve_a_blob_url(&RustUrl::from_url(&url)) };
    url.set_blob_url_entry(entry);

    // 5. Return url.
    Some(url)
}
