/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Path, opaque path, query and fragment states.

use std::borrow::Cow;

use encoding_rs::UTF_8;

use super::{Parser, exceeds_maximum_length, owned, strip_slash};
use crate::url::percent_encoding::{self, PercentEncodeSet, percent_encode_after_encoding_into};
use crate::url::scan::{self, FRAGMENT, OPAQUE_PATH, QUERY, scan_path};
use crate::url::{HostKind, ParsedUrl, SchemeType, State, URL_OFFSET_NONE, Url, UrlComponents, input};

// https://url.spec.whatwg.org/#shorten-a-urls-path
#[inline]
fn shorten_urls_path(url: &mut Url, parents: usize) {
    // At a double dot the output ends in a slash. Keep the slash before
    // the previous segment, or the root slash when there is no such segment.
    let start = url.components.path_start as usize;
    let end = url.serialization.len() - 1;
    if start == end {
        return;
    }
    debug_assert!(!url.has_opaque_path() && url.serialization.ends_with('/'));
    let path = &url.serialization.as_bytes()[start..end];
    let mut previous = scan::directory_end(path, parents - 1);
    // A drive letter is the root of a file URL, even when skipping
    // several directories at once.
    if previous == 0
        && url.scheme_type() == SchemeType::File
        && matches!(path, [b'/', first, b':' | b'|', rest @ ..]
            if first.is_ascii_alphabetic() && matches!(rest.first(), None | Some(b'/')))
    {
        previous = 3;
    }
    url.serialization.truncate(start + previous + 1);
}

// A short path fits in one vector. Each bit in the masks below
// corresponds to a byte in the input, plus a sentinel at the end.
#[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
#[inline(never)]
fn append_short_path(url: &mut Url, text: &str, special: bool, override_state: bool) -> usize {
    use wide::u8x64;
    let mut buffer = [0; 64];
    buffer[..text.len()].copy_from_slice(text.as_bytes());
    macro_rules! path_masks {
        ($ty:ty,$chunk:expr) => {{
            let input = <$ty>::from_array($chunk);
            let len = if override_state {
                text.len()
            } else {
                text.len().min(
                    (input.simd_eq(b'?') | input.simd_eq(b'#'))
                        .to_bitmask()
                        .trailing_zeros() as usize,
                )
            };
            let backslash = if special { input.simd_eq(b'\\') } else { <$ty>::ZERO };
            let slashes = (input.simd_eq(b'/') | backslash).to_bitmask() as u64;
            let dots = input.simd_eq(b'.').to_bitmask() as u64;
            let percent = input.simd_eq(b'%').to_bitmask();
            let encoded = if percent == 0 {
                0
            } else {
                percent
                    & (input.simd_eq(b'2').to_bitmask() >> 1)
                    & ((input | <$ty>::splat(32)).simd_eq(b'e').to_bitmask() >> 2)
            };
            (len, slashes, backslash.to_bitmask() as u64, dots, encoded as u64)
        }};
    }
    let (len, slashes, backslash, dots, encoded) = if !cfg!(target_feature = "avx512vbmi") && text.len() <= 16 {
        path_masks!(wide::u8x16, *buffer.first_chunk().unwrap())
    } else if !cfg!(target_feature = "avx512vbmi") && text.len() <= 32 {
        path_masks!(wide::u8x32, *buffer.first_chunk().unwrap())
    } else {
        path_masks!(u8x64, buffer)
    };
    let active = (1u64 << len) - 1;
    let slashes = slashes & active;
    let starts = (slashes << 1) | 1;
    let ends = slashes | (1 << len);
    let after_dot = |start: u64| ((start & dots) << 1) | ((start & encoded) << 3);
    let single = after_dot(starts);
    let double = after_dot(single);
    let mut segments = (single | double) & ends;
    let mut keep = active;
    let mut parents = 0;
    while segments != 0 {
        let end = segments & segments.wrapping_neg();
        segments &= segments - 1;
        let mut previous = slashes & keep & (end - 1);
        if double & end != 0 {
            if previous != 0 {
                previous ^= 1u64 << (63 - previous.leading_zeros());
            } else {
                parents += 1;
            }
        }
        let prefix = (1u64 << (64 - previous.leading_zeros())) - 1;
        keep &= prefix | !(end | (end - 1));
    }
    if parents != 0 {
        shorten_urls_path(url, parents);
    }
    if keep == 0 {
        return len;
    }
    let set = PercentEncodeSet::Path.delimiters();
    #[cfg(target_feature = "avx512vbmi")]
    let clean = (set.mask64(&buffer) | backslash) & keep == 0;
    #[cfg(not(target_feature = "avx512vbmi"))]
    let clean = backslash & keep == 0
        && if len <= 16 {
            let v = wide::u8x16::from_array(*buffer.first_chunk().unwrap());
            u64::from(set.matches16(v).to_bitmask()) & keep == 0
        } else {
            set.find_short(&buffer[..len]) == len
        };
    if clean {
        loop {
            let start = keep.trailing_zeros() as usize;
            let end = start + (keep >> start).trailing_ones() as usize;
            url.serialization.push_str(&text[start..end]);
            keep &= !((1u64 << end) - 1);
            if keep == 0 {
                return len;
            }
        }
    }
    let mut bytes = buffer;
    let mut backslash = backslash & keep;
    while backslash != 0 {
        bytes[backslash.trailing_zeros() as usize] = b'/';
        backslash &= backslash - 1;
    }
    const ENCODE: &[[u8; 4]; 256] = &PercentEncodeSet::Path.short_table();
    let mut buffer = [0; 192];
    let mut n = 0;
    while keep != 0 {
        let i = keep.trailing_zeros() as usize;
        let entry = &ENCODE[usize::from(bytes[i])];
        buffer[n..n + 4].copy_from_slice(entry);
        n += usize::from(entry[3]);
        keep &= keep - 1;
    }
    url.serialization.push_str(input::scratch_str(&buffer, n));
    len
}

