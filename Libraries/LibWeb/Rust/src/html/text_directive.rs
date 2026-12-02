/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The parsing of text directives from the fragment directive of a URL.
//! https://wicg.github.io/scroll-to-text-fragment/#text-directives

use core::ffi::c_void;

/// The bit of the `present` mask of TextDirectiveAppend that says the text directive has a prefix.
pub const TEXT_DIRECTIVE_HAS_PREFIX: u8 = 1 << 0;
/// The bit of the `present` mask of TextDirectiveAppend that says the text directive has an end.
pub const TEXT_DIRECTIVE_HAS_END: u8 = 1 << 1;
/// The bit of the `present` mask of TextDirectiveAppend that says the text directive has a suffix.
pub const TEXT_DIRECTIVE_HAS_SUFFIX: u8 = 1 << 2;

/// Appends a text directive to the list C++ passes. The prefix, start, end and suffix are the raw words of owned
/// strings, and the prefix, end and suffix are only strings where `present` has their bit, and zero otherwise.
pub type TextDirectiveAppend =
    unsafe extern "C" fn(list: *mut c_void, present: u8, prefix: usize, start: usize, end: usize, suffix: usize);

/// A text directive, with the terms as the ASCII strings they are in the fragment directive, before percent-decoding.
struct TextDirectiveTerms<'a> {
    prefix: Option<&'a [u8]>,
    start: &'a [u8],
    end: Option<&'a [u8]>,
    suffix: Option<&'a [u8]>,
}

/// The items of `string` strictly split on `separator`, as AK's split_view() with SplitBehavior::KeepEmpty gives them,
/// which is no items for the empty string.
fn split_keeping_empty(string: &[u8], separator: u8) -> Vec<&[u8]> {
    match string.is_empty() {
        true => Vec::new(),
        false => string.split(|&byte| byte == separator).collect(),
    }
}

/// https://wicg.github.io/scroll-to-text-fragment/#text-directives
fn percent_decode_a_text_directive_term(term: &[u8]) -> ak::Utf16String {
    // 1. If term is null, return null.
    // NB: The callers only pass terms that are not null.

    // 2. Assert: term is an ASCII string.
    assert!(term.is_ascii());

    // 3. Let decoded bytes be the result of percent-decoding term.
    let decoded_bytes = liburl_rust::url::percent_decode_bytes(term);

    // 4. Return the result of running UTF-8 decode without BOM on decoded bytes.
    ak::Utf16String::from_utf8(&String::from_utf8_lossy(&decoded_bytes))
}

/// https://wicg.github.io/scroll-to-text-fragment/#text-directives
fn parse_a_text_directive(text_directive_value: &[u8]) -> Option<TextDirectiveTerms<'_>> {
    // 1. Let prefix, suffix, start, end, each be null.
    let mut prefix = None;
    let mut suffix = None;

    // 2. Assert: text directive value is an ASCII string with no code points in the fragment percent-encode set and no
    //    instances of U+0026 (&).
    assert!(text_directive_value.is_ascii());
    assert!(!text_directive_value.contains(&b'&'));

    // 3. Let tokens be a list of strings that result from strictly splitting text directive value on U+002C (,).
    let mut tokens = split_keeping_empty(text_directive_value, b',');

    // 4. If tokens has size less than 1 or greater than 4, return null.
    if tokens.is_empty() || tokens.len() > 4 {
        return None;
    }

    // 5. If the first item of tokens ends with U+002D (-):
    if tokens[0].ends_with(b"-") {
        // 1. Set prefix to the substring of tokens[0] from 0 with length tokens[0]'s length - 1.
        let token = tokens[0];
        let term = &token[..token.len() - 1];
        prefix = Some(term);

        // 2. Remove the first item of tokens.
        tokens.remove(0);

        // 3. If prefix is the empty string or contains any instances of U+002D (-), return null.
        // AD-HOC: Current WPT coverage and other engines allow U+002D inside a term. It is only invalid as the first
        //         or last code point of a token.
        if term.is_empty() || term.starts_with(b"-") {
            return None;
        }

        // 4. If tokens is empty, return null.
        if tokens.is_empty() {
            return None;
        }
    }

    // 6. If the last item of tokens starts with U+002D (-):
    if let Some(token) = tokens.pop_if(|token| token.starts_with(b"-")) {
        // 1. Set suffix to the substring of the last item of tokens from 1 to the end of the string.
        // 2. Remove the last item of tokens.
        let term = &token[1..];
        suffix = Some(term);

        // 3. If suffix is the empty string or contains any instances of U+002D (-), return null.
        // AD-HOC: Current WPT coverage and other engines allow U+002D inside a term. It is only invalid as the first
        //         or last code point of a token.
        if term.is_empty() || term.ends_with(b"-") {
            return None;
        }

        // 4. If tokens is empty, return null.
        if tokens.is_empty() {
            return None;
        }
    }

    // 7. If tokens has size greater than 2, return null.
    if tokens.len() > 2 {
        return None;
    }

    // 8. Assert: tokens has size 1 or 2.
    assert!(tokens.len() == 1 || tokens.len() == 2);

    // 9. Set start to the first item in tokens.
    // 10. Remove the first item in tokens.
    let start = tokens.remove(0);

    // 11. If start is the empty string or contains any instances of U+002D (-), return null.
    // INTEROP: Current WPT coverage and other engines allow U+002D inside a term.
    if start.is_empty() {
        return None;
    }

    // 12. If tokens is not empty:
    let mut end = None;
    if let Some(&token) = tokens.first() {
        // 1. Set end to the first item in tokens.
        end = Some(token);

        // 2. If end is the empty string or contains any instances of U+002D (-), return null.
        // AD-HOC: Current WPT coverage and other engines allow U+002D inside a term.
        if token.is_empty() {
            return None;
        }
    }

    // 13. Return a new text directive, with
    //       prefix: The percent-decoding of prefix
    //       start: The percent-decoding of start
    //       end: The percent-decoding of end
    //       suffix: The percent-decoding of suffix
    // NB: The caller percent-decodes the terms.
    Some(TextDirectiveTerms {
        prefix,
        start,
        end,
        suffix,
    })
}

