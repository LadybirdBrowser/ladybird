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

fn scan_state_bytes(policy: u8, reached_end_of_stream: u8) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&1u32.to_ne_bytes());
    bytes.extend_from_slice(&7u64.to_ne_bytes());
    bytes.extend_from_slice(&1u64.to_ne_bytes());
    bytes.extend(duration_bytes(0, 0));
    bytes.extend(duration_bytes(2, 500_000_000));
    bytes.push(1);
    bytes.push(policy);
    bytes.push(reached_end_of_stream);
    bytes.push(0);
    bytes.extend(duration_bytes(3, 0));
    bytes
}

#[test]
fn scan_states_go_as_their_tracks_policy_flags_and_duration() {
    let state = DemuxerScanState {
        track_buffered_ranges: vec![TrackBufferedRanges {
            track_identifier: 7,
            time_ranges: TimeRanges::from_ranges(&[Range {
                start: Duration::zero(),
                end: Duration::from_milliseconds(2500),
            }]),
            reached_end_of_stream: true,
        }],
        buffered_ranges_policy: BufferedRangesPolicy::AllTracks,
        reached_end_of_stream: true,
        resource_is_complete: false,
        duration: Duration::from_seconds(3),
    };
    let expected = scan_state_bytes(1, 1);

    let mut encoder = Encoder::new();
    encoder.encode(&state).unwrap();
    assert_eq!(encoder.finish().0, expected);
    assert_eq!(decode::<DemuxerScanState>(&expected), Ok(state));
}

#[test]
fn scan_states_with_an_unknown_policy_are_refused() {
    assert_eq!(
        decode::<DemuxerScanState>(&scan_state_bytes(2, 1)),
        Err(DecodeError::InvalidValue("BufferedRangesPolicy"))
    );
}

#[test]
fn buffered_ranges_policies_go_as_their_byte() {
    let policies = [BufferedRangesPolicy::EnabledTracks, BufferedRangesPolicy::AllTracks];
    for (byte, policy) in (0u8..).zip(policies) {
        let mut encoder = Encoder::new();
        encoder.encode(&policy).unwrap();
        assert_eq!(encoder.finish().0, [byte]);
        assert_eq!(decode::<BufferedRangesPolicy>(&[byte]), Ok(policy));
    }
    for byte in 2..=u8::MAX {
        assert_eq!(
            decode::<BufferedRangesPolicy>(&[byte]),
            Err(DecodeError::InvalidValue("BufferedRangesPolicy"))
        );
    }
}

#[test]
fn scan_states_with_an_invalid_boolean_are_refused() {
    assert_eq!(
        decode::<DemuxerScanState>(&scan_state_bytes(0, 2)),
        Err(DecodeError::InvalidBoolean(2))
    );
}

#[test]
fn scan_states_with_an_invalid_track_range_are_refused() {
    let mut bytes = scan_state_bytes(0, 1);
    let end_of_first_range_start = 4 + 8 + 8 + 12;
    bytes[4 + 8 + 8..end_of_first_range_start].copy_from_slice(&duration_bytes(5, 0));
    assert_eq!(
        decode::<DemuxerScanState>(&bytes),
        Err(DecodeError::InvalidValue("IPC: Invalid time range"))
    );
}

#[test]
fn scan_states_with_an_invalid_duration_are_refused() {
    let mut bytes = scan_state_bytes(0, 1);
    let length = bytes.len();
    bytes[length - 4..].copy_from_slice(&1_000_000_000u32.to_ne_bytes());
    assert_eq!(
        decode::<DemuxerScanState>(&bytes),
        Err(DecodeError::InvalidValue("duration"))
    );
}

#[test]
fn truncated_scan_states_are_refused() {
    let bytes = scan_state_bytes(0, 1);
    assert_eq!(
        decode::<DemuxerScanState>(&bytes[..bytes.len() - 1]),
        Err(DecodeError::UnexpectedEnd)
    );
}
