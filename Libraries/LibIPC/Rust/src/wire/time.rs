/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};
use ak::time::{Duration, MonotonicTime, UnixDateTime};

impl Encode for Duration {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.to_floored_seconds())?;
        encoder.encode(&self.nanoseconds_within_second())
    }
}

impl Decode for Duration {
    const MIN_ENCODED_SIZE: usize = size_of::<i64>() + size_of::<u32>();

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let seconds = decoder.decode::<i64>()?;
        let nanoseconds = decoder.decode::<u32>()?;
        Duration::maybe_from_seconds_and_nanoseconds(seconds, nanoseconds).ok_or(DecodeError::InvalidValue("duration"))
    }
}

impl Encode for UnixDateTime {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.nanoseconds_since_epoch())
    }
}

impl Decode for UnixDateTime {
    const MIN_ENCODED_SIZE: usize = size_of::<i64>();

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Ok(UnixDateTime::from_nanoseconds_since_epoch(decoder.decode()?))
    }
}

impl Encode for MonotonicTime {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.nanoseconds())
    }
}

impl Decode for MonotonicTime {
    const MIN_ENCODED_SIZE: usize = size_of::<i64>();

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Ok(MonotonicTime::from_nanoseconds(decoder.decode()?))
    }
}

#[cfg(all(test, target_endian = "little"))]
mod tests {
    use super::*;

    fn encode<T: Encode>(value: T) -> Vec<u8> {
        let mut encoder = Encoder::new();
        encoder.encode(&value).unwrap();
        encoder.finish().0
    }

    fn decode<T: Decode>(bytes: &[u8]) -> Result<T, DecodeError> {
        let mut decoder = Decoder::new(bytes, []);
        let value = decoder.decode()?;
        assert!(decoder.is_at_end());
        Ok(value)
    }

    #[test]
    fn durations_go_as_floored_seconds_and_nanoseconds() {
        let cases: [(Duration, [u8; 12]); 5] = [
            (Duration::zero(), [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            (
                Duration::max(),
                [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f, 0xff, 0xc9, 0x9a, 0x3b],
            ),
            (Duration::min(), [0, 0, 0, 0, 0, 0, 0, 0x80, 0, 0, 0, 0]),
            (
                Duration::from_milliseconds(-1500),
                [0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x65, 0xcd, 0x1d],
            ),
            (
                Duration::from_nanoseconds(-1),
                [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xc9, 0x9a, 0x3b],
            ),
        ];
        for (duration, bytes) in cases {
            assert_eq!(encode(duration), bytes);
            assert_eq!(decode::<Duration>(&bytes), Ok(duration));
        }
    }

    #[test]
    fn durations_with_a_second_or_more_of_nanoseconds_are_refused() {
        let mut bytes = [0u8; 12];
        bytes[8..].copy_from_slice(&1_000_000_000u32.to_le_bytes());
        assert_eq!(decode::<Duration>(&bytes), Err(DecodeError::InvalidValue("duration")));
        bytes[8..].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(decode::<Duration>(&bytes), Err(DecodeError::InvalidValue("duration")));
        assert_eq!(decode::<Duration>(&bytes[..11]), Err(DecodeError::UnexpectedEnd));
    }

    #[test]
    fn times_go_as_saturated_nanoseconds() {
        let minus_two_seconds = [0x00, 0x6c, 0xca, 0x88, 0xff, 0xff, 0xff, 0xff];
        assert_eq!(encode(UnixDateTime::from_seconds_since_epoch(-2)), minus_two_seconds);
        assert_eq!(
            decode::<UnixDateTime>(&minus_two_seconds),
            Ok(UnixDateTime::from_seconds_since_epoch(-2))
        );
        assert_eq!(
            encode(MonotonicTime::from_nanoseconds(-2_000_000_000)),
            minus_two_seconds
        );
        assert_eq!(
            decode::<MonotonicTime>(&minus_two_seconds),
            Ok(MonotonicTime::from_nanoseconds(-2_000_000_000))
        );

        let latest = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f];
        let earliest = [0, 0, 0, 0, 0, 0, 0, 0x80];
        assert_eq!(encode(UnixDateTime::latest()), latest);
        assert_eq!(encode(UnixDateTime::earliest()), earliest);
        assert_eq!(
            decode::<UnixDateTime>(&latest),
            Ok(UnixDateTime::from_nanoseconds_since_epoch(i64::MAX))
        );
        assert_eq!(encode(MonotonicTime::default() + Duration::max()), latest);
        assert_eq!(encode(MonotonicTime::default() + Duration::min()), earliest);
        assert_eq!(
            decode::<MonotonicTime>(&earliest),
            Ok(MonotonicTime::from_nanoseconds(i64::MIN))
        );
        assert_eq!(encode(UnixDateTime::epoch()), [0; 8]);
    }
}
