/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::encoding_detection::extract_character_encoding_from_meta_element;
use crate::encoding_detection::standardized_encoding;
use crate::encoding_detection::write_encoding_name;
use libweb_html_tokenizer::meta_charset_scanner::MetaCharsetScanResult;
use libweb_html_tokenizer::meta_charset_scanner::MetaCharsetScanner;

/// The result of scanning the bytes that arrived so far for an encoding declaration.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RustFfiEncodingDeclarationScanResult {
    /// The bytes so far hold no declaration, but the bytes still to come may.
    NeedMoreInput,
    /// A declaration names an encoding.
    Found,
    /// No declaration can still come.
    NotFound,
}

/// Finds a document's encoding declaration by tokenizing its bytes as the HTML parser will, see
/// libweb_html_tokenizer::meta_charset_scanner.
pub struct RustEncodingDeclarationPrescan {
    scanner: MetaCharsetScanner,
}

/// Creates a prescan, for rust_html_encoding_declaration_prescan_scan().
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_encoding_declaration_prescan_create(
    scripting_enabled: bool,
) -> *mut RustEncodingDeclarationPrescan {
    Box::into_raw(Box::new(RustEncodingDeclarationPrescan {
        scanner: MetaCharsetScanner::new(scripting_enabled),
    }))
}

/// Destroys a prescan.
///
/// # Safety
/// `prescan` must be a pointer from `rust_html_encoding_declaration_prescan_create`, and must not be used after this
/// call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_encoding_declaration_prescan_destroy(prescan: *mut RustEncodingDeclarationPrescan) {
    if !prescan.is_null() {
        drop(unsafe { Box::from_raw(prescan) });
    }
}

/// Scans the document bytes that arrived since the last call. Once a declaration is found, sets `*out_encoding_name`
/// to a pointer into a static ASCII string naming the encoding, and `*out_encoding_name_len` to its byte length.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_encoding_declaration_prescan_scan(
    prescan: &mut RustEncodingDeclarationPrescan,
    input: ak::Span<'_, u8>,
    input_complete: bool,
    out_encoding_name: &mut *const u8,
    out_encoding_name_len: &mut usize,
) -> RustFfiEncodingDeclarationScanResult {
    let mut encoding = None;
    let result = prescan
        .scanner
        .scan(input.as_slice(), input_complete, |value, is_content| {
            // NB: The scanner reads bytes that haven't been decoded yet, so the value is a byte per code unit unless a
            //     character reference put something else in it. An encoding label with such a code unit in it names no
            //     encoding, but a content attribute may still have a charset next to one.
            encoding = if is_content {
                extract_character_encoding_from_meta_element(String::from_utf16_lossy(&value.to_utf16()).as_bytes())
            } else if let ak::Utf16View::Latin1(label) = value {
                standardized_encoding(label)
            } else {
                None
            };
            encoding.is_some()
        });

    match result {
        MetaCharsetScanResult::NeedMoreInput => RustFfiEncodingDeclarationScanResult::NeedMoreInput,
        MetaCharsetScanResult::NotFound => RustFfiEncodingDeclarationScanResult::NotFound,
        MetaCharsetScanResult::Found => {
            let mut encoding = encoding.expect("a found declaration names an encoding");
            // https://html.spec.whatwg.org/multipage/parsing.html#prescan-a-byte-stream-to-determine-its-encoding
            // If charset is UTF-16BE/LE, then set charset to UTF-8.
            // If charset is x-user-defined, then set charset to windows-1252.
            if encoding == "UTF-16BE" || encoding == "UTF-16LE" {
                encoding = "UTF-8";
            } else if encoding == "x-user-defined" {
                encoding = "windows-1252";
            }
            write_encoding_name(Some(encoding), out_encoding_name, out_encoding_name_len);
            RustFfiEncodingDeclarationScanResult::Found
        }
    }
}
