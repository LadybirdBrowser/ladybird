/*
 * Copyright (c) 2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use std::ops::Range;

use super::BlobUrlEntry;
use super::UrlInput;
use super::percent_encoding::PercentEncodeSet;
use super::percent_encoding::PercentEncoder;
use super::scheme::SchemeType;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    SchemeStart,
    Scheme,
    NoScheme,
    SpecialRelativeOrAuthority,
    PathOrAuthority,
    Relative,
    RelativeSlash,
    SpecialAuthoritySlashes,
    SpecialAuthorityIgnoreSlashes,
    Authority,
    Host,
    Hostname,
    Port,
    File,
    FileSlash,
    FileHost,
    PathStart,
    Path,
    OpaquePath,
    Query,
    Fragment,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExcludeFragment {
    No,
    Yes,
}

// https://url.spec.whatwg.org/#concept-host
// A host is a domain, an IP address, an opaque host, or an empty host. Typically a host serves as a network address,
// but it is sometimes used as opaque identifier in URLs where a network address is not necessary.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum HostKind {
    #[default]
    Null,
    Domain,
    Ipv4,
    Ipv6,
    Opaque,
}

pub const URL_OFFSET_NONE: u32 = u32::MAX;

// Offsets into a URL's serialization, which is laid out as:
// scheme ":" ["//" [username [":" password] "@"] host [":" port]] ["/."] path ["?" query] ["#" fragment]
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct UrlComponents {
    pub scheme_end: u32,
    pub username_end: u32,
    pub host_start: u32,
    pub host_end: u32,
    pub path_start: u32,
    pub query_start: u32,
    pub fragment_start: u32,
    pub port: u16,
    pub has_port: bool,
    pub host_kind: HostKind,
    pub scheme_type: SchemeType,
    pub has_opaque_path: bool,
}

impl Default for UrlComponents {
    fn default() -> Self {
        Self {
            scheme_end: 0,
            username_end: 0,
            host_start: 0,
            host_end: 0,
            path_start: 0,
            query_start: URL_OFFSET_NONE,
            fragment_start: URL_OFFSET_NONE,
            port: 0,
            has_port: false,
            host_kind: HostKind::Null,
            scheme_type: SchemeType::NotSpecial,
            has_opaque_path: false,
        }
    }
}

/// The parts of a URL exposed by the URL interface. Ranges include punctuation as
/// specified by the corresponding getters, e.g. the colon at the end of protocol.
#[derive(Clone, Copy)]
pub enum UrlPart {
    Protocol,
    Username,
    Password,
    Host,
    Hostname,
    Port,
    Pathname,
    Search,
    Hash,
}

impl UrlComponents {
    // All parts are slices of the ASCII serialization, whether stored in a Rust
    // string or in the one-byte storage of an AK string.
    #[inline(always)]
    fn part_range(&self, part: UrlPart, length: usize) -> Option<Range<usize>> {
        let end = length as u32;
        let range = match part {
            UrlPart::Protocol => 0..self.scheme_end + 1,
            UrlPart::Username if self.username_end > self.scheme_end + 3 => self.scheme_end + 3..self.username_end,
            UrlPart::Password if self.username_end + 1 < self.host_start => self.username_end + 1..self.host_start - 1,
            UrlPart::Host if self.host_kind != HostKind::Null => self.host_start..self.path_start,
            UrlPart::Hostname if self.host_kind != HostKind::Null => self.host_start..self.host_end,
            UrlPart::Pathname => {
                let end = (self.query_start.min(self.fragment_start) as usize).min(length);
                return Some(self.path_start as usize..end);
            }
            UrlPart::Port if self.has_port => self.host_end + 1..self.path_start,
            UrlPart::Search if self.query_start < self.fragment_start.min(end).saturating_sub(1) => {
                self.query_start..self.fragment_start.min(end)
            }
            UrlPart::Hash if self.fragment_start < end.saturating_sub(1) => self.fragment_start..end,
            _ => return None,
        };
        Some(range.start as usize..range.end as usize)
    }

    #[inline(always)]
    pub(super) fn part_bytes<'a>(&self, part: UrlPart, bytes: &'a [u8]) -> &'a [u8] {
        self.part_range(part, bytes.len()).map_or(&[], |range| &bytes[range])
    }

    fn query_start(&self) -> Option<u32> {
        (self.query_start != URL_OFFSET_NONE).then_some(self.query_start)
    }

    fn set_query_start(&mut self, query_start: Option<u32>) {
        self.query_start = query_start.unwrap_or(URL_OFFSET_NONE);
    }

    fn fragment_start(&self) -> Option<u32> {
        (self.fragment_start != URL_OFFSET_NONE).then_some(self.fragment_start)
    }

    fn set_fragment_start(&mut self, fragment_start: Option<u32>) {
        self.fragment_start = fragment_start.unwrap_or(URL_OFFSET_NONE);
    }
}

#[derive(Clone, Copy)]
enum Offset {
    SchemeEnd,
    UsernameEnd,
    HostStart,
    HostEnd,
    PathStart,
    QueryStart,
    FragmentStart,
}

// https://url.spec.whatwg.org/#url-representation
// A URL is a struct that represents a universal identifier.
// To disambiguate from a valid URL string it can also be referred to as a URL record.
#[derive(Clone, Copy, Debug, Default)]
pub struct Url<Serialization = String, BlobUrlEntrySlot = Option<BlobUrlEntry>> {
    pub(crate) serialization: Serialization,
    pub(crate) components: UrlComponents,

    // https://url.spec.whatwg.org/#concept-url-blob-entry
    // A URL also has an associated blob URL entry that is either null or a blob URL entry. It is initially null.
    pub(crate) blob_url_entry: BlobUrlEntrySlot,
}

pub type UrlRef<'a> = Url<&'a str, ()>;

/// A parsed URL that can borrow the original input when it is already canonical.
pub type ParsedUrl<'a> = Url<Cow<'a, str>, ()>;

impl ParsedUrl<'_> {
    /// Whether the serialization is the entire unchanged input.
    pub fn borrows_input(&self) -> bool {
        matches!(self.serialization, Cow::Borrowed(_))
    }

    #[inline]
    pub fn into_owned(self) -> Url {
        Url {
            serialization: self.serialization.into_owned(),
            components: self.components,
            blob_url_entry: None,
        }
    }
}

impl<Serialization: PartialEq, BlobUrlEntrySlot> PartialEq for Url<Serialization, BlobUrlEntrySlot> {
    fn eq(&self, other: &Self) -> bool {
        self.serialization == other.serialization && self.components == other.components
    }
}

impl<Serialization: Eq, BlobUrlEntrySlot> Eq for Url<Serialization, BlobUrlEntrySlot> {}

impl<Serialization: Hash, BlobUrlEntrySlot> Hash for Url<Serialization, BlobUrlEntrySlot> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.serialization.hash(state);
        self.components.hash(state);
    }
}

impl<Serialization: AsRef<str>, BlobUrlEntrySlot> Url<Serialization, BlobUrlEntrySlot> {
    fn slice(&self, start: u32, end: u32) -> &str {
        &self.as_str()[start as usize..end as usize]
    }

    // An absent query or fragment has offset URL_OFFSET_NONE. When the
    // requested end is absent we only need to slice at the start.
    #[inline(always)]
    fn slice_until(&self, start: u32, end: u32) -> &str {
        let text = self.as_str();
        let start = start as usize;
        let end = end as usize;
        if end >= text.len() {
            &text[start..]
        } else {
            &text[start..end]
        }
    }

    pub(crate) fn end_offset(&self) -> u32 {
        self.as_str().len() as u32
    }

    pub fn as_str(&self) -> &str {
        self.serialization.as_ref()
    }

    pub fn as_url_ref(&self) -> UrlRef<'_> {
        Url {
            serialization: self.as_str(),
            components: self.components,
            blob_url_entry: (),
        }
    }

    pub fn components(&self) -> UrlComponents {
        self.components
    }

    // https://url.spec.whatwg.org/#concept-url-serializer
    pub fn serialize(&self, exclude_fragment: ExcludeFragment) -> &str {
        match exclude_fragment {
            ExcludeFragment::No => self.as_str(),
            ExcludeFragment::Yes => self.slice_until(0, self.components.fragment_start),
        }
    }

    /// Borrow the ASCII serialization for byte-oriented callers.
    pub fn serialize_bytes(&self, exclude_fragment: ExcludeFragment) -> &[u8] {
        let bytes = self.as_str().as_bytes();
        match exclude_fragment {
            ExcludeFragment::No => bytes,
            ExcludeFragment::Yes => &bytes[..bytes.len().min(self.components.fragment_start as usize)],
        }
    }

    /// Borrow a serialized URL component with the punctuation used by the URL interface.
    #[inline(always)]
    pub fn part(&self, part: UrlPart) -> &[u8] {
        let bytes = self.as_str().as_bytes();
        self.components.part_bytes(part, bytes)
    }

    // https://url.spec.whatwg.org/#url-rendering
    // NOTE: This does e.g. not display credentials.
    // FIXME: Parts of the URL other than the host should have their sequences of percent-encoded bytes replaced with code points
    //        resulting from percent-decoding those sequences converted to bytes, unless that renders those sequences invisible.
    pub fn serialize_for_display(&self) -> Cow<'_, str> {
        self.serialize_without_credentials(self.end_offset())
    }

    #[inline]
    pub(crate) fn serialize_without_credentials(&self, end: u32) -> Cow<'_, str> {
        if !self.includes_credentials() {
            return Cow::Borrowed(self.slice(0, end));
        }
        let before_credentials = self.slice(0, self.components.scheme_end + 3);
        let after_credentials = self.slice(self.components.host_start, end);
        Cow::Owned([before_credentials, after_credentials].concat())
    }

    pub fn scheme(&self) -> &str {
        self.slice(0, self.components.scheme_end)
    }

    #[inline(always)]
    fn part_str(&self, part: UrlPart) -> Option<&str> {
        let text = self.as_str();
        self.components.part_range(part, text.len()).map(|range| &text[range])
    }

    pub fn scheme_type(&self) -> SchemeType {
        self.components.scheme_type
    }

    // https://url.spec.whatwg.org/#is-special
    pub fn is_special(&self) -> bool {
        self.components.scheme_type.is_special()
    }

    pub fn username(&self) -> &str {
        self.part_str(UrlPart::Username).unwrap_or_default()
    }

    pub fn password(&self) -> &str {
        self.part_str(UrlPart::Password).unwrap_or_default()
    }

    // https://url.spec.whatwg.org/#include-credentials
    pub fn includes_credentials(&self) -> bool {
        self.components.host_kind != HostKind::Null && self.components.host_start > self.components.scheme_end + 3
    }

    // https://url.spec.whatwg.org/#cannot-have-a-username-password-port
    pub fn cannot_have_a_username_or_password_or_port(&self) -> bool {
        // A URL cannot have a username/password/port if its host is null or the empty string, or its scheme is "file".
        self.components.host_kind == HostKind::Null
            || self.components.host_start == self.components.host_end
            || self.components.scheme_type == SchemeType::File
    }

    pub fn host_kind(&self) -> HostKind {
        self.components.host_kind
    }

    // https://url.spec.whatwg.org/#concept-host-serializer
    pub fn serialized_host(&self) -> Option<&str> {
        self.part_str(UrlPart::Hostname)
    }

    // https://url.spec.whatwg.org/#empty-host
    pub fn has_empty_host(&self) -> bool {
        self.components.host_kind != HostKind::Null && self.components.host_start == self.components.host_end
    }

    pub fn port(&self) -> Option<u16> {
        self.components.has_port.then_some(self.components.port)
    }

    // https://url.spec.whatwg.org/#url-opaque-path
    pub fn has_opaque_path(&self) -> bool {
        self.components.has_opaque_path
    }

    // https://url.spec.whatwg.org/#url-path-serializer
    #[inline(always)]
    pub fn serialize_path(&self) -> &str {
        self.slice_until(
            self.components.path_start,
            self.components.query_start.min(self.components.fragment_start),
        )
    }

    pub fn path_segments(&self) -> impl Iterator<Item = &str> + Clone {
        let path = self.serialize_path();
        let (opaque_path, segments) = if self.components.has_opaque_path {
            (Some(path), None)
        } else {
            (None, path.strip_prefix('/').map(|segments| segments.split('/')))
        };
        opaque_path.into_iter().chain(segments.into_iter().flatten())
    }

    pub fn path_segment_count(&self) -> usize {
        if self.components.has_opaque_path {
            return 1;
        }
        self.serialize_path().bytes().filter(|byte| *byte == b'/').count()
    }

    pub fn query(&self) -> Option<&str> {
        let query_start = self.components.query_start()?;
        Some(self.slice_until(query_start + 1, self.components.fragment_start))
    }

    pub fn fragment(&self) -> Option<&str> {
        let fragment_start = self.components.fragment_start()?;
        Some(&self.as_str()[fragment_start as usize + 1..])
    }

    fn path_end(&self) -> u32 {
        self.components
            .query_start
            .min(self.components.fragment_start)
            .min(self.end_offset())
    }
}

impl<'a> From<&'a Url> for UrlRef<'a> {
    fn from(url: &'a Url) -> Self {
        url.as_url_ref()
    }
}

impl From<UrlRef<'_>> for Url {
    fn from(url: UrlRef<'_>) -> Self {
        Url {
            serialization: url.serialization.to_owned(),
            components: url.components,
            blob_url_entry: None,
        }
    }
}

impl Url {
    /// The URL without its blob URL entry, which may only be read on the thread of the entry.
    pub fn into_url_without_blob_url_entry(self) -> Url<String, ()> {
        Url {
            serialization: self.serialization,
            components: self.components,
            blob_url_entry: (),
        }
    }
}

impl From<Url> for String {
    fn from(url: Url) -> Self {
        url.serialization
    }
}

impl<Slot> Url<String, Slot> {
    #[inline]
    fn shift_offsets(&mut self, from: Offset, delta: isize) {
        if delta == 0 {
            return;
        }
        let components = &mut self.components;
        let offsets = [
            &mut components.scheme_end,
            &mut components.username_end,
            &mut components.host_start,
            &mut components.host_end,
            &mut components.path_start,
        ];
        // Only the query and fragment can be absent. The other fields always
        // point into the serialization, even when the host is null.
        let delta = delta as u32;
        for offset in offsets.into_iter().skip(from as usize) {
            *offset = offset.wrapping_add(delta);
        }
        if !matches!(from, Offset::FragmentStart) && components.query_start != URL_OFFSET_NONE {
            components.query_start = components.query_start.wrapping_add(delta);
        }
        if components.fragment_start != URL_OFFSET_NONE {
            components.fragment_start = components.fragment_start.wrapping_add(delta);
        }
    }

    #[inline]
    fn replace_range(&mut self, range: Range<u32>, replacement: &str, shift_from: Offset) {
        let delta = replacement.len() as isize - (range.end - range.start) as isize;
        self.serialization
            .replace_range(range.start as usize..range.end as usize, replacement);
        self.shift_offsets(shift_from, delta);
    }

    pub fn set_scheme(&mut self, scheme: &str) {
        self.replace_range(0..self.components.scheme_end, scheme, Offset::SchemeEnd);
        self.components.scheme_type = SchemeType::from_scheme(scheme);
    }

    // Insert the component and its delimiters with one move of the remainder of
    // the URL. Most hosts, credentials and queries fit on the stack.
    #[inline]
    fn replace_delimited(&mut self, range: Range<u32>, from: Offset, prefix: &str, text: &str, suffix: &str) {
        if prefix.is_empty() && suffix.is_empty() {
            return self.replace_range(range, text, from);
        }
        let len = prefix.len() + text.len() + suffix.len();
        let mut buffer = arrayvec::ArrayString::<128>::new();
        if len <= buffer.capacity() {
            buffer.push_str(prefix);
            buffer.push_str(text);
            buffer.push_str(suffix);
            self.replace_range(range, &buffer, from);
        } else {
            self.replace_range(range, &[prefix, text, suffix].concat(), from);
        }
    }

    // Each credential can be changed independently. Include delimiters in
    // the replacement only when adding or removing them.
    #[inline]
    fn replace_credential(&mut self, range: Range<u32>, from: Offset, input: UrlInput<'_>, prefix: &str, suffix: &str) {
        if let UrlInput::Utf8(text) = input
            && super::scan::USERINFO.find(text.as_bytes()) == text.len()
        {
            return self.replace_delimited(range, from, prefix, text, suffix);
        }
        self.replace_encoded_credential(range, from, input, prefix, suffix);
    }

    #[inline(never)]
    fn replace_encoded_credential(
        &mut self,
        range: Range<u32>,
        from: Offset,
        input: UrlInput<'_>,
        prefix: &str,
        suffix: &str,
    ) {
        const USERINFO: [[u8; 4]; 256] = PercentEncodeSet::Userinfo.short_table();
        let mut encoded = PercentEncoder::<131>::new(PercentEncodeSet::Userinfo, &USERINFO);
        for b in prefix.bytes() {
            encoded.separator(b);
        }
        encoded.field(input);
        for b in suffix.bytes() {
            encoded.separator(b);
        }
        encoded.finish_with(|text| self.replace_range(range, &text, from));
    }

    // https://url.spec.whatwg.org/#set-the-username
    pub fn set_username<'a>(&mut self, username: impl Into<UrlInput<'a>>) {
        let username = username.into();
        if self.components.host_kind == HostKind::Null {
            assert!(username.is_empty());
            return;
        }
        let start = self.components.scheme_end + 3;
        let end = self.components.username_end;
        let host = self.components.host_start;
        if end + 1 < host || (start < host && !username.is_empty()) {
            self.replace_credential(start..end, Offset::UsernameEnd, username, "", "");
        } else if username.is_empty() {
            self.replace_range(start..host, "", Offset::HostStart);
            self.components.username_end = start;
        } else {
            self.replace_credential(start..host, Offset::HostStart, username, "", "@");
            self.components.username_end = self.components.host_start - 1;
        }
    }

    // https://url.spec.whatwg.org/#set-the-password
    pub fn set_password<'a>(&mut self, password: impl Into<UrlInput<'a>>) {
        let password = password.into();
        if self.components.host_kind == HostKind::Null {
            assert!(password.is_empty());
            return;
        }
        let end = self.components.username_end;
        let host = self.components.host_start;
        if end + 1 < host {
            if password.is_empty() {
                let keep_at_sign = end > self.components.scheme_end + 3;
                self.replace_range(end..host - u32::from(keep_at_sign), "", Offset::HostStart);
            } else {
                self.replace_credential(end + 1..host - 1, Offset::HostStart, password, "", "");
            }
        } else if !password.is_empty() {
            self.replace_credential(end..host, Offset::HostStart, password, ":", "@");
        }
    }

    // Sets url's host to an already serialized host of the given kind.
    pub fn set_host(&mut self, kind: HostKind, host: &str) {
        assert!(kind != HostKind::Null);

        if self.components.host_kind == HostKind::Null {
            let authority_start = self.components.scheme_end + 1;
            self.replace_delimited(authority_start..authority_start, Offset::UsernameEnd, "//", host, "");
            self.components.username_end = authority_start + 2;
            self.components.host_start = authority_start + 2;
            self.components.host_end = authority_start + 2 + host.len() as u32;
            self.components.host_kind = kind;
            self.update_empty_first_segment_marker();
        } else {
            self.replace_range(
                self.components.host_start..self.components.host_end,
                host,
                Offset::HostEnd,
            );
            self.components.host_kind = kind;
        }
    }

    pub(crate) fn set_host_to_null(&mut self) {
        let authority_start = self.components.scheme_end + 1;
        self.replace_range(authority_start..self.components.path_start, "", Offset::PathStart);
        self.components.username_end = authority_start;
        self.components.host_start = authority_start;
        self.components.host_end = authority_start;
        self.components.host_kind = HostKind::Null;
        self.components.port = 0;
        self.components.has_port = false;
        self.update_empty_first_segment_marker();
    }

    pub fn set_port(&mut self, port: Option<u16>) {
        if self.port() == port {
            return;
        }
        // NB: A URL without a host has no port in its serialization, so it can only have a null port.
        if self.components.host_kind == HostKind::Null {
            assert!(port.is_none());
            return;
        }

        let mut buffer = [0; 6];
        let serialized_port = port.map_or("", |port| super::serialize::serialize_port(port, &mut buffer));
        self.replace_range(
            self.components.host_end..self.components.path_start,
            serialized_port,
            Offset::PathStart,
        );
        self.components.port = port.unwrap_or(0);
        self.components.has_port = port.is_some();
    }

    // Sets url's path to a list of already percent-encoded URL path segments.
    pub fn set_path<'a>(&mut self, segments: impl IntoIterator<Item = &'a str>) {
        let mut path = String::new();
        for segment in segments {
            path.push('/');
            path.push_str(segment);
        }
        self.replace_path(&path, false);
    }

    // Sets url's path to an already percent-encoded opaque path.
    pub fn set_opaque_path(&mut self, path: &str) {
        self.replace_path(path, true);
    }

    fn replace_path(&mut self, path: &str, has_opaque_path: bool) {
        let path_end = self.path_end();
        self.replace_range(self.components.path_start..path_end, path, Offset::QueryStart);
        self.components.has_opaque_path = has_opaque_path;
        self.update_empty_first_segment_marker();
    }

    // Sets url's query to an already percent-encoded query, or null.
    pub fn set_query(&mut self, query: Option<&str>) {
        let end = self.components.fragment_start().unwrap_or(self.end_offset());
        match (self.components.query_start(), query) {
            (Some(start), Some(query)) => self.replace_range(start + 1..end, query, Offset::FragmentStart),
            (Some(start), None) => {
                self.replace_range(start..end, "", Offset::FragmentStart);
                self.components.set_query_start(None);
            }
            (None, Some(query)) if self.components.fragment_start().is_none() => {
                self.serialization.reserve(1 + query.len());
                self.set_query_to_empty();
                self.serialization.push_str(query);
            }
            (None, Some(query)) => {
                self.replace_delimited(end..end, Offset::FragmentStart, "?", query, "");
                self.components.set_query_start(Some(end));
            }
            (None, None) => (),
        }
    }

    // Sets url's fragment to an already percent-encoded fragment, or null.
    pub fn set_fragment(&mut self, fragment: Option<&str>) {
        let fragment_start = self.components.fragment_start().unwrap_or(self.end_offset());
        self.serialization.truncate(fragment_start as usize);
        self.components.set_fragment_start(None);
        if let Some(fragment) = fragment {
            self.serialization.reserve(1 + fragment.len());
            self.set_fragment_to_empty();
            self.serialization.push_str(fragment);
        }
    }

    // https://url.spec.whatwg.org/#concept-url-serializer
    // 3. If url’s host is null, url does not have an opaque path, url’s path’s size is greater than 1, and url’s path[0]
    //    is the empty string, then append U+002F (/) followed by U+002E (.) to output.
    // NB: A path whose size is greater than 1 and whose path[0] is the empty string serializes as starting with "//".
    pub(crate) fn update_empty_first_segment_marker(&mut self) {
        let components = self.components;
        let bytes = self.as_str().as_bytes();
        let start = components.path_start as usize;
        let has_marker = components.host_end != components.path_start
            && bytes.get(components.host_end as usize..start) == Some(b"/.");
        // A query or fragment starts with a delimiter, never a slash.
        // Checking the first two path bytes does not require the path end.
        let needs_marker =
            components.host_kind == HostKind::Null && !components.has_opaque_path && bytes[start..].starts_with(b"//");

        if has_marker && !needs_marker {
            self.replace_range(components.host_end..components.path_start, "", Offset::PathStart);
        } else if !has_marker && needs_marker {
            self.replace_range(components.path_start..components.path_start, "/.", Offset::PathStart);
        }
    }

    // NB: The following append to a URL whose serialization ends with the component being parsed. The offsets of all
    //     later components are kept at the end, so that the setters above can also be used while parsing.

    pub(crate) fn append_scheme(&mut self, scheme: &str) {
        self.serialization.push_str(scheme);
        self.finish_scheme();
    }

    pub(crate) fn finish_scheme(&mut self) {
        self.components.scheme_end = self.end_offset();
        self.components.scheme_type = SchemeType::from_scheme(&self.serialization);
        self.serialization.push(':');
        self.components.username_end = self.end_offset();
        self.components.host_start = self.end_offset();
        self.components.host_end = self.end_offset();
        self.components.path_start = self.end_offset();
    }

    pub(crate) fn append_authority_start(&mut self) {
        self.serialization.push_str("//");
        self.components.username_end = self.end_offset();
        self.start_host();
        self.components.host_kind = HostKind::Domain;
    }

    pub(crate) fn start_host(&mut self) {
        self.components.host_start = self.end_offset();
        self.components.host_end = self.end_offset();
        self.components.path_start = self.end_offset();
    }

    pub(crate) fn start_path(&mut self) {
        self.components.path_start = self.end_offset();
    }

    pub(crate) fn start_opaque_path(&mut self) {
        self.start_path();
        self.components.has_opaque_path = true;
    }

    pub(crate) fn set_query_to_empty(&mut self) {
        self.components.set_query_start(Some(self.end_offset()));
        self.serialization.push('?');
    }

    pub(crate) fn set_fragment_to_empty(&mut self) {
        self.components.set_fragment_start(Some(self.end_offset()));
        self.serialization.push('#');
    }

    pub(crate) fn copy_credentials_host_and_port_from(&mut self, base_url: UrlRef<'_>) {
        if base_url.host_kind() == HostKind::Null {
            return;
        }

        let base_components = base_url.components;
        assert_eq!(self.components.scheme_end, base_components.scheme_end);
        self.serialization
            .push_str(base_url.slice(base_components.scheme_end + 1, base_components.path_start));
        self.components.username_end = base_components.username_end;
        self.components.host_start = base_components.host_start;
        self.components.host_end = base_components.host_end;
        self.components.path_start = base_components.path_start;
        self.components.host_kind = base_components.host_kind;
        self.components.port = base_components.port;
        self.components.has_port = base_components.has_port;
    }

    pub(crate) fn copy_host_from(&mut self, base_url: UrlRef<'_>) {
        match base_url.serialized_host() {
            Some(host) => self.set_host(base_url.host_kind(), host),
            None => self.set_host_to_null(),
        }
    }

    pub(crate) fn copy_path_from(&mut self, base_url: UrlRef<'_>) {
        self.serialization.push_str(base_url.serialize_path());
    }

    pub(crate) fn copy_query_from(&mut self, base_url: UrlRef<'_>) {
        if let Some(query) = base_url.query() {
            self.set_query_to_empty();
            self.serialization.push_str(query);
        }
    }

    #[inline]
    pub(super) fn write_path_text(&mut self, text: &str, replace: bool) {
        let slash =
            !text.starts_with('/') && (self.is_special() || !text.is_empty() || self.host_kind() == HostKind::Null);
        let end = self.path_end();
        let start = if replace { self.components.path_start } else { end };
        self.replace_delimited(start..end, Offset::QueryStart, if slash { "/" } else { "" }, text, "");
        if self.host_kind() == HostKind::Null {
            self.update_empty_first_segment_marker();
        }
    }

    pub(super) fn append_query_text(&mut self, text: &str) {
        if self.components.query_start().is_none() {
            self.set_query(Some(text));
        } else if let Some(end) = self.components.fragment_start() {
            self.replace_range(end..end, text, Offset::FragmentStart);
        } else {
            self.serialization.push_str(text);
        }
    }

    // Only the components after the one being parsed must be saved. If both
    // are present they already occupy one contiguous range.
    pub(super) fn detach_tail(&mut self, include_query: bool) -> Option<DetachedTail> {
        let fragment = self.components.fragment_start().unwrap_or(self.end_offset());
        let start = if include_query { self.path_end() } else { fragment };
        if start == self.end_offset() {
            return None;
        }
        self.components.set_fragment_start(None);
        if include_query {
            self.components.set_query_start(None);
        }
        Some(DetachedTail {
            text: self.serialization.split_off(start as usize),
            query_length: (fragment - start) as usize,
        })
    }

    // The opaque path state may have already replaced a query or fragment.
    pub(super) fn reattach(&mut self, tail: DetachedTail) {
        let (query, fragment) = tail.text.split_at(tail.query_length);
        if !query.is_empty() && self.components.query_start().is_none() {
            let start = self.components.fragment_start().unwrap_or(self.end_offset());
            self.replace_range(start..start, query, Offset::FragmentStart);
            self.components.set_query_start(Some(start));
        }
        if !fragment.is_empty() && self.components.fragment_start().is_none() {
            self.components.set_fragment_start(Some(self.end_offset()));
            self.serialization.push_str(fragment);
        }
    }
}

#[cfg(debug_assertions)]
impl<Serialization: AsRef<str> + std::fmt::Debug, Slot: std::fmt::Debug> Url<Serialization, Slot> {
    pub(crate) fn verify_invariants(&self) {
        let components = self.components;
        let bytes = self.as_str().as_bytes();
        let invariant = |holds: bool, description: &str| assert!(holds, "{description}: {self:?}");

        invariant(
            bytes.get(components.scheme_end as usize) == Some(&b':'),
            "scheme ends with ':'",
        );
        invariant(
            components.scheme_type == SchemeType::from_scheme(self.scheme()),
            "scheme type matches scheme",
        );

        let between_host_and_path = self.slice(components.host_end, components.path_start);
        if components.host_kind == HostKind::Null {
            invariant(
                components.username_end == components.scheme_end + 1
                    && components.host_start == components.username_end
                    && components.host_end == components.host_start,
                "null host has no authority",
            );
            invariant(!components.has_port, "null host has no port");
        } else {
            invariant(
                &bytes[components.scheme_end as usize + 1..components.scheme_end as usize + 3] == b"//",
                "host follows '//'",
            );
            invariant(
                components.scheme_end + 3 <= components.username_end
                    && components.username_end <= components.host_start
                    && components.host_start <= components.host_end
                    && components.host_end <= components.path_start,
                "authority offsets are ordered",
            );
            invariant(
                !self.includes_credentials() || bytes[components.host_start as usize - 1] == b'@',
                "credentials end with '@'",
            );
            let serialized_port = self.port().map(|port| format!(":{port}")).unwrap_or_default();
            invariant(between_host_and_path == serialized_port, "port follows host");
        }

        invariant(
            components.path_start <= self.path_end() && self.path_end() <= self.end_offset(),
            "path is in bounds",
        );
        if let Some(query_start) = components.query_start() {
            invariant(bytes[query_start as usize] == b'?', "query starts with '?'");
        }
        if let Some(fragment_start) = components.fragment_start() {
            invariant(bytes[fragment_start as usize] == b'#', "fragment starts with '#'");
            invariant(
                components
                    .query_start()
                    .is_none_or(|query_start| query_start < fragment_start),
                "query precedes fragment",
            );
        }

        let needs_marker = components.host_kind == HostKind::Null
            && !components.has_opaque_path
            && self.serialize_path().starts_with("//");
        invariant(
            (between_host_and_path == "/.") == needs_marker,
            "empty first segment marker is present exactly when needed",
        );
    }
}

pub(crate) struct DetachedTail {
    text: String,
    query_length: usize,
}

impl Url {
    // https://url.spec.whatwg.org/#concept-url-blob-entry
    pub fn blob_url_entry(&self) -> Option<&BlobUrlEntry> {
        self.blob_url_entry.as_ref()
    }

    pub fn set_blob_url_entry(&mut self, entry: Option<BlobUrlEntry>) {
        self.blob_url_entry = entry;
    }
}