// Append clean runs across segment boundaries. Only a dot segment, reverse solidus or
// byte requiring an escape interrupts a run. As in the path state, the first slash is implicit.
fn append_path<const OVERRIDE: bool>(url: &mut Url, text: &str) -> usize {
    let special = url.is_special();
    let bytes = text.as_bytes();
    let mut start = 0;
    url.serialization.push('/');
    if text.starts_with('.') && url.serialization.len() == url.components.path_start as usize + 1 {
        let mut rest = bytes;
        loop {
            match rest {
                [b'.', b'/', r @ ..] | [b'.', b'.', b'/', r @ ..] => rest = r,
                [b'.'] | [b'.', b'.'] => return text.len(),
                [b'.', b'\\'] | [b'.', b'.', b'\\'] if special => return text.len(),
                [b'.', b'?' | b'#', ..] if !OVERRIDE => return text.len() - rest.len() + 1,
                [b'.', b'.', b'?' | b'#', ..] if !OVERRIDE => return text.len() - rest.len() + 2,
                _ => break,
            }
        }
        start = text.len() - rest.len();
    }
    #[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
    if (3..64).contains(&(bytes.len() - start))
        && url.scheme_type() != SchemeType::File
        && (special || bytes.len() - start >= 4)
    {
        return start + append_short_path(url, &text[start..], special, OVERRIDE);
    }
    loop {
        let mut i = scan::path_delimiter(bytes, start, special);
        if i != start {
            url.serialization.push_str(&text[start..i]);
        }
        match bytes.get(i) {
            Some(b'?' | b'#') if OVERRIDE => {
                percent_encoding::append_percent_encoded_byte(&mut url.serialization, bytes[i]);
                i += 1;
            }
            None | Some(b'?' | b'#') => {
                // In file URLs normalize a Windows drive letter in the first
                // surviving segment. It may have been exposed by a double dot.
                if url.scheme_type() == SchemeType::File {
                    let path_start = url.components.path_start as usize;
                    if let [b'/', drive, b'|', rest @ ..] = &url.serialization.as_bytes()[path_start..]
                        && drive.is_ascii_alphabetic()
                        && (rest.is_empty() || rest[0] == b'/')
                    {
                        url.serialization.replace_range(path_start + 2..path_start + 3, ":");
                    }
                }
                return i;
            }
            Some(b'\\') => {
                url.serialization.push(if special { '/' } else { '\\' });
                i += 1;
            }
            Some(b'.' | b'%') => {
                let Some((length, double)) = scan::dot_segment(&bytes[i..], special) else {
                    url.serialization.push(bytes[i] as char);
                    start = i + 1;
                    continue;
                };
                // In a setter a '?' or '#' belongs to the segment itself,
                // so a dot immediately before it is part of an ordinary name.
                if OVERRIDE && matches!(bytes.get(i + length), Some(b'?' | b'#')) {
                    url.serialization.push_str(&text[i..i + length]);
                    start = i + length;
                    continue;
                }
                i += length;
                if bytes.get(i) == Some(&b'/') || (special && bytes.get(i) == Some(&b'\\')) {
                    i += 1;
                }
                if double {
                    // Fold consecutive parent segments into one reverse search.
                    let mut parents = 1;
                    while matches!(&bytes[i..], [b'.', b'.', b'/', ..]) {
                        i += 3;
                        parents += 1;
                    }
                    shorten_urls_path(url, parents);
                }
            }
            Some(_) => {
                // All UTF-8 bytes of a non-ASCII scalar are escaped, so resume at an ASCII boundary.
                i = percent_encoding::append_escaped_run(&mut url.serialization, bytes, i, PercentEncodeSet::Path);
            }
        }
        start = i;
    }
}

