/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::time::{Duration, MonotonicTime};
use std::mem::{align_of, offset_of, size_of};

// from_shared_memory_representation() must refuse every representation that the type's own code never produces.
pub trait SharedMemoryCodec: Sized {
    type Representation: Copy;

    fn to_shared_memory_representation(self) -> Self::Representation;
    fn from_shared_memory_representation(representation: Self::Representation) -> Option<Self>;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DurationRepresentation {
    pub seconds: i64,
    pub nanoseconds: u32,
}

const _: () = assert!(size_of::<DurationRepresentation>() == 16);
const _: () = assert!(align_of::<DurationRepresentation>() == 8);
const _: () = assert!(offset_of!(DurationRepresentation, seconds) == 0);
const _: () = assert!(offset_of!(DurationRepresentation, nanoseconds) == 8);

impl SharedMemoryCodec for Duration {
    type Representation = DurationRepresentation;

    fn to_shared_memory_representation(self) -> DurationRepresentation {
        DurationRepresentation {
            seconds: self.to_floored_seconds(),
            nanoseconds: self.nanoseconds_within_second(),
        }
    }

    fn from_shared_memory_representation(representation: DurationRepresentation) -> Option<Self> {
        Self::maybe_from_seconds_and_nanoseconds(representation.seconds, representation.nanoseconds)
    }
}

impl SharedMemoryCodec for MonotonicTime {
    type Representation = DurationRepresentation;

    fn to_shared_memory_representation(self) -> DurationRepresentation {
        (self - Self::default()).to_shared_memory_representation()
    }

    fn from_shared_memory_representation(representation: DurationRepresentation) -> Option<Self> {
        Duration::from_shared_memory_representation(representation).map(|offset| Self::default() + offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forge<T: SharedMemoryCodec<Representation = DurationRepresentation>>(
        seconds: i64,
        nanoseconds: u32,
    ) -> Option<T> {
        T::from_shared_memory_representation(DurationRepresentation { seconds, nanoseconds })
    }

    #[test]
    fn durations_round_trip() {
        for duration in [
            Duration::from_milliseconds(-1500),
            Duration::max(),
            Duration::min(),
            Duration::zero(),
            Duration::from_nanoseconds(-1),
        ] {
            let representation = duration.to_shared_memory_representation();
            assert_eq!(
                Duration::from_shared_memory_representation(representation),
                Some(duration)
            );
        }
        assert_eq!(
            Duration::max().to_shared_memory_representation(),
            DurationRepresentation {
                seconds: i64::MAX,
                nanoseconds: 999_999_999
            }
        );
        assert_eq!(
            Duration::min().to_shared_memory_representation(),
            DurationRepresentation {
                seconds: i64::MIN,
                nanoseconds: 0
            }
        );
        assert_eq!(
            Duration::from_milliseconds(-1500).to_shared_memory_representation(),
            DurationRepresentation {
                seconds: -2,
                nanoseconds: 500_000_000
            }
        );
    }

    #[test]
    fn non_canonical_durations_are_refused() {
        assert_eq!(
            forge::<Duration>(5, 999_999_999),
            Some(Duration::from_nanoseconds(5_999_999_999))
        );
        assert_eq!(forge::<Duration>(5, 1_000_000_000), None);
        assert_eq!(forge::<Duration>(5, u32::MAX), None);
    }

    #[test]
    fn monotonic_times_round_trip() {
        let now = MonotonicTime::now();
        assert_eq!(
            MonotonicTime::from_shared_memory_representation(now.to_shared_memory_representation()),
            Some(now)
        );
        assert_eq!(forge::<MonotonicTime>(5, 1_000_000_000), None);
        assert_eq!(
            forge::<MonotonicTime>(-1, 1),
            Some(MonotonicTime::from_nanoseconds(-999_999_999))
        );
    }
}
