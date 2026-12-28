/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! URL preprocessing. When a prefix was already scanned, only clean up its suffix.

use std::borrow::Cow;

use super::{Parser, report_validation_error};
use crate::url::{ParsedUrl, State, UrlRef, scan};

pub(super) type InputBuffer = arrayvec::ArrayString<128>;

// Removing tabs and newlines cannot increase the input length.
// Keep short, non-contiguous inputs on the stack, and reuse the heap
// buffer for longer ones when no further changes are needed.
fn remove_tabs_and_newlines<'a>(mut text: &'a str, buffer: &'a mut InputBuffer) -> Cow<'a, str> {
    if matches!(text.as_bytes().first(), Some(b'\t' | b'\n' | b'\r')) {
        text = &text[scan::skip_tabs_and_newlines(text.as_bytes())..];
    }
    let pos = scan::TAB_OR_NEWLINE.find(text.as_bytes());
    if pos == text.len() {
        return Cow::Borrowed(text);
    }
    remove_tabs_from(text, pos, buffer)
}

fn remove_tabs_from<'a>(text: &'a str, pos: usize, buffer: &'a mut InputBuffer) -> Cow<'a, str> {
    fn append_runs(mut rest: &str, mut pos: usize, mut append: impl FnMut(&str)) {
        loop {
            append(&rest[..pos]);
            if pos == rest.len() {
                break;
            }
            pos += 1;
            if matches!(rest.as_bytes().get(pos), Some(b'\t' | b'\n' | b'\r')) {
                pos += scan::skip_tabs_and_newlines(&rest.as_bytes()[pos..]);
            }
            rest = &rest[pos..];
            pos = scan::TAB_OR_NEWLINE.find(rest.as_bytes());
        }
    }
    #[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
    if let Some(first) = text.as_bytes()[pos..].first_chunk::<16>() {
        let mask = whitespace_mask(wide::u8x16::from_array(*first));
        // A run of newlines can be skipped in one step. Compact
        // densely interleaved whitespace in a single pass instead.
        let suffix = &text.as_bytes()[pos..];
        if (mask & !(mask << 1)).count_ones() >= 3
            && suffix
                .first_chunk::<64>()
                .is_none_or(|block| scan::TAB_OR_NEWLINE.growth(block) >= 16)
        {
            if text.len() <= buffer.capacity() {
                let mut output = [0; 128 + 16];
                let len = compact_tabs(suffix, &mut output);
                buffer.push_str(&text[..pos]);
                buffer.push_str(crate::url::input::validated_str(&output[..len]));
                return Cow::Borrowed(buffer.as_str());
            }
            let mut output = vec![0; text.len() + 16];
            output[..pos].copy_from_slice(&text.as_bytes()[..pos]);
            let len = compact_tabs(suffix, &mut output[pos..]);
            output.truncate(pos + len);
            return Cow::Owned(String::from_utf8(output).expect("ASCII removal preserves UTF-8"));
        }
    }
    if text.len() <= buffer.capacity() {
        append_runs(text, pos, |s| buffer.push_str(s));
        Cow::Borrowed(buffer.as_str())
    } else {
        let mut cleaned = String::with_capacity(text.len() - 1);
        append_runs(text, pos, |s| cleaned.push_str(s));
        Cow::Owned(cleaned)
    }
}

#[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
#[inline]
fn whitespace_mask(input: wide::u8x16) -> u32 {
    (input.simd_eq(b'\t') | input.simd_eq(b'\r') | input.simd_eq(b'\n')).to_bitmask()
}

#[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
fn compact_tabs(bytes: &[u8], output: &mut [u8]) -> usize {
    let mut written = 0;
    let mut i = 0;
    while i < bytes.len() {
        let start = i.min(bytes.len() - 16);
        let chunk = bytes[start..].first_chunk::<16>().unwrap();
        let v = wide::u8x16::from_array(*chunk);
        let overlap = (1u32 << (i - start)) - 1;
        let mask = whitespace_mask(v) | overlap;
        if mask == 0 {
            output[written..written + 16].copy_from_slice(chunk);
            written += 16;
        } else {
            written += scan::compact_block(v, mask, &mut output[written..]);
        }
        i += 16;
    }
    written
}

impl Parser {
    // Each delimiter we have located so far precedes the first byte
    // that needs preprocessing. Keep those offsets and clean only the tail.
    #[inline]
    pub(super) fn clean_suffix<'a>(self, text: &'a str, buffer: &'a mut InputBuffer) -> Cow<'a, str> {
        let cleaned = remove_tabs_and_newlines(scan::trim_end_controls(text), buffer);
        #[cfg(feature = "debug-validation-errors")]
        if cleaned.len() != text.len() {
            self.error(State::SchemeStart, text, "invalid-URL-unit");
        }
        cleaned
    }

    // Copy runs between tabs and newlines only after we have encountered
    // a character to remove. The caller can resume at a known scheme boundary.
    pub(super) fn preprocess_with<'a>(
        self,
        text: &str,
        first: usize,
        parse: impl for<'s> FnOnce(Self, &'s str) -> Option<ParsedUrl<'s>>,
    ) -> Option<ParsedUrl<'a>> {
        report_validation_error(State::SchemeStart, 0, text.chars().next(), "invalid-URL-unit");
        let trimmed = scan::trim_end_controls(text);
        let mut buffer = InputBuffer::new();
        let cleaned = if first >= trimmed.len() {
            Cow::Borrowed(trimmed)
        } else {
            remove_tabs_from(trimmed, first, &mut buffer)
        };
        let input = cleaned.as_ref();
        let parser = Self {
            #[cfg(feature = "debug-validation-errors")]
            input_length: input.len(),
            ..self
        };
        let result = parse(parser, input)?;
        let components = result.components;
        let serialization = match result.serialization {
            Cow::Borrowed(_) => cleaned.into_owned(),
            Cow::Owned(value) => value,
        };
        Some(ParsedUrl {
            serialization: Cow::Owned(serialization),
            components,
            blob_url_entry: (),
        })
    }

    #[inline(never)]
    pub(super) fn preprocess<'a>(self, text: &str, first: usize, base: Option<&UrlRef<'_>>) -> Option<ParsedUrl<'a>> {
        self.preprocess_with(text, first, |parser, input| parser.parse(input, base))
    }

    // Trimming changes which bytes a borrowed result would refer to.
    #[inline(never)]
    pub(super) fn parse_trimmed<'a>(self, text: &str, base: Option<&UrlRef<'_>>) -> Option<ParsedUrl<'a>> {
        report_validation_error(State::SchemeStart, 0, None, "invalid-URL-unit");
        let text = scan::trim_controls(text);
        if let Some(head) = text.as_bytes().first_chunk::<16>() {
            let bytes = wide::u8x16::from_array(*head);
            let mask = (bytes.simd_eq(b'\t') | bytes.simd_eq(b'\r') | bytes.simd_eq(b'\n')).to_bitmask();
            if mask != 0 {
                return self.preprocess(text, mask.trailing_zeros() as usize, base);
            }
        }
        let url = self.parse(text, base)?;
        Some(ParsedUrl {
            serialization: Cow::Owned(url.serialization.into_owned()),
            components: url.components,
            blob_url_entry: (),
        })
    }
}
