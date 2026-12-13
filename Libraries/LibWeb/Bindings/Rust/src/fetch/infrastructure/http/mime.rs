/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2022, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use encoding_rs::Encoding;
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

/// https://fetch.spec.whatwg.org/#legacy-extract-an-encoding
pub(crate) fn legacy_extract_an_encoding(
    mime_type: Option<&MimeType>,
    fallback_encoding: &'static Encoding,
) -> &'static Encoding {
    // 1. If mimeType is failure, then return fallbackEncoding.
    let Some(mime_type) = mime_type else {
        return fallback_encoding;
    };

    // 2. If mimeType["charset"] does not exist, then return fallbackEncoding.
    let Some((_, charset)) = mime_type.parameters().find(|(name, _)| *name == "charset") else {
        return fallback_encoding;
    };

    // 3. Let tentativeEncoding be the result of getting an encoding from mimeType["charset"].
    let tentative_encoding = Encoding::for_label(charset.as_bytes());

    // 4. If tentativeEncoding is failure, then return fallbackEncoding.
    let Some(tentative_encoding) = tentative_encoding else {
        return fallback_encoding;
    };

    // 5. Return tentativeEncoding.
    tentative_encoding
}