impl Parser {
    #[inline(always)]
    pub(super) fn append_final_component(self, url: &mut Url, tail: &str, resume: State) {
        if tail.len() > 32 || !(resume == State::Fragment || (resume == State::Query && self.encoding == UTF_8)) {
            return self.append_tail::<false>(url, tail, resume);
        }
        #[cfg(feature = "debug-validation-errors")]
        self.validate_tail::<false>(tail, resume, url.is_special());
        let mut tail = tail;
        if tail.len() >= 16 {
            let delimiters = if resume == State::Query {
                &scan::QUERY
            } else {
                &scan::FRAGMENT
            };
            let prefix = delimiters.find_short(tail.as_bytes());
            if prefix >= 8 {
                url.serialization.push_str(&tail[..prefix]);
                if prefix == tail.len() {
                    return;
                }
                tail = &tail[prefix..];
            }
        }
        if tail.len() < 16 && (resume == State::Fragment || !tail.as_bytes().contains(&b'#')) {
            let set = if resume == State::Fragment {
                PercentEncodeSet::Fragment
            } else if url.is_special() {
                PercentEncodeSet::SpecialQuery
            } else {
                PercentEncodeSet::Query
            };
            return percent_encoding::percent_encode_str_into(tail, set, false, &mut url.serialization);
        }
        // Each entry contains up to three bytes and the number of bytes
        // to commit. The following write overwrites the unused bytes.
        const FRAGMENT: &[[u8; 4]; 256] = &PercentEncodeSet::Fragment.short_table();
        const QUERY: &[[u8; 4]; 256] = &PercentEncodeSet::Query.short_table();
        const SPECIAL: &[[u8; 4]; 256] = &PercentEncodeSet::SpecialQuery.short_table();
        let mut buffer = [0; 128];
        let mut written = 0;
        let mut query = resume == State::Query;
        let mut table = if !query {
            FRAGMENT
        } else if url.is_special() {
            SPECIAL
        } else {
            QUERY
        };
        for byte in tail.bytes() {
            if query && byte == b'#' {
                url.components.fragment_start = (url.serialization.len() + written) as u32;
                query = false;
                table = FRAGMENT;
            }
            let entry = &table[usize::from(byte)];
            buffer[written..written + 4].copy_from_slice(entry);
            written += usize::from(entry[3]);
        }
        url.serialization.push_str(input::scratch_str(&buffer, written));
    }
    // The path, opaque path, query, and fragment states. Change the delimiter set at '?' and '#', without splitting or copying the input.
    pub(super) fn append_tail<const OVERRIDE: bool>(self, url: &mut Url, text: &str, mut state: State) {
        #[cfg(feature = "debug-validation-errors")]
        self.validate_tail::<OVERRIDE>(text, state, url.is_special());
        let bytes = text.as_bytes();
        let mut i = 0;
        if state == State::Path {
            i = append_path::<OVERRIDE>(url, text);
            match bytes.get(i) {
                Some(b'?') => {
                    url.set_query_to_empty();
                    state = State::Query;
                }
                Some(b'#') => {
                    url.set_fragment_to_empty();
                    state = State::Fragment;
                }
                _ => return,
            }
            i += 1;
        }
        let special = url.is_special();
        while i < bytes.len() {
            // A non-UTF-8 output encoding only applies to special, non-WebSocket
            // queries. Clean ASCII input is unchanged in every supported encoding.
            if state == State::Query
                && self.encoding != UTF_8
                && special
                && !matches!(url.scheme_type(), SchemeType::Ws | SchemeType::Wss)
            {
                let query = &text[i..];
                let end = if OVERRIDE {
                    query.len()
                } else {
                    memchr::memchr(b'#', query.as_bytes()).unwrap_or(query.len())
                };
                percent_encode_after_encoding_into(
                    self.encoding,
                    query[..end].into(),
                    PercentEncodeSet::SpecialQuery,
                    false,
                    &mut url.serialization,
                );
                if end == query.len() {
                    return;
                }
                url.set_fragment_to_empty();
                state = State::Fragment;
                i += end + 1;
                continue;
            }
            let delimiters = match state {
                State::OpaquePath => &OPAQUE_PATH,
                State::Query => &QUERY,
                State::Fragment => &FRAGMENT,
                _ => unreachable!(),
            };
            let end = i + delimiters.find(&bytes[i..]);
            if end != i {
                url.serialization.push_str(&text[i..end]);
            }
            i = end;
            let Some(&byte) = bytes.get(i) else { break };
            // A space is escaped only when immediately followed by the
            // opaque path's query or fragment delimiter.
            if state == State::OpaquePath && matches!(byte, b'?' | b'#') && i != 0 && bytes[i - 1] == b' ' {
                url.serialization.pop();
                url.serialization.push_str("%20");
            }
            i += 1;
            match byte {
                b'?' if state == State::OpaquePath => {
                    url.set_query_to_empty();
                    state = State::Query;
                }
                b'#' if !OVERRIDE || state == State::OpaquePath => {
                    url.set_fragment_to_empty();
                    state = State::Fragment;
                }
                b'\'' if state == State::Query && !special => url.serialization.push('\''),
                _ => {
                    let set = match state {
                        State::OpaquePath => PercentEncodeSet::C0Control,
                        State::Fragment => PercentEncodeSet::Fragment,
                        _ if special => PercentEncodeSet::SpecialQuery,
                        _ => PercentEncodeSet::Query,
                    };
                    i = percent_encoding::append_escaped_run(&mut url.serialization, bytes, i - 1, set);
                }
            }
        }
    }
}