/// https://wicg.github.io/scroll-to-text-fragment/#text-directives
/// Parses the fragment directive C++ passes as `length` bytes at `fragment_directive`, and runs `append` with `list`
/// and each of the text directives, in order.
///
/// # Safety
///
/// The bytes must be live for the call, and `append` must be safe to call with `list`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_parse_the_fragment_directive(
    fragment_directive: *const u8,
    length: usize,
    list: *mut c_void,
    append: TextDirectiveAppend,
) {
    // SAFETY: Guaranteed by the caller.
    let fragment_directive = unsafe { ak::slice_from_raw_parts(fragment_directive, length) };

    // AD-HOC: A fragment directive extracted from a URL is always ASCII. Session history may be restored from an
    //         untrusted serialized representation, so reject invalid restored values before parse_a_text_directive()
    //         reaches its specification assertion.
    if !fragment_directive.is_ascii() {
        return;
    }

    // 1. Let directives be the result of strictly splitting fragment directive on U+0026 (&).
    let directives = split_keeping_empty(fragment_directive, b'&');

    // 2. Let output be an initially empty list of text directives.
    // NB: The output is the list C++ passes.

    // 3. For each string directive in directives:
    for directive in directives {
        // 1. If directive does not start with "text=", then continue.
        let Some(text_directive_value) = directive.strip_prefix(b"text=") else {
            continue;
        };

        // 2. Let text directive value be the code point substring from 5 to the end of directive.
        //    Note: this may be the empty string.
        // 3. Let parsed text directive be the result of parsing text directive value.
        // 4. If parsed text directive is non-null, append it to output.
        let Some(terms) = parse_a_text_directive(text_directive_value) else {
            continue;
        };
        let raw_term = |term: Option<&[u8]>, bit: u8| match term {
            Some(term) => (bit, percent_decode_a_text_directive_term(term).into_raw()),
            None => (0, 0),
        };
        let (prefix_bit, prefix) = raw_term(terms.prefix, TEXT_DIRECTIVE_HAS_PREFIX);
        let start = percent_decode_a_text_directive_term(terms.start).into_raw();
        let (end_bit, end) = raw_term(terms.end, TEXT_DIRECTIVE_HAS_END);
        let (suffix_bit, suffix) = raw_term(terms.suffix, TEXT_DIRECTIVE_HAS_SUFFIX);
        // SAFETY: Guaranteed by the caller.
        unsafe { append(list, prefix_bit | end_bit | suffix_bit, prefix, start, end, suffix) };
    }

    // 4. Return output.
}
