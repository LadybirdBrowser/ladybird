/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The tokens of a JavaScript source text, which the syntax highlighters of LibWeb color, from the lexer of LibJS.

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{TokenCategory, Utf16View, tokenize};

/// The category of a token, which Web::HTML::JavaScriptTokenCategory mirrors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum JavaScriptTokenCategory {
    Invalid,
    Trivia,
    Number,
    String,
    Punctuation,
    Operator,
    Keyword,
    ControlKeyword,
    Identifier,
}

impl From<TokenCategory> for JavaScriptTokenCategory {
    fn from(category: TokenCategory) -> Self {
        match category {
            TokenCategory::Invalid => Self::Invalid,
            TokenCategory::Trivia => Self::Trivia,
            TokenCategory::Number => Self::Number,
            TokenCategory::String => Self::String,
            TokenCategory::Punctuation => Self::Punctuation,
            TokenCategory::Operator => Self::Operator,
            TokenCategory::Keyword => Self::Keyword,
            TokenCategory::ControlKeyword => Self::ControlKeyword,
            TokenCategory::Identifier => Self::Identifier,
        }
    }
}

/// A token, with the trivia (whitespace and comments) before it, which Web::HTML::JavaScriptToken mirrors. Offsets and
/// lengths count UTF-16 code units.
#[repr(C)]
pub struct JavaScriptToken {
    category: JavaScriptTokenCategory,
    offset: u32,
    length: u32,
    trivia_offset: u32,
    trivia_length: u32,
}

/// Hands each token of the source text, which C++ lends as its AK::Utf16String, to `append` with the context, ending
/// with the end-of-file token, whose trivia is whatever follows the last token.
///
/// # Safety
///
/// `source` must be a live AK::Utf16String, and `append` must take the context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_tokenize_javascript(
    source: usize,
    context: *mut c_void,
    append: unsafe extern "C" fn(context: *mut c_void, token: &JavaScriptToken),
) {
    // SAFETY: C++ lends a live string for the duration of the call.
    let source = unsafe { Utf16String::from_raw_borrowed(source) };
    for token in tokenize(Utf16View::of_string(&source)) {
        let token = JavaScriptToken {
            category: token.category.into(),
            offset: token.offset,
            length: token.length,
            trivia_offset: token.trivia_offset,
            trivia_length: token.trivia_length,
        };
        // SAFETY: Guaranteed by the caller, and the call borrows the token.
        unsafe { append(context, &token) };
    }
}
