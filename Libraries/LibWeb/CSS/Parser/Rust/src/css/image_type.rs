/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16StringUnits;
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

/// Whether the user agent supports the image MIME type `type_`, which counts as supported when it is empty.
pub fn is_supported_image_type(type_: Utf16StringUnits<'_>) -> bool {
    let code_points: Vec<char> = match type_ {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            units.iter().map(|&unit| char::from(unit)).collect()
        }
        Utf16StringUnits::Utf16(units) => char::decode_utf16(units.iter().copied())
            .map(|code_point| code_point.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect(),
    };
    let is_whitespace = |code_point: &char| matches!(code_point, ' ' | '\t' | '\n' | '\r' | '\u{c}');
    let start = code_points
        .iter()
        .position(|code_point| !is_whitespace(code_point))
        .unwrap_or(code_points.len());
    let end = code_points
        .iter()
        .rposition(|code_point| !is_whitespace(code_point))
        .map_or(start, |end| end + 1);
    let trimmed = &code_points[start..end];
    if trimmed.is_empty() {
        return true;
    }
    let Some(mime_type) = MimeType::parse(trimmed) else {
        return false;
    };
    let essence = mime_type.essence();
    essence.type_ == "image"
        && matches!(
            essence.subtype,
            "avif"
                | "bmp"
                | "gif"
                | "vnd.microsoft.icon"
                | "x-icon"
                | "jpeg"
                | "jpg"
                | "pjpeg"
                | "jxl"
                | "png"
                | "apng"
                | "x-png"
                | "webp"
                | "svg+xml"
        )
}
