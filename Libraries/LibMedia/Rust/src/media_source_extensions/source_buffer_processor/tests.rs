/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use libipc_rust::wire::{DecodeError, Decoder, Encoder};

fn duration_bytes(seconds: i64, nanoseconds: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&seconds.to_ne_bytes());
    bytes.extend_from_slice(&nanoseconds.to_ne_bytes());
    bytes
}

fn decode<T: Decode>(bytes: &[u8]) -> Result<T, DecodeError> {
    let mut decoder = Decoder::new(bytes, []);
    let value = decoder.decode()?;
    assert!(decoder.is_at_end());
    Ok(value)
}

const POLICY_OFFSET: usize = 4;
const APPEND_STATE_OFFSET: usize = 4 + 1 + 12;
const MODE_OFFSET: usize = 4 + 1 + 12 + 1;
const GENERATE_TIMESTAMPS_FLAG_OFFSET: usize = 4 + 1 + 12 + 1 + 1;

fn published_state_bytes() -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&0u32.to_ne_bytes());
    bytes.push(1);
    bytes.extend(duration_bytes(-1, 500_000_000));
    bytes.push(2);
    bytes.push(1);
    bytes.push(1);
    bytes.push(0);
    bytes.extend(duration_bytes(4, 0));
    bytes.extend(duration_bytes(5, 0));
    bytes.extend_from_slice(&100u64.to_ne_bytes());
    bytes.extend_from_slice(&200u64.to_ne_bytes());
    bytes.extend_from_slice(&50u64.to_ne_bytes());
    bytes.extend(duration_bytes(6, 250_000_000));
    bytes
}

fn published_state() -> PublishedState {
    PublishedState {
        track_buffered_ranges: Vec::new(),
        buffered_ranges_policy: BufferedRangesPolicy::AllTracks,
        timestamp_offset: Duration::from_milliseconds(-500),
        append_state: AppendState::ParsingMediaSegment,
        mode: AppendMode::Sequence,
        generate_timestamps_flag: true,
        buffer_full: false,
        highest_presentation_timestamp: Duration::from_seconds(4),
        highest_end_time: Duration::from_seconds(5),
        buffered_bytes: 100,
        capacity_bytes: 200,
        evictable_bytes: 50,
        evictable_bytes_position: Duration::from_milliseconds(6250),
    }
}

#[test]
fn published_states_go_as_their_fields_in_order() {
    let expected = published_state_bytes();
    let mut encoder = Encoder::new();
    encoder.encode(&published_state()).unwrap();
    assert_eq!(encoder.finish().0, expected);
    assert_eq!(
        format!("{:?}", decode::<PublishedState>(&expected)),
        format!("{:?}", Ok::<_, DecodeError>(published_state()))
    );
}

#[test]
fn published_states_with_an_unknown_policy_are_refused() {
    let mut bytes = published_state_bytes();
    bytes[POLICY_OFFSET] = 2;
    assert_eq!(
        decode::<PublishedState>(&bytes).unwrap_err(),
        DecodeError::InvalidValue("BufferedRangesPolicy")
    );
}

#[test]
fn published_states_with_an_unknown_append_state_are_refused() {
    let mut bytes = published_state_bytes();
    bytes[APPEND_STATE_OFFSET] = 3;
    assert_eq!(
        decode::<PublishedState>(&bytes).unwrap_err(),
        DecodeError::InvalidValue("AppendState")
    );
}

#[test]
fn published_states_with_an_unknown_mode_are_refused() {
    let mut bytes = published_state_bytes();
    bytes[MODE_OFFSET] = 2;
    assert_eq!(
        decode::<PublishedState>(&bytes).unwrap_err(),
        DecodeError::InvalidValue("AppendMode")
    );
}

#[test]
fn published_states_with_an_invalid_boolean_are_refused() {
    let mut bytes = published_state_bytes();
    bytes[GENERATE_TIMESTAMPS_FLAG_OFFSET] = 2;
    assert_eq!(
        decode::<PublishedState>(&bytes).unwrap_err(),
        DecodeError::InvalidBoolean(2)
    );
}

#[test]
fn truncated_published_states_are_refused() {
    let bytes = published_state_bytes();
    assert_eq!(
        decode::<PublishedState>(&bytes[..bytes.len() - 1]).unwrap_err(),
        DecodeError::UnexpectedEnd
    );
}

fn encode<T: Encode>(value: &T) -> Vec<u8> {
    let mut encoder = Encoder::new();
    encoder.encode(value).unwrap();
    encoder.finish().0
}

#[test]
fn append_modes_go_as_their_byte() {
    for (byte, mode) in (0u8..).zip([AppendMode::Segments, AppendMode::Sequence]) {
        assert_eq!(encode(&mode), [byte]);
        assert_eq!(decode::<AppendMode>(&[byte]), Ok(mode));
    }
    for byte in 2..=u8::MAX {
        assert_eq!(
            decode::<AppendMode>(&[byte]),
            Err(DecodeError::InvalidValue("AppendMode"))
        );
    }
}

#[test]
fn append_states_go_as_their_byte() {
    let states = [
        AppendState::WaitingForSegment,
        AppendState::ParsingInitSegment,
        AppendState::ParsingMediaSegment,
    ];
    for (byte, state) in (0u8..).zip(states) {
        assert_eq!(encode(&state), [byte]);
        assert_eq!(decode::<AppendState>(&[byte]), Ok(state));
    }
    for byte in 3..=u8::MAX {
        assert_eq!(
            decode::<AppendState>(&[byte]),
            Err(DecodeError::InvalidValue("AppendState"))
        );
    }
}
