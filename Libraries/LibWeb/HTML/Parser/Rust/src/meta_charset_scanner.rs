/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Finds a document's encoding declaration before the HTML parser starts, by tokenizing the document's first bytes as
//! the parser will: the prescan proposed in https://github.com/whatwg/html/issues/6962.

use crate::code_units::contains_non_whitespace;
use crate::known_names::attribute_name;
use crate::known_names::tag_name;
use crate::preload_scanner::tokenizer_state_after_start_tag;
use crate::token::Attribute;
use crate::token::HtmlName;
use crate::token::KnownName;
use crate::token::TokenPayload;
use crate::token::TokenType;
use crate::tokenizer::HtmlTokenizer;
use ak::Utf16View;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MetaCharsetScanResult {
    /// The bytes so far hold no declaration, but the bytes still to come may.
    NeedMoreInput,
    /// A declaration names an encoding.
    Found,
    /// The declaration starts after the first kilobyte and body text could already be visible.
    FoundAfterBodyTextLimit,
    /// No declaration can still come.
    NotFound,
}

/// Look for declarations in every tag starting in these bytes, even after the head has ended.
pub const UNCONDITIONAL_SCAN_LENGTH: usize = 1024;

/// Finds the first meta charset or http-equiv encoding declaration by tokenizing the document's bytes as they
/// arrive. Scan beyond the first kilobyte until a tag or, for XMLHttpRequest, body text ends the search.
pub struct MetaCharsetScanner {
    tokenizer: HtmlTokenizer,
    scripting_enabled: bool,
    limited_to_first_kilobyte: bool,
    limit_after_body_text: bool,
    saw_body_text: bool,
    // The document offset of the tokenizer's input, which the scanner drops once the tokenizer has consumed it.
    input_offset: usize,
    finished: bool,
}

impl MetaCharsetScanner {
    pub fn new(scripting_enabled: bool) -> Self {
        // The bytes arrive in pieces, so the end of the ones so far isn't the end of the input until the caller says so.
        let mut tokenizer = HtmlTokenizer::new(crate::code_units::CodeUnits::new());
        tokenizer.set_input_stream_closed(false);
        Self {
            tokenizer,
            scripting_enabled,
            limited_to_first_kilobyte: false,
            limit_after_body_text: false,
            saw_body_text: false,
            input_offset: 0,
            finished: false,
        }
    }

    // https://xhr.spec.whatwg.org/#document-response
    // INTEROP: All three engines scan past the first kilobyte while still in the head.
    //          Like Firefox, apply the limit once text implies a body, even without a body tag.
    pub fn for_xml_http_request() -> Self {
        Self {
            limit_after_body_text: true,
            // NB: XMLHttpRequest parses the response document with scripting disabled.
            ..Self::new(false)
        }
    }

