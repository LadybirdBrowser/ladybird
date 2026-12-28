/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Resolve path, query and fragment references against an existing URL.

use std::borrow::Cow;

use super::{InputBuffer, Parser, path_has_drive_letter, starts_with_windows_drive_letter};
use crate::url::scan::{self, FRAGMENT, QUERY};
use crate::url::{HostKind, ParsedUrl, SchemeType, State, URL_OFFSET_NONE, UrlComponents, UrlRef};

#[inline]
fn skip_dot_segments(mut rest: &str) -> (&str, usize) {
    let mut parents = 0;
    loop {
        match rest.as_bytes() {
            [b'.', b'.', b'/', ..] => {
                parents += 1;
                rest = &rest[3..];
            }
            [b'.', b'/', ..] => rest = &rest[2..],
            _ => return (rest, parents),
        }
    }
}

impl Parser {
    #[inline]
    fn root_components(base: &UrlRef<'_>) -> UrlComponents {
        let mut components = base.components();
        if components.host_kind == HostKind::Null {
            components.path_start = components.host_end;
        }
        components.query_start = URL_OFFSET_NONE;
        components.fragment_start = URL_OFFSET_NONE;
        components
    }

    // A root-relative reference can inherit the entire authority in one copy.
    pub(super) fn rooted<'a>(self, text: &str, base: &UrlRef<'_>) -> Option<ParsedUrl<'a>> {
        #[cfg(feature = "debug-validation-errors")]
        if text.starts_with('\\') {
            self.error(
                if base.scheme_type() == SchemeType::File {
                    State::File
                } else {
                    State::Relative
                },
                text,
                "invalid-reverse-solidus",
            );
        }
        let rest = &text.as_bytes()[1..];
        match rest.first() {
            Some(b'/') => return self.network_path(text, base),
            Some(b'\\') if base.is_special() => {
                #[cfg(feature = "debug-validation-errors")]
                self.error(
                    if base.scheme_type() == SchemeType::File {
                        State::FileSlash
                    } else {
                        State::RelativeSlash
                    },
                    &text[1..],
                    "invalid-reverse-solidus",
                );
                return self.network_path(text, base);
            }
            Some(b'\t' | b'\r' | b'\n') => {
                let mut buffer = InputBuffer::new();
                let clean = self.clean_suffix(&text[1..], &mut buffer);
                if clean.starts_with('/') || (base.is_special() && clean.starts_with('\\')) {
                    return self.network_authority(&clean[1..], base);
                }
                if base.scheme_type() == SchemeType::File {
                    return self.resolve_path(&clean, base, true);
                }
                let components = Self::root_components(base);
                return self.normalize(
                    &base.as_str()[..components.path_start as usize],
                    &clean,
                    components,
                    State::Path,
                );
            }
            _ => (),
        }
        if base.scheme_type() == SchemeType::File || text.starts_with('\\') {
            return self.resolve_path(&text[1..], base, true);
        }
        let mut components = Self::root_components(base);
        let end = components.path_start as usize;
        if end > URL_OFFSET_NONE as usize - text.len() {
            return None;
        }
        let prefix = &base.as_str()[..end];
        if self.scan_suffix(rest, end + 1, &mut components).is_some() {
            let mut out = String::with_capacity(end + text.len());
            out.push_str(prefix);
            out.push_str(text);
            return Some(ParsedUrl {
                serialization: Cow::Owned(out),
                components,
                blob_url_entry: (),
            });
        }
        let mut buffer = InputBuffer::new();
        let tail = self.clean_suffix(&text[1..], &mut buffer);
        self.normalize(prefix, &tail, components, State::Path)
    }

    // https://url.spec.whatwg.org/#relative-state
    // https://url.spec.whatwg.org/#relative-slash-state
    pub(super) fn relative<'a>(self, text: &str, base: &UrlRef<'_>) -> Option<ParsedUrl<'a>> {
        if base.has_opaque_path() && !text.starts_with('#') {
            return None;
        }
        if matches!(text.as_bytes().first(), None | Some(b'?' | b'#')) {
            return self.inherit_path(text, base);
        }
        if text.starts_with('/') || (base.is_special() && text.starts_with('\\')) {
            return self.rooted(text, base);
        }
        #[cfg(feature = "debug-validation-errors")]
        if base.scheme_type() == SchemeType::File && starts_with_windows_drive_letter(text) {
            self.error(State::File, text, "file-invalid-Windows-drive-letter");
        }
        self.resolve_path(text, base, false)
    }

    // A network-path reference inherits only the base scheme. Its first
    // two slashes survive preprocessing, so it never needs to restart at
    // scheme start after removing tabs and newlines from the authority.
    fn network_path<'a>(self, text: &str, base: &UrlRef<'_>) -> Option<ParsedUrl<'a>> {
        self.network_authority(&self.clean_suffix(&text[2..], &mut InputBuffer::new()), base)
    }

    fn network_authority<'a>(self, authority: &str, base: &UrlRef<'_>) -> Option<ParsedUrl<'a>> {
        let end = base.components.scheme_end as usize;
        let prefix = if base.host_kind() == HostKind::Null {
            &base.as_str()[..end + 1]
        } else {
            &base.as_str()[..end + 3]
        };
        self.authority_with_prefix(authority, base.scheme_type(), prefix, end)
    }

    // A query or fragment reference inherits the prefix up to the replaced separator.
    pub(super) fn inherit_path<'a>(self, text: &str, base: &UrlRef<'_>) -> Option<ParsedUrl<'a>> {
        let mut components = base.components();
        let mut end = base.as_str().len().min(components.fragment_start as usize);
        components.fragment_start = URL_OFFSET_NONE;
        let bytes = text.as_bytes();
        if let Some(marker) = bytes.first() {
            let tail = &bytes[1..];
            let state = if *marker == b'?' { State::Query } else { State::Fragment };
            let clean = if state == State::Query {
                end = end.min(components.query_start as usize);
                components.query_start = end as u32;
                let position = QUERY.find(tail);
                if tail.get(position) == Some(&b'#') {
                    components.fragment_start = (end + position + 1) as u32;
                    FRAGMENT.find(&tail[position + 1..]) == tail.len() - position - 1
                } else {
                    position == tail.len()
                }
            } else {
                components.fragment_start = end as u32;
                FRAGMENT.find(tail) == tail.len()
            };
            #[cfg(feature = "debug-validation-errors")]
            if clean {
                self.validate_tail::<false>(&text[1..], state, base.is_special());
            }
            if !clean {
                let mut buffer = InputBuffer::new();
                let tail = self.clean_suffix(&text[1..], &mut buffer);
                return self.normalize(&base.as_str()[..end], &tail, components, state);
            }
        }
        let len = end.checked_add(text.len())?;
        if len > URL_OFFSET_NONE as usize {
            return None;
        }
        let mut output = String::with_capacity(len);
        output.push_str(&base.as_str()[..end]);
        output.push_str(text);
        Some(ParsedUrl {
            serialization: Cow::Owned(output),
            components,
            blob_url_entry: (),
        })
    }

    // Inherit a contiguous prefix. For a relative path, shorten the base path by
    // choosing the position of its last slash, without copying and then truncating.
    pub(super) fn resolve_path<'a>(self, text: &str, base: &UrlRef<'_>, absolute: bool) -> Option<ParsedUrl<'a>> {
        let mut components = base.components();
        components.query_start = URL_OFFSET_NONE;
        components.fragment_start = URL_OFFSET_NONE;
        let file = base.scheme_type() == SchemeType::File;
        let mut rest = text;
        let drive = file && starts_with_windows_drive_letter(rest);
        // Leading dot segments only affect the length of the inherited prefix.
        // Count them before copying the prefix or reserving any path bytes.
        let parents;
        (rest, parents) = skip_dot_segments(rest);
        let inherited = if absolute || drive {
            // https://url.spec.whatwg.org/#file-slash-state
            if file && !drive && path_has_drive_letter(base.serialize_path()) {
                3
            } else {
                0
            }
        } else {
            let path = base.serialize_path();
            let inherited = scan::directory_end(path.as_bytes(), parents);
            if file && inherited == 0 && path_has_drive_letter(path) {
                3
            } else {
                inherited
            }
        };
        if inherited == 0 && base.host_kind() == HostKind::Null {
            // The "/." marker before a path beginning with "//" is not part of the authority.
            components.path_start = components.host_end;
        }
        let prefix_end = components.path_start as usize + inherited;
        let prefix = &base.as_str()[..prefix_end];
        let len = (prefix_end + 1).checked_add(rest.len())?;
        if len > URL_OFFSET_NONE as usize {
            return None;
        }
        if inherited == 0 && file && rest.as_bytes().get(1) == Some(&b'|')
            || !rest.is_empty()
                && self
                    .scan_suffix(rest.as_bytes(), prefix_end + 1, &mut components)
                    .is_none()
        {
            let mut buffer = InputBuffer::new();
            let tail = self.clean_suffix(rest, &mut buffer);
            if file
                && !drive
                && tail.len() != rest.len()
                && rest.len() == text.len()
                && starts_with_windows_drive_letter(&tail)
            {
                components.query_start = URL_OFFSET_NONE;
                components.fragment_start = URL_OFFSET_NONE;
                return self.normalize(
                    &base.as_str()[..components.path_start as usize],
                    &tail,
                    components,
                    State::Path,
                );
            }
            return self.normalize(prefix, &tail, components, State::Path);
        }
        let mut serialization;
        if inherited == 0 && components.host_kind == HostKind::Null && rest.starts_with('/') {
            // A path starting with two slashes needs a disambiguating "/.".
            if len > URL_OFFSET_NONE as usize - 2 {
                return None;
            }
            components.path_start += 2;
            if components.query_start != URL_OFFSET_NONE {
                components.query_start += 2;
            }
            if components.fragment_start != URL_OFFSET_NONE {
                components.fragment_start += 2;
            }
            serialization = String::with_capacity(len + 2);
            serialization.push_str(prefix);
            serialization.push_str("/./");
        } else if base.as_str().as_bytes().get(prefix_end) == Some(&b'/') {
            serialization = String::with_capacity(len);
            serialization.push_str(&base.as_str()[..=prefix_end]);
        } else {
            serialization = String::with_capacity(len);
            serialization.push_str(prefix);
            serialization.push('/');
        }
        serialization.push_str(rest);
        Some(ParsedUrl {
            serialization: Cow::Owned(serialization),
            components,
            blob_url_entry: (),
        })
    }
}
