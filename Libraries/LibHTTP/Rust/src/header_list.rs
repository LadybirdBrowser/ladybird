/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::sync::{Arc, OnceLock};

use ak::parse_ascii_digits;

use crate::header::{
    Header, convert_header_names_to_a_sorted_lowercase_set, extract_header_values, get_decode_and_split_header_value,
};
use crate::http::{is_header_value, normalize_header_value};

// https://fetch.spec.whatwg.org/#extract-header-list-values
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExtractedHeaderListValues {
    Null,
    Values(Vec<Vec<u8>>),
    Failure,
}

// https://fetch.spec.whatwg.org/#header-list-extract-a-length
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtractedLength {
    Null,
    Length(u64),
    Failure,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContentRangeValues {
    pub first_byte_pos: u64,
    pub last_byte_pos: u64,
    pub complete_length: Option<u64>,
}

// https://wicg.github.io/background-fetch/#single-byte-content-range
fn parse_single_byte_content_range_as_values(string: &[u8]) -> Option<ContentRangeValues> {
    // "bytes=" first-byte-pos "-" last-byte-pos "/" complete-length

    // AD-HOC: The spec wants an '=', but the RFC mentioned in the spec requires a space.
    //         https://github.com/WICG/background-fetch/issues/154
    let rest = string.strip_prefix(b"bytes ")?;

    // first-byte-pos = 1*DIGIT
    let (first_byte_pos, rest) = rest.split_at(rest.iter().position(|&byte| byte == b'-')?);
    let first_byte_pos = parse_ascii_digits::<u64>(first_byte_pos, 10)?;

    // last-byte-pos  = 1*DIGIT
    let rest = &rest[1..];
    let (last_byte_pos, rest) = rest.split_at(rest.iter().position(|&byte| byte == b'/')?);
    let last_byte_pos = parse_ascii_digits::<u64>(last_byte_pos, 10)?;

    // complete-length = ( 1*DIGIT / "*" )
    let complete_length = match &rest[1..] {
        b"*" => None,
        complete_length => Some(parse_ascii_digits::<u64>(complete_length, 10)?),
    };

    // https://httpwg.org/specs/rfc9110.html#field.content-range
    // A Content-Range field value is invalid if it contains a range-resp that has a last-pos value less than its
    // first-pos value, or a complete-length value less than or equal to its last-pos value.
    if last_byte_pos < first_byte_pos || complete_length.is_some_and(|complete_length| complete_length <= last_byte_pos)
    {
        return None;
    }

    Some(ContentRangeValues {
        first_byte_pos,
        last_byte_pos,
        complete_length,
    })
}

/// What can be asked of a header list without changing it, whoever holds its headers.
pub trait HeaderListView {
    /// The name and value of each header, in order.
    fn header_pairs(&self) -> impl Iterator<Item = (&[u8], &[u8])>;

    /// The values of the headers whose name is a byte-case-insensitive match for `name`, in order.
    fn values_of<'a>(&'a self, name: &'a [u8]) -> impl Iterator<Item = &'a [u8]> {
        self.header_pairs()
            .filter(move |(header_name, _)| header_name.eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
    }

    // https://fetch.spec.whatwg.org/#header-list-contains
    fn contains(&self, name: &[u8]) -> bool {
        // A header list list contains a header name name if list contains a header whose name is a byte-case-insensitive
        // match for name.
        self.values_of(name).next().is_some()
    }

    // https://fetch.spec.whatwg.org/#concept-header-list-get
    fn get(&self, name: &[u8]) -> Option<Vec<u8>> {
        // 1. If list does not contain name, then return null.
        // 2. Return the values of all headers in list whose name is a byte-case-insensitive match for name, separated from
        //    each other by 0x2C 0x20, in order.
        let mut values = self.values_of(name);
        let mut result = values.next()?.to_vec();
        for value in values {
            result.extend_from_slice(b", ");
            result.extend_from_slice(value);
        }
        Some(result)
    }

    // https://fetch.spec.whatwg.org/#concept-header-list-get-decode-split
    fn get_decode_and_split(&self, name: &[u8]) -> Option<Vec<String>> {
        // 1. Let value be the result of getting name from list.
        // 2. If value is null, then return null.
        let value = self.get(name)?;

        // 3. Return the result of getting, decoding, and splitting value.
        Some(get_decode_and_split_header_value(&value))
    }

    // https://fetch.spec.whatwg.org/#concept-header-list-sort-and-combine
    fn sort_and_combine(&self) -> Vec<Header> {
        // 1. Let headers be an empty list of headers with the key being the name and value the value.
        let mut headers = Vec::new();

        // 2. Let names be the result of convert header names to a sorted-lowercase set with all the names of the headers
        //    in list.
        let names = convert_header_names_to_a_sorted_lowercase_set(self.header_pairs().map(|(name, _)| name));

        // 3. For each name of names:
        for name in names {
            // 1. If name is `set-cookie`, then:
            if name == b"set-cookie" {
                // 1. Let values be a list of all values of headers in list whose name is a byte-case-insensitive match for
                //    name, in order.
                // 2. For each value of values:
                //     1. Append (name, value) to headers.
                headers.extend(self.values_of(&name).map(|value| Header::new(name.clone(), value)));
            }
            // 2. Otherwise:
            else {
                // 1. Let value be the result of getting name from list.
                // 2. Assert: value is not null.
                let value = self.get(&name).expect("the list has a header of each of its names");

                // 3. Append (name, value) to headers.
                headers.push(Header { name, value });
            }
        }

        // 4. Return headers.
        headers
    }

    // https://fetch.spec.whatwg.org/#extract-header-list-values
    fn extract_header_list_values(&self, name: &[u8]) -> ExtractedHeaderListValues {
        // 1. If list does not contain name, then return null.
        if !self.contains(name) {
            return ExtractedHeaderListValues::Null;
        }

        // FIXME: 2. If the ABNF for name allows a single header and list contains more than one, then return failure.
        // NOTE: If different error handling is needed, extract the desired header first.

        // 3. Let values be an empty list.
        let mut values = Vec::new();

        // 4. For each header header list contains whose name is name:
        for (header_name, value) in self.header_pairs() {
            if !header_name.eq_ignore_ascii_case(name) {
                continue;
            }

            // 1. Let extract be the result of extracting header values from header.
            // 2. If extract is failure, then return failure.
            let Some(extract) = extract_header_values(header_name, value) else {
                return ExtractedHeaderListValues::Failure;
            };

            // 3. Append each value in extract, in order, to values.
            values.extend(extract);
        }

        // 5. Return values.
        ExtractedHeaderListValues::Values(values)
    }

    // https://fetch.spec.whatwg.org/#header-list-extract-a-length
    fn extract_length(&self) -> ExtractedLength {
        // 1. Let values be the result of getting, decoding, and splitting `Content-Length` from headers.
        // 2. If values is null, then return null.
        let Some(values) = self.get_decode_and_split(b"Content-Length") else {
            return ExtractedLength::Null;
        };

        // 3. Let candidateValue be null.
        let mut candidate_value: Option<&str> = None;

        // 4. For each value of values:
        for value in &values {
            match candidate_value {
                // 1. If candidateValue is null, then set candidateValue to value.
                None => candidate_value = Some(value),
                // 2. Otherwise, if value is not candidateValue, return failure.
                Some(candidate_value) if candidate_value != value => return ExtractedLength::Failure,
                Some(_) => {}
            }
        }

        // 5. If candidateValue is the empty string or has a code point that is not an ASCII digit, then return null.
        // 6. Return candidateValue, interpreted as decimal number.
        // FIXME: This returns null if the number does not fit into a u64, is this correct?
        candidate_value
            .and_then(|candidate_value| parse_ascii_digits::<u64>(candidate_value.as_bytes(), 10))
            .map_or(ExtractedLength::Null, ExtractedLength::Length)
    }

    // https://wicg.github.io/background-fetch/#extract-content-range-values
    fn extract_content_range_values(&self) -> Option<ContentRangeValues> {
        // 1. If response’s header list does not contain `Content-Range`, then return failure.
        // 2. Let contentRangeValue be the value of the first header whose name is a byte-case-insensitive match for
        //    `Content-Range` in response’s header list.
        let content_range_value = self.values_of(b"Content-Range").next()?;

        // 3. If parsing contentRangeValue per single byte content-range fails, then return failure.
        // 4. Let firstBytePos be the portion of contentRangeValue named first-byte-pos when parsed as single byte
        //    content-range, parsed as an integer.
        // 5. Let lastBytePos be the portion of contentRangeValue named last-byte-pos when parsed as single byte
        //    content-range, parsed as an integer.
        // 6. Let completeLength be the portion of contentRangeValue named complete-length when parsed as single byte
        //    content-range.
        // 7. If completeLength is "*", then set completeLength to null, otherwise set completeLength to completeLength
        //    parsed as an integer.
        // 8. Return firstBytePos, lastBytePos, and completeLength.
        // NB: The variables above are converted to integers as part of the single byte content-range parsing algorithm.
        parse_single_byte_content_range_as_values(content_range_value)
    }

    /// The name of each header as first spelled, without the names that only differ from an earlier one by ASCII case.
    fn unique_names(&self) -> Vec<Vec<u8>> {
        let mut names: Vec<&[u8]> = Vec::new();
        for (name, _) in self.header_pairs() {
            if !names.iter().any(|seen| seen.eq_ignore_ascii_case(name)) {
                names.push(name);
            }
        }
        names.into_iter().map(<[u8]>::to_vec).collect()
    }
}

// https://fetch.spec.whatwg.org/#concept-header-list
#[derive(Clone, Debug, Default, Eq)]
pub struct HeaderList {
    headers: Vec<Header>,
    revision: OnceLock<Arc<()>>,
}

pub struct HeaderListRevision(Arc<()>);

impl PartialEq for HeaderList {
    fn eq(&self, other: &Self) -> bool {
        self.headers == other.headers
    }
}

impl HeaderListView for HeaderList {
    fn header_pairs(&self) -> impl Iterator<Item = (&[u8], &[u8])> {
        self.headers
            .iter()
            .map(|header| (header.name.as_slice(), header.value.as_slice()))
    }
}

impl From<Vec<Header>> for HeaderList {
    fn from(headers: Vec<Header>) -> Self {
        Self {
            headers,
            ..Self::default()
        }
    }
}

impl HeaderList {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn headers(&self) -> &[Header] {
        &self.headers
    }

    pub fn revision(&self) -> HeaderListRevision {
        HeaderListRevision(self.revision.get_or_init(Arc::default).clone())
    }

    pub fn is_current(&self, revision: &HeaderListRevision) -> bool {
        self.revision
            .get()
            .is_some_and(|current| Arc::ptr_eq(current, &revision.0))
    }

    fn headers_mut(&mut self) -> &mut Vec<Header> {
        self.revision.take();
        &mut self.headers
    }

    pub fn into_headers(self) -> Vec<Header> {
        self.headers
    }

    pub fn is_empty(&self) -> bool {
        self.headers.is_empty()
    }

    pub fn clear(&mut self) {
        self.headers_mut().clear();
    }

    fn position(&self, name: &[u8]) -> Option<usize> {
        self.headers
            .iter()
            .position(|header| header.name.eq_ignore_ascii_case(name))
    }

    // https://fetch.spec.whatwg.org/#concept-header-list-append
    pub fn append(&mut self, mut header: Header) {
        // 1. If list contains name, then set name to the first such header’s name.
        // NOTE: This reuses the casing of the name of the header already in list, if any. If there are multiple matched
        //       headers their names will all be identical.
        if let Some(position) = self.position(&header.name) {
            header.name.clone_from(&self.headers[position].name);
        }

        // 2. Append (name, value) to list.
        self.headers_mut().push(header);
    }

    /// Appends a header whose name the caller has spelled as the headers of that name in the list are.
    pub fn append_with_normalized_name(&mut self, header: Header) {
        self.headers_mut().push(header);
    }

    // https://fetch.spec.whatwg.org/#concept-header-list-delete
    pub fn delete(&mut self, name: &[u8]) {
        // To delete a header name name from a header list list, remove all headers whose name is a byte-case-insensitive
        // match for name from list.
        self.headers_mut()
            .retain(|header| !header.name.eq_ignore_ascii_case(name));
    }

    pub fn delete_all_matching(&mut self, mut predicate: impl FnMut(&Header) -> bool) {
        self.headers_mut().retain(|header| !predicate(header));
    }

    // https://fetch.spec.whatwg.org/#concept-header-list-set
    pub fn set(&mut self, header: Header) {
        // 1. If list contains name, then set the value of the first such header to value and remove the others.
        if let Some(position) = self.position(&header.name) {
            let headers = self.headers_mut();
            headers[position].value = header.value;
            let mut index = 0;
            headers.retain(|existing_header| {
                let is_later_header = index > position;
                index += 1;
                !(is_later_header && existing_header.name.eq_ignore_ascii_case(&header.name))
            });
        }
        // 2. Otherwise, append header (name, value) to list.
        else {
            self.headers_mut().push(header);
        }
    }

    // https://fetch.spec.whatwg.org/#concept-header-list-combine
    pub fn combine(&mut self, header: Header) {
        // 1. If list contains name, then set the value of the first such header to its value, followed by 0x2C 0x20,
        //    followed by value.
        if let Some(position) = self.position(&header.name) {
            let value = &mut self.headers_mut()[position].value;
            value.extend_from_slice(b", ");
            value.extend_from_slice(&header.value);
        }
        // 2. Otherwise, append (name, value) to list.
        else {
            self.headers_mut().push(header);
        }
    }

    /// The list with each value that is not a header value normalized.
    pub fn with_normalized_values(&self) -> std::borrow::Cow<'_, HeaderList> {
        if self.headers.iter().all(|header| is_header_value(&header.value)) {
            return std::borrow::Cow::Borrowed(self);
        }
        std::borrow::Cow::Owned(
            self.headers
                .iter()
                .map(|header| Header::new(header.name.clone(), normalize_header_value(&header.value)))
                .collect::<Vec<_>>()
                .into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(headers: &[(&str, &str)]) -> HeaderList {
        headers
            .iter()
            .map(|(name, value)| Header::new(*name, *value))
            .collect::<Vec<_>>()
            .into()
    }

    #[test]
    fn mutations_invalidate_the_revision_of_only_the_changed_list() {
        let original = list(&[("a", "1")]);
        let revision = original.revision();
        assert_eq!(original, list(&[("a", "1")]));
        for change in [
            |headers: &mut HeaderList| headers.append(Header::new("b", "2")),
            |headers: &mut HeaderList| headers.append_with_normalized_name(Header::new("b", "2")),
            |headers: &mut HeaderList| headers.set(Header::new("a", "2")),
            |headers: &mut HeaderList| headers.combine(Header::new("a", "2")),
            |headers: &mut HeaderList| headers.delete(b"a"),
            |headers: &mut HeaderList| headers.delete_all_matching(|_| true),
            |headers: &mut HeaderList| headers.clear(),
        ] {
            let mut headers = original.clone();
            assert!(headers.is_current(&revision));
            change(&mut headers);
            assert!(!headers.is_current(&revision));
            assert!(original.is_current(&revision));
        }
    }

    #[test]
    fn get_joins_the_values_of_a_name() {
        let headers = list(&[("Accept", "a"), ("X-Other", "x"), ("accept", "b")]);
        assert!(headers.contains(b"ACCEPT"));
        assert_eq!(headers.get(b"ACCEPT"), Some(b"a, b".to_vec()));
        assert_eq!(headers.get(b"Missing"), None);
        assert_eq!(
            headers.get_decode_and_split(b"accept"),
            Some(vec!["a".to_owned(), "b".to_owned()])
        );
        assert_eq!(headers.unique_names(), [b"Accept".to_vec(), b"X-Other".to_vec()]);
    }

    #[test]
    fn append_reuses_the_spelling_of_the_name() {
        let mut headers = list(&[("Accept", "a")]);
        headers.append(Header::new("ACCEPT", "b"));
        headers.append(Header::new("New", "c"));
        assert_eq!(headers, list(&[("Accept", "a"), ("Accept", "b"), ("New", "c")]));
    }

    #[test]
    fn set_keeps_the_first_header_of_the_name() {
        let mut headers = list(&[("X", "0"), ("A", "1"), ("B", "2"), ("a", "3"), ("A", "4")]);
        headers.set(Header::new("a", "5"));
        assert_eq!(headers, list(&[("X", "0"), ("A", "5"), ("B", "2")]));
        headers.set(Header::new("C", "6"));
        assert_eq!(headers, list(&[("X", "0"), ("A", "5"), ("B", "2"), ("C", "6")]));
    }

    #[test]
    fn combine_and_delete() {
        let mut headers = list(&[("A", "1"), ("B", "2"), ("a", "3")]);
        headers.combine(Header::new("a", "4"));
        headers.combine(Header::new("C", "5"));
        assert_eq!(headers, list(&[("A", "1, 4"), ("B", "2"), ("a", "3"), ("C", "5")]));
        headers.delete(b"A");
        assert_eq!(headers, list(&[("B", "2"), ("C", "5")]));
    }

    #[test]
    fn sort_and_combine_keeps_each_set_cookie() {
        let headers = list(&[
            ("Set-Cookie", "a=1"),
            ("B", "2"),
            ("a", "1"),
            ("set-cookie", "b=2"),
            ("b", "3"),
        ]);
        assert_eq!(
            headers.sort_and_combine(),
            list(&[("a", "1"), ("b", "2, 3"), ("set-cookie", "a=1"), ("set-cookie", "b=2")]).into_headers()
        );
    }

    #[test]
    fn extracts_header_list_values() {
        let headers = list(&[
            ("Access-Control-Allow-Headers", "a, b"),
            ("access-control-allow-headers", "c"),
            ("Accept-Ranges", "no no"),
        ]);
        assert_eq!(
            headers.extract_header_list_values(b"Access-Control-Allow-Headers"),
            ExtractedHeaderListValues::Values(vec![b"a".to_vec(), b"b".to_vec(), b"c".to_vec()])
        );
        assert_eq!(
            headers.extract_header_list_values(b"Accept-Ranges"),
            ExtractedHeaderListValues::Failure
        );
        assert_eq!(
            headers.extract_header_list_values(b"Missing"),
            ExtractedHeaderListValues::Null
        );
    }

    #[test]
    fn extracts_a_length() {
        let length = |headers: &[(&str, &str)]| list(headers).extract_length();
        assert_eq!(length(&[]), ExtractedLength::Null);
        assert_eq!(length(&[("Content-Length", "42")]), ExtractedLength::Length(42));
        assert_eq!(length(&[("Content-Length", "42, 42")]), ExtractedLength::Length(42));
        assert_eq!(
            length(&[("Content-Length", "42"), ("content-length", "42")]),
            ExtractedLength::Length(42)
        );
        assert_eq!(length(&[("Content-Length", "42, 43")]), ExtractedLength::Failure);
        assert_eq!(length(&[("Content-Length", "")]), ExtractedLength::Null);
        assert_eq!(length(&[("Content-Length", "+42")]), ExtractedLength::Null);
        assert_eq!(length(&[("Content-Length", "4 2")]), ExtractedLength::Null);
        assert_eq!(
            length(&[("Content-Length", "99999999999999999999")]),
            ExtractedLength::Null
        );
    }

    #[test]
    fn extracts_content_range_values() {
        let range = |value: &str| list(&[("Content-Range", value)]).extract_content_range_values();
        assert_eq!(
            range("bytes 0-9/100"),
            Some(ContentRangeValues {
                first_byte_pos: 0,
                last_byte_pos: 9,
                complete_length: Some(100)
            })
        );
        assert_eq!(
            range("bytes 5-6/*"),
            Some(ContentRangeValues {
                first_byte_pos: 5,
                last_byte_pos: 6,
                complete_length: None
            })
        );
        for invalid in [
            "bytes=0-9/100",
            "bytes 0-9",
            "bytes -9/100",
            "bytes 0-9/100 ",
            "bytes 0-9/",
            "items 0-9/1",
            "bytes 9-0/100",
            "bytes 0-9/9",
        ] {
            assert_eq!(range(invalid), None, "{invalid}");
        }
        assert_eq!(list(&[]).extract_content_range_values(), None);

        let first_of_two = list(&[("Content-Range", "bytes 0-9/100"), ("Content-Range", "bytes 10-19/100")]);
        assert_eq!(
            first_of_two
                .extract_content_range_values()
                .map(|values| values.last_byte_pos),
            Some(9)
        );
    }

    #[test]
    fn normalizes_values() {
        let headers = list(&[("A", " 1 "), ("B", "2")]);
        assert_eq!(*headers.with_normalized_values(), list(&[("A", "1"), ("B", "2")]));
        let headers = list(&[("A", "1")]);
        assert!(matches!(
            headers.with_normalized_values(),
            std::borrow::Cow::Borrowed(_)
        ));
    }
}