    /// Scans the bytes that arrived since the last call. `is_encoding` tells whether an attribute's value names an
    /// encoding: a charset attribute's value, or a content attribute's (marked as such).
    pub fn scan(
        &mut self,
        bytes: &[u8],
        input_complete: bool,
        mut is_encoding: impl FnMut(Utf16View<'_>, bool) -> bool,
    ) -> MetaCharsetScanResult {
        if self.finished {
            return MetaCharsetScanResult::NotFound;
        }
        // NB: Read the ASCII syntax of the declaration without decoding the response first.
        self.tokenizer.append_input(Utf16View::Latin1(bytes));
        if input_complete {
            self.tokenizer.set_input_stream_closed(true);
        }

        while !self.past_the_scan() {
            // OPTIMIZATION: Skip runs of text without emitting character tokens.
            if let Some(run) = self.tokenizer.try_fast_data_run() {
                if !self.saw_body_text {
                    self.saw_body_text = contains_non_whitespace(self.tokenizer.input.slice(run.range));
                }
                continue;
            }
            if self.tokenizer.try_fast_element_text_run().is_some() {
                continue;
            }
            let Some(token) = self.tokenizer.next_token(false, false) else {
                break;
            };
            let name = match token.token_type {
                TokenType::StartTag | TokenType::EndTag => token.tag_name(),
                TokenType::Character if self.tokenizer.emitted_character_in_data_state() => {
                    self.saw_body_text |= !is_html_whitespace(token.code_point);
                    continue;
                }
                TokenType::EndOfFile => break,
                _ => continue,
            };
            if token.token_type == TokenType::StartTag {
                if *name == tag_name!("meta")
                    && let TokenPayload::Tag { attributes, .. } = &token.payload
                    && declares_encoding(attributes, &mut is_encoding)
                {
                    self.finished = true;
                    // NB: The token offset points to the tag name, one byte after the opening '<'.
                    let name_start = token.start_offset.get().expect("a start tag has a source offset");
                    if self.saw_body_text && self.input_offset + name_start > UNCONDITIONAL_SCAN_LENGTH {
                        return MetaCharsetScanResult::FoundAfterBodyTextLimit;
                    }
                    return MetaCharsetScanResult::Found;
                }

                if let Some(state) = tokenizer_state_after_start_tag(name, self.scripting_enabled) {
                    self.tokenizer.switch_to(state);
                }
            }
            if !self.limited_to_first_kilobyte && !tag_keeps_scan_open(name, token.token_type) {
                self.limited_to_first_kilobyte = true;
            }
        }

        if input_complete || self.past_the_scan() {
            self.finished = true;
            return MetaCharsetScanResult::NotFound;
        }

        // Drop the input the tokenizer has consumed, which it does only once it has consumed all of it.
        let consumed = self.tokenizer.current_offset;
        self.tokenizer.parser_did_run();
        if self.tokenizer.current_offset == 0 {
            self.input_offset += consumed;
        }
        MetaCharsetScanResult::NeedMoreInput
    }

    // INTEROP: Chromium and Firefox show body text without waiting for another tag or the end of the stream.
    pub fn can_start_parsing(&self) -> bool {
        self.saw_body_text && self.scanned_first_kilobyte()
    }

    fn past_the_scan(&self) -> bool {
        (self.limited_to_first_kilobyte || (self.limit_after_body_text && self.saw_body_text))
            && self.scanned_first_kilobyte()
    }

    // INTEROP: A meta tag that starts in the first 1024 bytes counts even if it ends beyond them.
    //          Finish such a tag even when it arrives in more than one chunk.
    fn scanned_first_kilobyte(&self) -> bool {
        self.input_offset + self.tokenizer.current_offset >= UNCONDITIONAL_SCAN_LENGTH
            && !self.tokenizer.may_still_emit_start_tag()
    }
}

// https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-inhead (a start tag whose tag name is "meta")
fn declares_encoding(attributes: &[Attribute], is_encoding: &mut impl FnMut(Utf16View<'_>, bool) -> bool) -> bool {
    // If the element has a charset attribute, and getting an encoding from its value results in an encoding, ...
    // INTEROP: A charset attribute takes precedence over http-equiv even when its label is invalid.
    if let Some(charset) = attribute_value(attributes, attribute_name!("charset")) {
        return is_encoding(charset, false);
    }
    // Otherwise, if the element has an http-equiv attribute whose value is an ASCII case-insensitive match for the
    // string "Content-Type", and the element has a content attribute, and applying the algorithm for extracting a
    // character encoding from a meta element to that attribute's value returns an encoding, ...
    let Some(http_equiv) = attribute_value(attributes, attribute_name!("http-equiv")) else {
        return false;
    };
    if !http_equiv.eq_ignore_ascii_case("content-type") {
        return false;
    }
    attribute_value(attributes, attribute_name!("content")).is_some_and(|content| is_encoding(content, true))
}

fn attribute_value(attributes: &[Attribute], name: KnownName) -> Option<Utf16View<'_>> {
    attributes
        .iter()
        .find(|attribute| attribute.local_name == name)
        .map(|attribute| attribute.value.as_slice())
}

// INTEROP: Chromium and WebKit keep scanning through text and the following tags. For html and head,
//          the start tag keeps the scan open and the end tag stops it.
fn tag_keeps_scan_open(name: &HtmlName, token_type: TokenType) -> bool {
    *name == tag_name!("base")
        || *name == tag_name!("link")
        || *name == tag_name!("meta")
        || *name == tag_name!("noscript")
        || *name == tag_name!("object")
        || *name == tag_name!("script")
        || *name == tag_name!("style")
        || *name == tag_name!("title")
        || (token_type == TokenType::StartTag && (*name == tag_name!("html") || *name == tag_name!("head")))
}

fn is_html_whitespace(code_point: u32) -> bool {
    matches!(code_point, 0x09 | 0x0A | 0x0C | 0x0D | 0x20)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_utf8(value: Utf16View<'_>, _: bool) -> bool {
        String::from_utf16_lossy(&value.to_utf16())
            .to_ascii_lowercase()
            .contains("utf-8")
    }

    fn scan_all(input: &[u8]) -> MetaCharsetScanResult {
        MetaCharsetScanner::new(true).scan(input, true, is_utf8)
    }

    fn padding() -> Vec<u8> {
        let mut padding = b"<!--".to_vec();
        padding.extend(std::iter::repeat_n(b'a', 1500));
        padding.extend(b"-->");
        padding
    }

    #[test]
    fn finds_a_declaration_after_the_first_kilobyte_in_the_head() {
        let mut input = b"<!DOCTYPE html><head>".to_vec();
        input.extend(padding());
        input.extend(b"<title>caf\xe9</title><meta charset=\"utf-8\"></head>");
        assert_eq!(scan_all(&input), MetaCharsetScanResult::Found);
    }

    #[test]
    fn finds_an_http_equiv_declaration() {
        let mut input = padding();
        input.extend(b"<meta http-equiv=\"Content-Type\" content=\"text/html; charset=utf-8\">");
        assert_eq!(scan_all(&input), MetaCharsetScanResult::Found);
    }

    #[test]
    fn ignores_a_declaration_after_the_head_ended() {
        let mut input = padding();
        input.extend(b"<p>text</p><meta charset=\"utf-8\">");
        assert_eq!(scan_all(&input), MetaCharsetScanResult::NotFound);
    }

    #[test]
    fn ignores_markup_in_script_style_and_title_text() {
        for (open, close) in [
            ("<script>", "</script>"),
            ("<style>", "</style>"),
            ("<title>", "</title>"),
        ] {
            let mut input = padding();
            input.extend(format!("{open}'<meta charset=\"utf-8\">'{close}</head><body>").bytes());
            assert_eq!(scan_all(&input), MetaCharsetScanResult::NotFound, "{open}");
        }
    }

    #[test]
    fn text_does_not_end_the_scan() {
        let mut input = padding();
        input.extend(b"text<meta charset=\"utf-8\">");
        assert_eq!(scan_all(&input), MetaCharsetScanResult::FoundAfterBodyTextLimit);

        let mut input = padding();
        input.extend(b" \n<title>text</title><script>text</script><meta charset=\"utf-8\">");
        assert_eq!(scan_all(&input), MetaCharsetScanResult::Found);
    }

    #[test]
    fn object_keeps_the_scan_open_but_basefont_does_not() {
        let head_tags = "<basefont><bgsound><noframes>'<p>'</noframes><link><base>";
        let mut input = padding();
        input.extend(format!("{head_tags}<meta charset=\"utf-8\">").bytes());
        assert_eq!(scan_all(&input), MetaCharsetScanResult::NotFound);

        let mut input = padding();
        input.extend(b"<object></object><meta charset=\"utf-8\">");
        assert_eq!(scan_all(&input), MetaCharsetScanResult::Found);
    }

    #[test]
    fn tags_inside_noscript_affect_the_prescan_with_scripting_disabled() {
        let scan_without_scripting = |input: &[u8]| MetaCharsetScanner::new(false).scan(input, true, is_utf8);

        let mut input = padding();
        input.extend(b"<noscript><link></head></body></html></noscript><meta charset=\"utf-8\">");
        assert_eq!(scan_without_scripting(&input), MetaCharsetScanResult::NotFound);

        let mut input = padding();
        input.extend(b"<noscript><meta charset=\"utf-8\"></noscript>");
        assert_eq!(scan_without_scripting(&input), MetaCharsetScanResult::Found);

        let mut input = padding();
        input.extend(b"<noscript><title>title</title><meta charset=\"utf-8\">");
        assert_eq!(scan_without_scripting(&input), MetaCharsetScanResult::Found);

        for leaves_head in ["<noscript></br>", "<noscript><p>"] {
            let mut input = padding();
            input.extend(format!("{leaves_head}<meta charset=\"utf-8\">").bytes());
            assert_eq!(
                scan_without_scripting(&input),
                MetaCharsetScanResult::NotFound,
                "{leaves_head}"
            );
        }
    }

    #[test]
    fn end_tags_can_end_the_scan() {
        let mut input = padding();
        input.extend(b"</bogus></p><meta charset=\"utf-8\">");
        assert_eq!(scan_all(&input), MetaCharsetScanResult::NotFound);

        for end_tag in ["</head>", "</body>", "</html>", "</br>"] {
            let mut input = padding();
            input.extend(format!("{end_tag}<meta charset=\"utf-8\">").bytes());
            assert_eq!(scan_all(&input), MetaCharsetScanResult::NotFound, "{end_tag}");
        }
    }

    #[test]
    fn counts_a_declaration_anywhere_in_the_first_kilobyte() {
        assert_eq!(
            scan_all(b"<p>text</p><meta charset=\"utf-8\">"),
            MetaCharsetScanResult::Found
        );
        assert_eq!(
            scan_all(b"<template><meta charset=\"utf-8\"></template>"),
            MetaCharsetScanResult::Found
        );
    }

    #[test]
    fn counts_a_tag_that_starts_in_the_first_kilobyte_after_the_head() {
        let mut input = b"<body><meta data-padding=\"".to_vec();
        input.extend(std::iter::repeat_n(b'a', 2000));
        input.extend(b"\" charset=\"utf-8\">");
        assert_eq!(scan_all(&input), MetaCharsetScanResult::Found);
    }

    #[test]
    fn stops_inside_a_comment_once_the_head_ended_past_the_first_kilobyte() {
        let mut input = b"<body><!--".to_vec();
        input.extend(std::iter::repeat_n(b'a', 1500));
        assert_eq!(
            MetaCharsetScanner::new(true).scan(&input, false, is_utf8),
            MetaCharsetScanResult::NotFound
        );
    }

    #[test]
    fn a_template_ends_the_scan_past_the_first_kilobyte() {
        let mut input = padding();
        input.extend(b"<template></template><meta charset=\"utf-8\">");
        assert_eq!(scan_all(&input), MetaCharsetScanResult::NotFound);
    }

    #[test]
    fn stops_without_more_input_once_the_head_ended_past_the_first_kilobyte() {
        let mut input = padding();
        input.extend(b"<p>");
        assert_eq!(
            MetaCharsetScanner::new(true).scan(&input, false, is_utf8),
            MetaCharsetScanResult::NotFound
        );
    }

    #[test]
    fn keeps_the_document_offset_across_scans() {
        // Each scan drops the input the tokenizer has consumed, but the 1024-byte boundary stays where it is.
        let mut comment = b"<!--".to_vec();
        comment.extend(std::iter::repeat_n(b'a', 400));
        comment.extend(b"-->");
        let mut scanner = MetaCharsetScanner::new(true);
        for _ in 0..3 {
            assert_eq!(
                scanner.scan(&comment, false, is_utf8),
                MetaCharsetScanResult::NeedMoreInput
            );
        }
        assert_eq!(scanner.scan(b"<p>", false, is_utf8), MetaCharsetScanResult::NotFound);
    }

    #[test]
    fn a_frameset_does_not_hide_an_early_declaration() {
        let mut input = b"<!DOCTYPE html><frameset><meta data-padding=\"".to_vec();
        input.extend(std::iter::repeat_n(b'a', 2000));
        input.extend(b"\" charset=\"utf-8\"></frameset>");
        assert_eq!(scan_all(&input), MetaCharsetScanResult::Found);
    }

    #[test]
    fn ignores_a_declaration_that_names_no_encoding() {
        let mut input = padding();
        input.extend(b"<meta charset=\"bogus\"></head><body>");
        assert_eq!(scan_all(&input), MetaCharsetScanResult::NotFound);
    }

    #[test]
    fn waits_for_more_input_in_the_head() {
        let mut scanner = MetaCharsetScanner::new(true);
        assert_eq!(
            scanner.scan(&padding(), false, is_utf8),
            MetaCharsetScanResult::NeedMoreInput
        );
        // A tag that hasn't ended yet doesn't count, until it does.
        assert_eq!(
            scanner.scan(b"<meta charset=\"utf-8\"", false, is_utf8),
            MetaCharsetScanResult::NeedMoreInput
        );
        assert_eq!(scanner.scan(b">", false, is_utf8), MetaCharsetScanResult::Found);
    }

    #[test]
    fn resumes_inside_a_comment() {
        for (after_comment, expected) in [
            (
                "<title>title</title><meta charset=\"utf-8\">",
                MetaCharsetScanResult::Found,
            ),
            ("<p>text</p><meta charset=\"utf-8\">", MetaCharsetScanResult::NotFound),
            (
                "<script>var markup = '<meta charset=\"utf-8\">';</script><p>",
                MetaCharsetScanResult::NotFound,
            ),
        ] {
            let mut input = b"<!DOCTYPE html><!-- ".to_vec();
            input.extend("padding ".repeat(95).bytes());
            input.extend(b"caf\xe9 ");
            input.extend("padding ".repeat(250).bytes());
            input.extend(b"-->");
            input.extend(after_comment.bytes());
            let split = 1800;
            let mut scanner = MetaCharsetScanner::new(true);
            assert_eq!(
                scanner.scan(&input[..split], false, is_utf8),
                MetaCharsetScanResult::NeedMoreInput
            );
            assert_eq!(
                scanner.scan(&input[split..], true, is_utf8),
                expected,
                "{after_comment}"
            );
        }
    }

    #[test]
    fn an_unfinished_tag_at_the_end_of_the_input_does_not_count() {
        let mut scanner = MetaCharsetScanner::new(true);
        assert_eq!(
            scanner.scan(&padding(), false, is_utf8),
            MetaCharsetScanResult::NeedMoreInput
        );
        assert_eq!(
            scanner.scan(b"<meta charset=\"utf-8\"", true, is_utf8),
            MetaCharsetScanResult::NotFound
        );
    }
}