impl Parser {
    #[inline(always)]
    pub(super) fn scan_suffix(self, input: &[u8], start: usize, components: &mut UrlComponents) -> Option<()> {
        let i = if components.has_opaque_path {
            let i = OPAQUE_PATH.find(input);
            if i > 0 && input[i - 1] == b' ' {
                return None;
            }
            i
        } else {
            scan_path(input, 0, components.scheme_type.is_special())
        };
        #[cfg(not(feature = "debug-validation-errors"))]
        match input.get(i) {
            None => return Some(()),
            Some(b'?') if i + 1 == input.len() => {
                components.query_start = super::delimiter_offset(start, i)?;
                return Some(());
            }
            Some(b'#') if i + 1 == input.len() => {
                components.fragment_start = super::delimiter_offset(start, i)?;
                return Some(());
            }
            Some(b'?' | b'#') => (),
            _ => return None,
        }
        self.scan_query_and_fragment(input, i, start, components)
    }

    #[inline(never)]
    pub(super) fn scan_query_and_fragment(
        self,
        input: &[u8],
        mut i: usize,
        start: usize,
        components: &mut UrlComponents,
    ) -> Option<()> {
        if input.get(i) == Some(&b'?') {
            components.query_start = super::delimiter_offset(start, i)?;
            i += 1;
            let query = &input[i..];
            i += if query.len() < 8 {
                QUERY.find_scalar(query)
            } else {
                QUERY.find(query)
            };
            if input.get(i) == Some(&b'\'') && !components.scheme_type.is_special() {
                i += PercentEncodeSet::Query.delimiters().find(&input[i..]);
            }
        }
        if input.get(i) == Some(&b'#') {
            components.fragment_start = super::delimiter_offset(start, i)?;
            i += 1;
            if i < input.len() {
                i += FRAGMENT.find(&input[i..]);
            }
        }
        #[cfg(feature = "debug-validation-errors")]
        if i == input.len() {
            let state = if components.has_opaque_path {
                State::OpaquePath
            } else {
                State::Path
            };
            self.validate_tail::<false>(
                str::from_utf8(input).unwrap(),
                state,
                components.scheme_type.is_special(),
            );
        }
        (i == input.len()).then_some(())
    }

