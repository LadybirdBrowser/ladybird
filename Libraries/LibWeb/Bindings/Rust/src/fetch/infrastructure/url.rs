/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! URL, https://fetch.spec.whatwg.org/#url

use liburl_rust::Url;

/// https://fetch.spec.whatwg.org/#is-local
pub(crate) fn is_local_url(url: &Url) -> bool {
    // A URL is local if its scheme is a local scheme.
    // NB: A local scheme is "about", "blob", or "data".
    matches!(url.scheme(), "about" | "blob" | "data")
}
