/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The parts of markup that the HTML syntax highlighter gives a style, found by tokenizing it.

use crate::code_units::CodeUnits;
use crate::code_units::RustFfiHtmlUtf16View;
use crate::token::Position;
use crate::token::TokenPayload;
use crate::token::TokenType;
use crate::token_dump::PositionedToken;
use crate::token_dump::code_units_from_ffi;
use crate::token_dump::next_positioned_token;
use crate::tokenizer::HtmlTokenizer;
use crate::tokenizer::State;
use std::ffi::c_void;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RustFfiHtmlHighlightKind {
    Comment,
    OpenTag,
    CloseTag,
    AttributeName,
    AttributeValue,
    Doctype,
    /// The text of a script element, for the JavaScript highlighter.
    Script,
    /// The text of a style element, for the CSS highlighter.
    Style,
}

/// A part of the markup, from its start to its end. The text of a script or a style element is given as UTF-8 too, and
/// is only there until the call that it is passed to returns.
#[repr(C)]
pub struct RustFfiHtmlHighlightRegion {
    pub kind: RustFfiHtmlHighlightKind,
    pub start_line: u64,
    pub start_column: u64,
    pub end_line: u64,
    pub end_column: u64,
    pub text: *const u8,
    pub text_length: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Content {
    Html,
    Javascript,
    Css,
}

/// Appends a code point as UTF-8, or as the generalized form of it for a surrogate.
fn append_code_point(text: &mut Vec<u8>, code_point: u32) {
    if code_point < 0x80 {
        text.push(code_point as u8);
    } else if code_point < 0x800 {
        text.extend_from_slice(&[0xC0 | (code_point >> 6) as u8, 0x80 | (code_point & 0x3F) as u8]);
    } else if code_point < 0x10000 {
        text.extend_from_slice(&[
            0xE0 | (code_point >> 12) as u8,
            0x80 | ((code_point >> 6) & 0x3F) as u8,
            0x80 | (code_point & 0x3F) as u8,
        ]);
    } else {
        text.extend_from_slice(&[
            0xF0 | (code_point >> 18) as u8,
            0x80 | ((code_point >> 12) & 0x3F) as u8,
            0x80 | ((code_point >> 6) & 0x3F) as u8,
            0x80 | (code_point & 0x3F) as u8,
        ]);
    }
}

fn region(kind: RustFfiHtmlHighlightKind, start: Position, end: Position) -> RustFfiHtmlHighlightRegion {
    RustFfiHtmlHighlightRegion {
        kind,
        start_line: start.line,
        start_column: start.column,
        end_line: end.line,
        end_column: end.column,
        text: std::ptr::null(),
        text_length: 0,
    }
}

/// Tokenizes the markup, and hands each part of it that gets a style to `append`, in the order of the input.
pub fn highlight_regions(input: CodeUnits, mut append: impl FnMut(&RustFfiHtmlHighlightRegion)) {
    let mut tokenizer = HtmlTokenizer::new(input);
    let mut content = Content::Html;
    let mut substring = Vec::new();
    let mut substring_start_position = Position::default();
    let mut token = PositionedToken::default();

    while next_positioned_token(&mut tokenizer, &mut token) {
        let token_type = token.token.token_type;
        if token_type == TokenType::EndOfFile {
            break;
        }

        if token_type == TokenType::StartTag {
            let tag_name = token.token.tag_name();
            // The end position points to the '>' character, but we need the position after it.
            let after_tag = Position {
                line: token.end.line,
                column: token.end.column + 1,
            };
            if *tag_name == "script" {
                tokenizer.switch_to(State::ScriptData);
                content = Content::Javascript;
                substring_start_position = after_tag;
            } else if *tag_name == "style" {
                tokenizer.switch_to(State::RAWTEXT);
                content = Content::Css;
                substring_start_position = after_tag;
            } else if *tag_name == "textarea" || *tag_name == "title" {
                // NB: Like the tree builder, treat the contents of these elements as text, not markup.
                tokenizer.switch_to(State::RCDATA);
            } else if *tag_name == "iframe" || *tag_name == "noembed" || *tag_name == "noframes" || *tag_name == "xmp" {
                tokenizer.switch_to(State::RAWTEXT);
            } else if *tag_name == "plaintext" {
                tokenizer.switch_to(State::PLAINTEXT);
            }
        } else if token_type == TokenType::EndTag {
            let tag_name = token.token.tag_name();
            if *tag_name == "script" || *tag_name == "style" {
                let kind = match content {
                    Content::Javascript => Some(RustFfiHtmlHighlightKind::Script),
                    Content::Css => Some(RustFfiHtmlHighlightKind::Style),
                    Content::Html => None,
                };
                if let Some(kind) = kind {
                    let mut embedded = region(kind, substring_start_position, substring_start_position);
                    embedded.text = substring.as_ptr();
                    embedded.text_length = substring.len();
                    append(&embedded);
                    substring.clear();
                }
                content = Content::Html;
            }
        } else if content != Content::Html {
            assert_eq!(token_type, TokenType::Character);
            append_code_point(&mut substring, token.token.code_point);
            continue;
        }

        match &token.token.payload {
            TokenPayload::Comment(_) => append(&region(RustFfiHtmlHighlightKind::Comment, token.start, token.end)),
            TokenPayload::Tag { tag_name, .. } => {
                let kind = if token_type == TokenType::StartTag {
                    RustFfiHtmlHighlightKind::OpenTag
                } else {
                    RustFfiHtmlHighlightKind::CloseTag
                };
                let name_end = Position {
                    line: token.start.line,
                    column: token.start.column + tag_name.to_utf16().len() as u64,
                };
                append(&region(kind, token.start, name_end));
                for positions in &token.attributes {
                    append(&region(
                        RustFfiHtmlHighlightKind::AttributeName,
                        positions.name_start,
                        positions.name_end,
                    ));
                    append(&region(
                        RustFfiHtmlHighlightKind::AttributeValue,
                        positions.value_start,
                        positions.value_end,
                    ));
                }
            }
            TokenPayload::Doctype(_) => append(&region(RustFfiHtmlHighlightKind::Doctype, token.start, token.start)),
            TokenPayload::None => {}
        }
    }
}

/// Tokenizes the markup for the HTML syntax highlighter, and hands each part of it that gets a style to `append`.
///
/// # Safety
/// `input` must point at readable code units.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_highlight_markup(
    input: RustFfiHtmlUtf16View,
    context: *mut c_void,
    append: unsafe extern "C" fn(*mut c_void, &RustFfiHtmlHighlightRegion),
) {
    let input = unsafe { code_units_from_ffi(input) };
    highlight_regions(input, |region| unsafe { append(context, region) });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hands_over_the_text_of_a_script_before_its_end_tag() {
        let mut regions = Vec::new();
        let input = CodeUnits::Latin1(b"<script>a<b</script><!--c-->".as_slice().into());
        highlight_regions(input, |region| {
            let text = if region.text.is_null() {
                String::new()
            } else {
                String::from_utf8(unsafe { ak::slice_from_raw_parts(region.text, region.text_length) }.to_vec())
                    .unwrap()
            };
            regions.push((region.kind, region.start_column, region.end_column, text));
        });
        assert_eq!(
            regions,
            vec![
                (RustFfiHtmlHighlightKind::OpenTag, 1, 7, String::new()),
                (RustFfiHtmlHighlightKind::Script, 8, 8, "a<b".to_string()),
                (RustFfiHtmlHighlightKind::CloseTag, 13, 19, String::new()),
                (RustFfiHtmlHighlightKind::Comment, 20, 28, String::new()),
            ]
        );
    }
}
