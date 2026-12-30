/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Tokens with the lines and columns where they are in the input, for the tools that look at the tokens of markup
//! rather than build a tree from them.

use crate::code_units::CodeUnits;
use crate::code_units::RustFfiHtmlUtf16View;
use crate::token::Position;
use crate::token::SourceOffset;
use crate::token::Token;
use crate::token::TokenPayload;
use crate::token::TokenType;
use crate::tokenizer::HtmlTokenizer;
use crate::tokenizer::State;
use ak::Utf16View;
use std::ffi::c_void;
use std::fmt::Write;

/// Where the name and the value of an attribute are in the input.
#[derive(Clone, Copy, Default)]
pub struct AttributePositions {
    pub name_start: Position,
    pub name_end: Position,
    pub value_start: Position,
    pub value_end: Position,
}

/// A token, with where it and each of its attributes are in the input.
#[derive(Default)]
pub struct PositionedToken {
    pub token: Token,
    pub start: Position,
    pub end: Position,
    pub attributes: Vec<AttributePositions>,
}

/// Puts the next token of the tokenizer in `out`, and returns whether there was one.
pub fn next_positioned_token(tokenizer: &mut HtmlTokenizer, out: &mut PositionedToken) -> bool {
    out.attributes.clear();

    // NB: A text character of the data state is taken without the state machine, and is placed at the offset after it.
    if let Some(code_point) = tokenizer.try_fast_data_char() {
        let position = tokenizer.position_at(SourceOffset::new(tokenizer.current_offset));
        out.token = Token::new_character(code_point);
        out.start = position;
        out.end = position;
        return true;
    }

    let Some(token) = tokenizer.next_token(false, false) else {
        return false;
    };

    // NB: Positions are asked for in the order they come in the input, which is the order they are cheapest to find.
    out.start = tokenizer.position_at(token.start_offset);
    if let TokenPayload::Tag { attributes, .. } = &token.payload {
        for attribute in attributes.iter() {
            out.attributes.push(AttributePositions {
                name_start: tokenizer.position_at(attribute.name_start_offset),
                name_end: tokenizer.position_at(attribute.name_end_offset),
                value_start: tokenizer.position_at(attribute.value_start_offset),
                value_end: tokenizer.position_at(attribute.value_end_offset),
            });
        }
    }
    out.end = tokenizer.position_at(token.end_offset);
    out.token = token;
    true
}

/// The code units a host view points at, copied for a tokenizer.
///
/// # Safety
/// `view` must point at `view.length` readable code units of the kind it says.
pub unsafe fn code_units_from_ffi(view: RustFfiHtmlUtf16View) -> CodeUnits {
    if view.length == 0 {
        return CodeUnits::new();
    }
    if !view.latin1.is_null() {
        return CodeUnits::Latin1(unsafe { ak::slice_from_raw_parts(view.latin1, view.length) }.into());
    }
    CodeUnits::Utf16(unsafe { ak::slice_from_raw_parts(view.utf16, view.length) }.into())
}

/// The state of the name, if it is one that a tokenizer can start in.
fn state_for_name(name: &str) -> Option<State> {
    [
        State::Data,
        State::RCDATA,
        State::RAWTEXT,
        State::ScriptData,
        State::PLAINTEXT,
        State::CDATASection,
    ]
    .into_iter()
    .find(|state| format!("{state:?}") == name)
}

fn text(code_units: Utf16View<'_>) -> String {
    String::from_utf16_lossy(&code_units.to_utf16())
}

