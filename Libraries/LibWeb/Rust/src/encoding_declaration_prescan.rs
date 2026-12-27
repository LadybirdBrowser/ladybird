/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::encoding_detection::extract_character_encoding_from_meta_element;
use crate::encoding_detection::standardized_encoding;
use libweb_html_tokenizer::meta_charset_scanner::MetaCharsetScanResult;
use libweb_html_tokenizer::meta_charset_scanner::MetaCharsetScanner;

/// The result of scanning the bytes that arrived so far for an encoding declaration.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EncodingDeclarationScanResult {
    /// The bytes so far hold no declaration, but the bytes still to come may.
    NeedMoreInput,
    /// A declaration names this encoding.
    Found(&'static str),
    /// No declaration can still come.
    NotFound,
}

/// Finds a document's encoding declaration by tokenizing its bytes as the HTML parser will, see
/// libweb_html_tokenizer::meta_charset_scanner.
pub struct EncodingDeclarationPrescan {
    scanner: MetaCharsetScanner,
}

impl EncodingDeclarationPrescan {
    pub fn new(scripting_enabled: bool) -> Self {
        Self {
            scanner: MetaCharsetScanner::new(scripting_enabled),
        }
    }

    pub fn for_xml_http_request() -> Self {
        Self {
            scanner: MetaCharsetScanner::for_xml_http_request(),
        }
    }

    pub fn can_start_parsing(&self) -> bool {
        self.scanner.can_start_parsing()
    }

    /// Scans the document bytes that arrived since the last call.
    pub fn scan(&mut self, input: &[u8], input_complete: bool) -> EncodingDeclarationScanResult {
        let mut encoding = None;
        let result = self.scanner.scan(input, input_complete, |value, is_content| {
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
            MetaCharsetScanResult::NeedMoreInput => EncodingDeclarationScanResult::NeedMoreInput,
            MetaCharsetScanResult::NotFound => EncodingDeclarationScanResult::NotFound,
            MetaCharsetScanResult::Found | MetaCharsetScanResult::FoundAfterBodyTextLimit => {
                let mut encoding = encoding.expect("a found declaration names an encoding");
                // https://encoding.spec.whatwg.org/#replacement-decoder
                // INTEROP: The replacement decoder cannot reproduce even an ASCII prefix. Like Firefox,
                //          ignore this declaration once body text could have reached the DOM. Apply the
                //          same limit even if the whole response arrives in one chunk.
                if encoding == "replacement" && result == MetaCharsetScanResult::FoundAfterBodyTextLimit {
                    return EncodingDeclarationScanResult::NotFound;
                }

                // https://html.spec.whatwg.org/multipage/parsing.html#prescan-a-byte-stream-to-determine-its-encoding
                // If charset is UTF-16BE/LE, then set charset to UTF-8.
                // If charset is x-user-defined, then set charset to windows-1252.
                if encoding == "UTF-16BE" || encoding == "UTF-16LE" {
                    encoding = "UTF-8";
                } else if encoding == "x-user-defined" {
                    encoding = "windows-1252";
                }
                EncodingDeclarationScanResult::Found(encoding)
            }
        }
    }
}