    // https://url.spec.whatwg.org/#path-start-state
    pub(super) fn finish_url<'a>(self, mut url: Url, suffix: &str) -> Option<ParsedUrl<'a>> {
        // A changed authority may be followed by a path or query that
        // we have already scanned. Resume at the last known delimiter.
        if url.components.fragment_start != URL_OFFSET_NONE || url.components.query_start != URL_OFFSET_NONE {
            let (marker, state) = if url.components.fragment_start != URL_OFFSET_NONE {
                (url.components.fragment_start, State::Fragment)
            } else {
                (url.components.query_start, State::Query)
            };
            let (prefix, tail) = suffix.split_at(marker as usize + 1 - url.serialization.len());
            url.serialization.push_str(prefix);
            self.append_final_component(&mut url, tail, state);
            return (!exceeds_maximum_length(&url)).then(|| owned(url));
        }
        let special = url.is_special();
        let suffix = if special {
            #[cfg(feature = "debug-validation-errors")]
            if suffix.starts_with('\\') {
                self.error(State::PathStart, suffix, "invalid-reverse-solidus");
            }
            strip_slash(suffix)
        } else {
            suffix
        };
        if suffix.is_empty() {
            if special {
                url.serialization.push('/');
            }
        } else {
            let (state, tail) = if url.has_opaque_path() {
                (State::OpaquePath, suffix)
            } else if let Some(input) = suffix.strip_prefix('?') {
                if special {
                    url.serialization.push('/');
                }
                url.set_query_to_empty();
                (State::Query, input)
            } else if let Some(input) = suffix.strip_prefix('#') {
                if special {
                    url.serialization.push('/');
                }
                url.set_fragment_to_empty();
                (State::Fragment, input)
            } else if special {
                (State::Path, suffix)
            } else {
                (State::Path, suffix.strip_prefix('/').unwrap_or(suffix))
            };
            self.append_final_component(&mut url, tail, state);
        }
        if url.host_kind() == HostKind::Null && !url.has_opaque_path() {
            url.update_empty_first_segment_marker();
        }
        if exceeds_maximum_length(&url) {
            return None;
        }
        Some(owned(url))
    }
    // The prefix and its component boundaries are already known. Normalize only the suffix.
    pub(super) fn normalize<'a>(
        self,
        prefix: &str,
        rest: &str,
        components: UrlComponents,
        state: State,
    ) -> Option<ParsedUrl<'a>> {
        // When the path was already clean, continue from the last delimiter
        // we located. This can avoid scanning a long path and query again for
        // a single escape in the fragment.
        let start = prefix.len() + usize::from(state != State::OpaquePath);
        let (unchanged, resume) = if components.fragment_start != URL_OFFSET_NONE && state != State::Fragment {
            (components.fragment_start as usize + 1 - start, State::Fragment)
        } else if components.query_start != URL_OFFSET_NONE && matches!(state, State::Path | State::OpaquePath) {
            (components.query_start as usize + 1 - start, State::Query)
        } else {
            (0, state)
        };
        let (clean, tail) = rest.split_at(unchanged);
        let may_need_marker = state == State::Path && components.host_kind == HostKind::Null;
        let marker_space = if may_need_marker { 2 } else { 0 };
        let extra = scan::escape_growth(tail.as_bytes()) + marker_space;
        let mut url = Url {
            serialization: String::with_capacity(start + rest.len() + extra),
            components,
            blob_url_entry: None,
        };
        url.serialization.push_str(prefix);
        if unchanged != 0 {
            match state {
                State::Path => url.serialization.push('/'),
                State::Query => url.serialization.push('?'),
                _ => (),
            }
            url.serialization.push_str(clean);
        } else {
            match state {
                State::Query => url.set_query_to_empty(),
                State::Fragment => url.set_fragment_to_empty(),
                _ => (),
            }
        }
        self.append_final_component(&mut url, tail, resume);
        if may_need_marker {
            url.update_empty_first_segment_marker();
        }
        if url.serialization.len() > URL_OFFSET_NONE as usize {
            return None;
        }
        Some(ParsedUrl {
            serialization: Cow::Owned(url.serialization),
            components: url.components,
            blob_url_entry: (),
        })
    }
}
