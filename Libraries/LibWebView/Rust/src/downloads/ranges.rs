/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How a download is split into parts that are requested at once, and what the responses must say for that.

use libhttp_rust::header_list::{ExtractedLength, HeaderListView};

/// A download is only split if it has at least this size.
const MINIMUM_SIZE_TO_SPLIT: u64 = 8 * 1024 * 1024;
/// The size that each part of a split download has at least.
pub const MINIMUM_SEGMENT_SIZE: u64 = 2 * 1024 * 1024;

fn trim(value: &str) -> &str {
    value.trim_matches([' ', '\n', '\t', '\x0b', '\x0c', '\r'])
}

/// What tells two versions of a file apart.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RangeValidator {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

impl RangeValidator {
    pub fn of(headers: &impl HeaderListView) -> Self {
        let value = |name| {
            let value = String::from_utf8_lossy(&headers.get(name)?).into_owned();
            Some(trim(&value).to_owned()).filter(|value| !value.is_empty())
        };
        Self {
            // Weak entity tags must not be used as an `If-Range` validator, as they may compare equal across
            // representations whose bytes differ. See RFC 9110 section 13.1.5.
            etag: value(b"ETag").filter(|etag| !etag.starts_with("W/")),
            last_modified: value(b"Last-Modified"),
        }
    }

    /// The value of the `If-Range` header that asks for the same version of the file.
    pub fn strongest(&self) -> Option<&str> {
        self.etag.as_deref().or(self.last_modified.as_deref())
    }

    fn matches(&self, fresh: &Self) -> bool {
        // Compare by the strongest validator both responses carry.
        if self.etag.is_some() && fresh.etag.is_some() {
            return self.etag == fresh.etag;
        }
        if self.last_modified.is_some() && fresh.last_modified.is_some() {
            return self.last_modified == fresh.last_modified;
        }
        true
    }
}

pub fn total_size(headers: &impl HeaderListView) -> Option<u64> {
    match headers.extract_length() {
        ExtractedLength::Length(length) => Some(length),
        ExtractedLength::Null | ExtractedLength::Failure => None,
    }
}

/// Whether the parts of the file can be requested, after a successful response that came from the network.
pub fn supports_ranges(headers: &impl HeaderListView) -> bool {
    let tokens_match = |name, expected: &str| {
        let value = headers.get(name)?;
        let value = String::from_utf8_lossy(&value);
        let tokens = value.split(',').filter(|token| !token.is_empty());
        Some(
            tokens
                .map(|token| trim(token).eq_ignore_ascii_case(expected))
                .collect::<Vec<_>>(),
        )
    };
    let contains_only_identity =
        |name| tokens_match(name, "identity").is_none_or(|tokens| tokens.into_iter().all(|matches| matches));

    total_size(headers).is_some_and(|size| size > 0)
        && tokens_match(b"Accept-Ranges", "bytes").is_some_and(|tokens| tokens.contains(&true))
        // If the response body is encoded, the byte offsets we would ask for are offsets into the encoded bytes, while
        // the offsets we write at are offsets into the bytes we are handed after decoding. Those are not the same
        // thing, so there is no correct range to request.
        && contains_only_identity(b"Content-Encoding")
        && contains_only_identity(b"Transfer-Encoding")
}

/// Whether the response has the part of the same version of the file that was asked for, or the start of it.
pub fn has_requested_range(
    headers: &impl HeaderListView,
    (first_offset, last_offset): (u64, u64),
    total_size: Option<u64>,
    validator: &RangeValidator,
) -> bool {
    // Never trust the offsets the server reports over the ones we asked for - we always write where we meant to. All we
    // do here is confirm that what is about to arrive is what we asked for.
    headers.extract_content_range_values().is_some_and(|values| {
        let sizes_agree = values
            .complete_length
            .is_none_or(|complete_length| total_size.is_none_or(|total_size| complete_length == total_size));
        values.first_byte_pos == first_offset && values.last_byte_pos <= last_offset && sizes_agree
    }) && validator.matches(&RangeValidator::of(headers))
}

