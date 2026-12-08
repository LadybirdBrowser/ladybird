/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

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
        DecodeError::InvalidValue("IPC: Invalid buffered ranges policy")
    );
}

#[test]
fn published_states_with_an_unknown_append_state_are_refused() {
    let mut bytes = published_state_bytes();
    bytes[APPEND_STATE_OFFSET] = 3;
    assert_eq!(
        decode::<PublishedState>(&bytes).unwrap_err(),
        DecodeError::InvalidValue("IPC: Invalid append state")
    );
}

#[test]
fn published_states_with_an_unknown_mode_are_refused() {
    let mut bytes = published_state_bytes();
    bytes[MODE_OFFSET] = 2;
    assert_eq!(
        decode::<PublishedState>(&bytes).unwrap_err(),
        DecodeError::InvalidValue("IPC: Invalid append mode")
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

#[test]
fn append_modes_and_states_go_as_their_byte() {
    let mut encoder = Encoder::new();
    encoder.encode(&AppendMode::Segments).unwrap();
    encoder.encode(&AppendMode::Sequence).unwrap();
    encoder.encode(&AppendState::WaitingForSegment).unwrap();
    encoder.encode(&AppendState::ParsingInitSegment).unwrap();
    encoder.encode(&AppendState::ParsingMediaSegment).unwrap();
    assert_eq!(encoder.finish().0, [0, 1, 0, 1, 2]);
    assert_eq!(decode::<AppendMode>(&[1]), Ok(AppendMode::Sequence));
    assert_eq!(decode::<AppendState>(&[2]), Ok(AppendState::ParsingMediaSegment));
    assert_eq!(
        decode::<AppendMode>(&[2]),
        Err(DecodeError::InvalidValue("IPC: Invalid append mode"))
    );
    assert_eq!(
        decode::<AppendState>(&[3]),
        Err(DecodeError::InvalidValue("IPC: Invalid append state"))
    );
}