/// Writes a token as a line of the canonical format of the token dump.
fn write_token(output: &mut String, token: &PositionedToken) {
    let start = token.start;
    let end = token.end;
    let _ = match &token.token.payload {
        TokenPayload::Doctype(doctype) => {
            output.push_str("DOCTYPE");
            if !doctype.missing_name {
                let _ = write!(output, " name=\"{}\"", text(doctype.name.as_slice()));
            }
            if !doctype.missing_public_identifier {
                let _ = write!(output, " public_id=\"{}\"", text(doctype.public_identifier.as_slice()));
            }
            if !doctype.missing_system_identifier {
                let _ = write!(output, " system_id=\"{}\"", text(doctype.system_identifier.as_slice()));
            }
            if doctype.force_quirks {
                output.push_str(" force_quirks");
            }
            writeln!(output, " @{}:{}-{}:{}", start.line, start.column, end.line, end.column)
        }
        TokenPayload::Tag {
            tag_name,
            self_closing,
            attributes,
            ..
        } => {
            let name = String::from_utf16_lossy(&tag_name.to_utf16());
            if token.token.token_type == TokenType::EndTag {
                writeln!(
                    output,
                    "EndTag </{name}> @{}:{}-{}:{}",
                    start.line, start.column, end.line, end.column
                )
            } else {
                let slash = if *self_closing { "/" } else { "" };
                let _ = write!(output, "StartTag <{name}{slash}> [");
                for (index, attribute) in attributes.iter().enumerate() {
                    if index != 0 {
                        output.push(' ');
                    }
                    let _ = write!(
                        output,
                        "{}=\"{}\"",
                        String::from_utf16_lossy(&attribute.local_name.to_utf16()),
                        text(attribute.value.as_slice())
                    );
                }
                writeln!(output, "] @{}:{}-{}:{}", start.line, start.column, end.line, end.column)
            }
        }
        TokenPayload::Comment(data) => writeln!(
            output,
            "Comment \"{}\" @{}:{}-{}:{}",
            text(data.as_slice()),
            start.line,
            start.column,
            end.line,
            end.column
        ),
        TokenPayload::ProcessingInstruction { target, data } => writeln!(
            output,
            "ProcessingInstruction \"{}\" \"{}\" @{}:{}-{}:{}",
            text(target.as_slice()),
            text(data.as_slice()),
            start.line,
            start.column,
            end.line,
            end.column
        ),
        TokenPayload::None if token.token.token_type == TokenType::Character => {
            let code_point = token.token.code_point;
            if (0x20..0x7F).contains(&code_point) {
                writeln!(
                    output,
                    "Character U+{code_point:04X} '{}' @{}:{}",
                    code_point as u8 as char, start.line, start.column
                )
            } else {
                writeln!(output, "Character U+{code_point:04X} @{}:{}", start.line, start.column)
            }
        }
        TokenPayload::None => writeln!(output, "EndOfFile @{}:{}", start.line, start.column),
    };
}

/// Tokenizes the input to its end of file, and returns how many tokens there were. With `output`, each token is
/// written to it as a line of the canonical format of the token dump.
pub fn dump_tokens(input: CodeUnits, initial_state: Option<State>, mut output: Option<&mut String>) -> u64 {
    let mut tokenizer = HtmlTokenizer::new(input);
    if let Some(state) = initial_state {
        tokenizer.switch_to(state);
    }
    let mut token = PositionedToken::default();
    let mut token_count = 0;
    while next_positioned_token(&mut tokenizer, &mut token) {
        token_count += 1;
        if let Some(output) = output.as_deref_mut() {
            write_token(output, &token);
        }
        if token.token.token_type == TokenType::EndOfFile {
            break;
        }
    }
    token_count
}