// FIXME: Accept the HTTP-date form of Retry-After once we have a parser for it.
pub fn retry_after_seconds(headers: &impl HeaderListView) -> Option<u32> {
    let value = headers.get(b"Retry-After")?;
    trim(str::from_utf8(&value).ok()?)
        .parse()
        .ok()
        .filter(|_| !value.contains(&b'+'))
}

/// The offsets of the first and last byte of each part of a file whose first bytes are there already, or nothing if it
/// is not worth it to split the rest.
pub fn plan_segments(total_size: u64, next_offset: u64, maximum_connections: u32) -> Vec<(u64, u64)> {
    let remaining_size = total_size.saturating_sub(next_offset);
    let count = u64::from(maximum_connections).min(remaining_size / MINIMUM_SEGMENT_SIZE);
    if total_size < MINIMUM_SIZE_TO_SPLIT || count < 2 {
        return Vec::new();
    }
    let size = remaining_size / count;
    (0..count)
        .map(|index| {
            let start = if index == 0 { 0 } else { next_offset + index * size };
            let end = if index == count - 1 {
                total_size
            } else {
                next_offset + (index + 1) * size
            };
            (start, end - 1)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use libhttp_rust::header::Header;
    use libhttp_rust::header_list::HeaderList;

    use super::*;

    const MIB: u64 = 1024 * 1024;
    const LENGTH: (&str, &str) = ("Content-Length", "1048576");
    const RANGES: (&str, &str) = ("Accept-Ranges", "bytes");
    const DATE: &str = "Wed, 21 Oct 2015 07:28:00 GMT";
    const LATER: &str = "Thu, 22 Oct 2015 07:28:00 GMT";

    fn headers(headers: &[(&str, &str)]) -> HeaderList {
        let mut list = HeaderList::new();
        for &(name, value) in headers {
            list.append(Header::new(name, value));
        }
        list
    }

    fn validator(etag: &str, last_modified: &str) -> RangeValidator {
        RangeValidator::of(&headers(&[("ETag", etag), ("Last-Modified", last_modified)]))
    }

    #[test]
    fn parts_need_a_server_that_accepts_ranges() {
        assert!(supports_ranges(&headers(&[LENGTH, RANGES])));
        assert!(!supports_ranges(&headers(&[LENGTH])));
        for (value, expected) in [("none", false), ("none, bytes", true), ("BYTES", true), ("", false)] {
            assert_eq!(
                supports_ranges(&headers(&[LENGTH, ("Accept-Ranges", value)])),
                expected,
                "{value}"
            );
        }
    }

    #[test]
    fn parts_need_a_known_length_that_is_not_zero() {
        assert_eq!(total_size(&headers(&[LENGTH])), Some(1048576));
        assert!(!supports_ranges(&headers(&[RANGES])));
        assert!(!supports_ranges(&headers(&[("Content-Length", "0"), RANGES])));
    }

    #[test]
    fn parts_need_a_body_that_is_not_encoded() {
        for (name, value, expected) in [
            ("Content-Encoding", "gzip", false),
            ("Content-Encoding", "identity, gzip", false),
            ("Content-Encoding", "identity", true),
            ("Transfer-Encoding", "chunked", false),
            ("Transfer-Encoding", "identity", true),
        ] {
            assert_eq!(
                supports_ranges(&headers(&[LENGTH, RANGES, (name, value)])),
                expected,
                "{name}: {value}"
            );
        }
    }

    #[test]
    fn weak_and_empty_validators_do_not_count() {
        assert_eq!(validator("W/\"abc123\"", " "), RangeValidator::default());
        assert_eq!(RangeValidator::of(&headers(&[])), RangeValidator::default());
        assert_eq!(validator(" \"abc123\" ", DATE).etag.as_deref(), Some("\"abc123\""));
        assert_eq!(validator("", DATE).last_modified.as_deref(), Some(DATE));
    }

    #[test]
    fn validators_match_by_the_strongest_that_both_have() {
        let recorded = validator("\"abc123\"", DATE);
        assert!(recorded.matches(&recorded));
        assert!(!recorded.matches(&validator("\"def456\"", DATE)));

        // An agreeing ETag outweighs a disagreeing Last-Modified, and vice versa when no ETag is available.
        assert!(recorded.matches(&validator("\"abc123\"", LATER)));
        assert!(!recorded.matches(&validator("", LATER)));
        assert!(recorded.matches(&validator("", DATE)));

        // A response carrying no validators in common with ours is tolerated.
        assert!(recorded.matches(&validator("", "")));
        assert!(validator("", "").matches(&recorded));
        assert!(validator("", DATE).matches(&validator("\"abc123\"", "")));
    }

    #[test]
    fn a_response_must_have_the_range_that_was_asked_for() {
        let recorded = validator("\"abc123\"", "");
        let has_range = |content_range, etag, total_size| {
            let headers = headers(&[("Content-Range", content_range), ("ETag", etag)]);
            has_requested_range(&headers, (10, 19), total_size, &recorded)
        };
        assert!(has_range("bytes 10-19/100", "\"abc123\"", Some(100)));
        assert!(has_range("bytes 10-15/100", "\"abc123\"", None));
        assert!(has_range("bytes 10-19/*", "\"abc123\"", Some(100)));
        assert!(!has_range("bytes 9-19/100", "\"abc123\"", Some(100)));
        assert!(!has_range("bytes 10-20/100", "\"abc123\"", Some(100)));
        assert!(!has_range("bytes 10-19/101", "\"abc123\"", Some(100)));
        assert!(!has_range("bytes 10-19/100", "\"def456\"", Some(100)));
        assert!(!has_range("10 to 19", "\"abc123\"", Some(100)));
    }

    #[test]
    fn a_retry_can_have_to_wait() {
        assert_eq!(retry_after_seconds(&headers(&[])), None);
        for (value, expected) in [
            ("30", Some(30)),
            ("  30  ", Some(30)),
            ("0", Some(0)),
            ("", None),
            ("-5", None),
            ("+5", None),
            (DATE, None),
        ] {
            assert_eq!(
                retry_after_seconds(&headers(&[("Retry-After", value)])),
                expected,
                "{value}"
            );
        }
    }

    #[test]
    fn small_downloads_are_not_split() {
        for (total_size, next_offset, maximum_connections) in [
            (0, 0, 4),
            (5 * MIB, 0, 4),
            (8 * MIB - 1, 0, 4),
            (8 * MIB, 7 * MIB, 4),
            (8 * MIB, 8 * MIB, 4),
            (8 * MIB, 9 * MIB, 4),
            (100 * MIB, 0, 1),
            (100 * MIB, 0, 0),
        ] {
            assert_eq!(plan_segments(total_size, next_offset, maximum_connections), []);
        }
    }

    #[test]
    fn segments_have_a_minimum_size_and_tile_the_file() {
        for (total_size, next_offset, count) in [
            (8 * MIB, 0, 4),
            (100 * MIB + 7, 0, 4),
            (100 * MIB, 30 * MIB, 4),
            (20 * MIB, 14 * MIB, 3),
            (20 * MIB, 16 * MIB, 2),
        ] {
            let segments = plan_segments(total_size, next_offset, 4);
            assert_eq!(segments.len(), count);
            assert_eq!((segments[0].0, segments[count - 1].1), (0, total_size - 1));
            assert!(segments[0].1 >= next_offset);
            for pair in segments.windows(2) {
                assert_eq!(pair[1].0, pair[0].1 + 1);
                assert!(pair[1].1 + 1 - pair[1].0 >= MINIMUM_SEGMENT_SIZE);
            }
        }
    }
}