/// Tokenizes the input for the token dump, starting in the tokenizer state with the given name, or in the data state
/// for an empty name. With `write_output`, the dump is handed to it in one piece. Returns false without tokenizing
/// anything if there is no state with that name.
///
/// # Safety
/// `input` must point at readable code units, and `initial_state_name` at UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_dump_tokens(
    input: RustFfiHtmlUtf16View,
    initial_state_name: ak::Span<'_, u8>,
    context: *mut c_void,
    write_output: Option<unsafe extern "C" fn(*mut c_void, *const u8, usize)>,
    token_count: &mut u64,
) -> bool {
    let initial_state_name = String::from_utf8_lossy(initial_state_name.as_slice());
    let initial_state = if initial_state_name.is_empty() {
        None
    } else {
        match state_for_name(&initial_state_name) {
            Some(state) => Some(state),
            None => return false,
        }
    };
    let input = unsafe { code_units_from_ffi(input) };
    let mut output = String::new();
    *token_count = dump_tokens(input, initial_state, write_output.is_some().then_some(&mut output));
    if let Some(write_output) = write_output {
        unsafe { write_output(context, output.as_ptr(), output.len()) };
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dump(input: &str) -> String {
        let mut output = String::new();
        dump_tokens(
            CodeUnits::Utf16(input.encode_utf16().collect()),
            None,
            Some(&mut output),
        );
        output
    }

    fn tokens(input: &str) -> Vec<PositionedToken> {
        let mut tokenizer = HtmlTokenizer::new(CodeUnits::Utf16(input.encode_utf16().collect()));
        let mut tokens = Vec::new();
        loop {
            let mut token = PositionedToken::default();
            if !next_positioned_token(&mut tokenizer, &mut token) {
                break;
            }
            tokens.push(token);
        }
        tokens
    }

    fn attribute_value(token: &Token, name: &str) -> Option<String> {
        let TokenPayload::Tag { attributes, .. } = &token.payload else {
            panic!("expected a tag token");
        };
        attributes
            .iter()
            .find(|attribute| attribute.local_name == name)
            .map(|attribute| text(attribute.value.as_slice()))
    }

    fn lines(lines: &[&str]) -> String {
        lines.iter().map(|line| format!("{line}\n")).collect()
    }

    #[test]
    fn empty() {
        assert_eq!(dump(""), lines(&["EndOfFile @0:0"]));
    }

    #[test]
    fn basic() {
        assert_eq!(
            dump("<html><head></head><body></body></html>"),
            lines(&[
                "StartTag <html> [] @0:1-0:5",
                "StartTag <head> [] @0:7-0:11",
                "EndTag </head> @0:14-0:18",
                "StartTag <body> [] @0:20-0:24",
                "EndTag </body> @0:27-0:31",
                "EndTag </html> @0:34-0:38",
                "EndOfFile @0:39",
            ])
        );
    }

    #[test]
    fn basic_with_text() {
        let tokens = tokens("<p>This is some text.</p>");
        assert_eq!(tokens.len(), 1 + 18 + 1 + 1);
        assert_eq!((tokens[0].start.column, tokens[0].end.column), (1, 2));
        let text: String = tokens[1..19]
            .iter()
            .map(|token| {
                assert_eq!(token.token.token_type, TokenType::Character);
                char::from_u32(token.token.code_point).unwrap()
            })
            .collect();
        assert_eq!(text, "This is some text.");
        assert_eq!(tokens[19].token.token_type, TokenType::EndTag);
        assert_eq!((tokens[19].start.column, tokens[19].end.column), (23, 24));
        assert_eq!(tokens[20].token.token_type, TokenType::EndOfFile);
    }

    fn assert_attributes(input: &str, tag_columns: (u64, u64), expected: &[(&str, &str, [u64; 4])]) {
        let tokens = tokens(input);
        assert_eq!(tokens.len(), 2);
        let tag = &tokens[0];
        assert_eq!(tag.token.token_type, TokenType::StartTag);
        assert_eq!((tag.start.column, tag.end.column), tag_columns);
        let TokenPayload::Tag { attributes, .. } = &tag.token.payload else {
            panic!("expected a tag token");
        };
        assert_eq!(attributes.len(), expected.len());
        for ((attribute, positions), (name, value, columns)) in attributes.iter().zip(&tag.attributes).zip(expected) {
            assert!(attribute.local_name == *name);
            assert_eq!(text(attribute.value.as_slice()), *value);
            assert_eq!(
                [
                    positions.name_start.column,
                    positions.name_end.column,
                    positions.value_start.column,
                    positions.value_end.column
                ],
                *columns
            );
        }
        assert_eq!(tokens[1].token.token_type, TokenType::EndOfFile);
    }

    #[test]
    fn unquoted_attributes() {
        assert_attributes("<p foo=bar>", (1, 10), &[("foo", "bar", [3, 6, 7, 10])]);
        assert_attributes(
            "<a href=/path/?q=1/ title=水>",
            (1, 27),
            &[
                ("href", "/path/?q=1/", [3, 7, 8, 19]),
                ("title", "水", [20, 25, 26, 27]),
            ],
        );
    }

    #[test]
    fn single_quoted_attributes() {
        assert_attributes("<p foo='bar'>", (1, 12), &[("foo", "bar", [3, 6, 7, 12])]);
    }

    #[test]
    fn double_quoted_attributes() {
        assert_attributes("<p foo=\"bar\">", (1, 12), &[("foo", "bar", [3, 6, 7, 12])]);
    }

    #[test]
    fn valueless_attribute() {
        assert_attributes("<p foo>", (1, 6), &[("foo", "", [3, 6, 0, 0])]);
    }

    #[test]
    fn multiple_attributes() {
        assert_attributes(
            "<p foo=\"bar\" baz=foobar biz foo2=\"bar2\">",
            (1, 39),
            &[
                ("foo", "bar", [3, 6, 7, 12]),
                ("baz", "foobar", [13, 16, 17, 23]),
                ("biz", "", [24, 27, 0, 0]),
                ("foo2", "bar2", [28, 32, 33, 39]),
            ],
        );
    }

    #[test]
    fn character_reference_in_attribute() {
        assert_attributes(
            "<p foo=a&amp;b bar='a&#38;b' baz=\"a&#x26;b\">",
            (1, 43),
            &[
                ("foo", "a&b", [3, 6, 7, 14]),
                ("bar", "a&b", [15, 18, 19, 28]),
                ("baz", "a&b", [29, 32, 33, 43]),
            ],
        );
    }

    #[test]
    fn duplicate_attributes_are_reported() {
        let tokens = tokens("<script nonce=x nonce=y></script>");
        let TokenPayload::Tag {
            had_duplicate_attribute,
            attributes,
            ..
        } = &tokens[0].token.payload
        else {
            panic!("expected a tag token");
        };
        assert!(had_duplicate_attribute);
        assert_eq!(attributes.len(), 1);
        assert_eq!(attribute_value(&tokens[0].token, "nonce").as_deref(), Some("x"));
    }

    fn code_points(input: &str) -> Vec<u32> {
        let tokens = tokens(input);
        let (last, characters) = tokens.split_last().unwrap();
        assert_eq!(last.token.token_type, TokenType::EndOfFile);
        characters
            .iter()
            .map(|token| {
                assert_eq!(token.token.token_type, TokenType::Character);
                token.token.code_point
            })
            .collect()
    }

    #[test]
    fn named_character_reference() {
        // &notinvc; then &not, backtracked from &notit, and then the invalid &cz.
        let mut expected = vec![0x22F6, 0xAC];
        expected.extend("it;&cz".chars().map(u32::from));
        assert_eq!(code_points("&notinvc;&notit;&cz"), expected);
    }

    #[test]
    fn numeric_character_reference() {
        assert_eq!(code_points("&#1111"), vec![1111]);
    }

    #[test]
    fn hex_character_reference() {
        assert_eq!(code_points("&#xA12bZ"), vec![0xA12B, u32::from('Z')]);
    }

    #[test]
    fn comment() {
        assert_eq!(
            dump("<p><!-- This is a comment --></p>"),
            lines(&[
                "StartTag <p> [] @0:1-0:2",
                "Comment \" This is a comment \" @0:3-0:29",
                "EndTag </p> @0:31-0:32",
                "EndOfFile @0:33",
            ])
        );
    }

    #[test]
    fn doctype() {
        let dump = dump("<!DOCTYPE html><html></html>");
        let lines: Vec<&str> = dump.lines().collect();
        assert!(lines[0].starts_with("DOCTYPE name=\"html\""));
        assert_eq!(lines[1], "StartTag <html> [] @0:16-0:20");
        assert_eq!(lines[2], "EndTag </html> @0:23-0:27");
    }

    // NB: This relies on the format of the token dump staying the same. If that changes, or something is added to the
    //     test HTML, the hash needs to be adjusted.
    #[test]
    fn tokens_of_test_document() {
        let dump = dump(include_str!("../../../../../../Tests/LibWeb/tokenizer-test.html"));
        // FNV-1a
        let hash = dump.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
        assert_eq!(hash, 9341997054597762109);
    }

    #[test]
    fn ambiguous_ampersand_offset() {
        let tokens = tokens("&a");
        assert_eq!(tokens[0].token.token_type, TokenType::Character);
        assert_eq!((tokens[0].start.line, tokens[0].start.column), (0, 1));
    }

    fn token_after_inserting_x(first: &str, second: &str) -> Token {
        let mut tokenizer = HtmlTokenizer::new(CodeUnits::new());
        tokenizer.set_input_stream_closed(false);
        tokenizer.update_insertion_point();
        tokenizer.insert_input_at_insertion_point(Utf16View::Latin1(first.as_bytes()));
        tokenizer.append_input(Utf16View::Latin1(second.as_bytes()));

        assert!(tokenizer.next_token(true, false).is_none());
        assert!(tokenizer.is_insertion_point_reached());
        assert_eq!(text(tokenizer.unparsed_input()), second);

        tokenizer.insert_input_at_insertion_point(Utf16View::Latin1(b"x"));
        tokenizer.undefine_insertion_point();
        tokenizer.set_input_stream_closed(true);

        tokenizer.next_token(false, false).expect("a token")
    }

    fn assert_insertion_point_inside_fast_path(first: &str, second: &str, check: impl FnOnce(&Token)) {
        let token = token_after_inserting_x(first, second);
        assert_eq!(token.token_type, TokenType::StartTag);
        check(&token);
    }

    #[test]
    fn insertion_point_inside_comment() {
        let token = token_after_inserting_x("<!--0123456789abcdefgh", "end-->");
        let TokenPayload::Comment(data) = &token.payload else {
            panic!("expected a comment token");
        };
        assert_eq!(text(data.as_slice()), "0123456789abcdefghxend");
    }

    #[test]
    fn comment_runs_leave_delimiters_and_input_preprocessing_to_the_tokenizer() {
        let input: Vec<u16> = "<!--0123456789abcdef-&amp;<b>水😀\r\nmore\0text-->"
            .encode_utf16()
            .collect();
        for split in 0..input.len() {
            let mut tokenizer = HtmlTokenizer::new(Utf16View::Utf16(&input[..split]));
            tokenizer.set_input_stream_closed(false);
            assert!(tokenizer.next_token(false, false).is_none());
            tokenizer.append_input(Utf16View::Utf16(&input[split..]));
            tokenizer.set_input_stream_closed(true);
            let token = tokenizer.next_token(false, false).unwrap();
            let TokenPayload::Comment(data) = &token.payload else {
                panic!("expected a comment token");
            };
            assert_eq!(
                text(data.as_slice()),
                "0123456789abcdef-&amp;<b>水😀\nmore\u{fffd}text",
                "split at {split}"
            );
        }
    }

    #[test]
    fn insertion_point_inside_fast_tag_name() {
        assert_insertion_point_inside_fast_path("<abc", "def>", |token| {
            assert!(*token.tag_name() == "abcxdef");
        });
    }

    #[test]
    fn insertion_point_inside_fast_attribute_name() {
        assert_insertion_point_inside_fast_path("<p abc", "def=value>", |token| {
            let TokenPayload::Tag { attributes, .. } = &token.payload else {
                panic!("expected a tag token");
            };
            assert_eq!(attributes.len(), 1);
            assert_eq!(attribute_value(token, "abcxdef").as_deref(), Some("value"));
        });
    }

    #[test]
    fn insertion_point_inside_fast_quoted_attribute_value() {
        assert_insertion_point_inside_fast_path("<p a=\"abc", "def\">", |token| {
            assert_eq!(attribute_value(token, "a").as_deref(), Some("abcxdef"));
        });
    }

    #[test]
    fn insertion_point_inside_unquoted_attribute_value() {
        assert_insertion_point_inside_fast_path("<p a=abc", "def&amp;ghi>", |token| {
            assert_eq!(attribute_value(token, "a").as_deref(), Some("abcxdef&ghi"));
        });
    }

    #[test]
    fn supplementary_character() {
        let mut tokenizer = HtmlTokenizer::new(Utf16View::Utf16(&[0xD83D, 0xDE42]));
        let token = tokenizer.next_token(false, false).expect("a token");
        assert_eq!(token.token_type, TokenType::Character);
        assert_eq!(token.code_point, 0x1F642);
    }

    #[test]
    fn supplementary_character_split_across_input_chunks() {
        let mut tokenizer = HtmlTokenizer::new(CodeUnits::new());
        tokenizer.set_input_stream_closed(false);
        tokenizer.append_input(Utf16View::Utf16(&[0xD83D]));
        assert!(tokenizer.next_token(false, false).is_none());
        tokenizer.append_input(Utf16View::Utf16(&[0xDE42]));
        tokenizer.set_input_stream_closed(true);
        let token = tokenizer.next_token(false, false).expect("a token");
        assert_eq!(token.token_type, TokenType::Character);
        assert_eq!(token.code_point, 0x1F642);
    }
}
