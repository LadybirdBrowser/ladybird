/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::channel_map::{Channel, ChannelMap};
use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};
use std::fmt;
use std::fmt::Write;
use std::mem::offset_of;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SampleSpecification {
    sample_rate: u32,
    channel_map: ChannelMap,
}

const _: () = assert!(size_of::<SampleSpecification>() == 28);
const _: () = assert!(align_of::<SampleSpecification>() == 4);
const _: () = assert!(offset_of!(SampleSpecification, sample_rate) == 0);
const _: () = assert!(offset_of!(SampleSpecification, channel_map) == 4);

impl SampleSpecification {
    pub const fn new(sample_rate: u32, channel_map: ChannelMap) -> Self {
        Self {
            sample_rate,
            channel_map,
        }
    }

    pub const fn is_valid(&self) -> bool {
        self.sample_rate > 0 && self.channel_map.channel_count() > 0
    }

    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub const fn channel_map(&self) -> &ChannelMap {
        &self.channel_map
    }

    pub const fn channel_count(&self) -> u8 {
        self.channel_map().channel_count()
    }
}

impl fmt::Display for SampleSpecification {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A whole number of hertz is exact in kilohertz to three decimal places, so the trailing zeros are all that is
        // left out.
        let sample_rate = self.sample_rate();
        write!(formatter, "{}", sample_rate / 1000)?;
        let thousandths = sample_rate % 1000;
        if thousandths != 0 {
            let digits = [
                u32::from(b'0').wrapping_add(thousandths / 100) as u8,
                u32::from(b'0').wrapping_add(thousandths / 10 % 10) as u8,
                u32::from(b'0').wrapping_add(thousandths % 10) as u8,
            ];
            let mut digit_count = digits.len();
            while digits[digit_count.wrapping_sub(1)] == b'0' {
                digit_count = digit_count.wrapping_sub(1);
            }
            formatter.write_char('.')?;
            for &digit in &digits[..digit_count] {
                formatter.write_char(char::from(digit))?;
            }
        }
        write!(formatter, " kHz, {}", self.channel_map())
    }
}

impl Encode for SampleSpecification {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.sample_rate())?;
        let channel_map = self.channel_map();
        encoder.encode(&channel_map.channel_count())?;
        for i in 0..channel_map.channel_count() {
            encoder.encode(&(channel_map.channel_at(i) as u8))?;
        }
        Ok(())
    }
}

impl Decode for SampleSpecification {
    const MIN_ENCODED_SIZE: usize = size_of::<u32>() + size_of::<u8>();

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let sample_rate = decoder.decode::<u32>()?;
        let channel_count = decoder.decode::<u8>()?;
        if usize::from(channel_count) > ChannelMap::capacity() {
            return Err(DecodeError::InvalidValue("Sample specification has too many channels"));
        }
        let mut channels = Vec::with_capacity(Channel::Count as usize);
        for _ in 0..channel_count {
            let channel = decoder.decode::<u8>()?;
            if channel >= Channel::Count as u8 {
                return Err(DecodeError::InvalidValue("Sample specification has an invalid channel"));
            }
            channels.push(Channel::try_from(channel).expect("the channel is below the count"));
        }
        Ok(SampleSpecification::new(sample_rate, ChannelMap::from_slice(&channels)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_channel_layouts_are_named() {
        assert_eq!(format!("{}", ChannelMap::mono()), "mono");
        assert_eq!(format!("{}", ChannelMap::stereo()), "stereo");
        assert_eq!(format!("{}", ChannelMap::surround_5_1()), "5.1");
        assert_eq!(format!("{}", ChannelMap::surround_7_1()), "7.1");
    }

    #[test]
    fn other_channel_layouts_list_their_channels_in_order() {
        let swapped_stereo = ChannelMap::new([Channel::FrontRight, Channel::FrontLeft]);
        assert_eq!(format!("{swapped_stereo}"), "[ FrontRight, FrontLeft ]");
    }

    #[test]
    fn sample_rates_are_exact_in_kilohertz() {
        let format_rate = |sample_rate: u32| format!("{}", SampleSpecification::new(sample_rate, ChannelMap::stereo()));
        assert_eq!(format_rate(48_000), "48 kHz, stereo");
        assert_eq!(format_rate(44_100), "44.1 kHz, stereo");
        assert_eq!(format_rate(22_050), "22.05 kHz, stereo");
        assert_eq!(format_rate(11_025), "11.025 kHz, stereo");
        assert_eq!(format_rate(47_999), "47.999 kHz, stereo");
        assert_eq!(format_rate(8_001), "8.001 kHz, stereo");
        assert_eq!(format_rate(500), "0.5 kHz, stereo");
    }

    #[test]
    fn specifications_are_valid_with_a_rate_and_channels() {
        let specification = SampleSpecification::new(48_000, ChannelMap::surround_5_1());
        assert!(specification.is_valid());
        assert_eq!(specification.sample_rate(), 48_000);
        assert_eq!(*specification.channel_map(), ChannelMap::surround_5_1());
        assert_eq!(specification.channel_count(), 6);
        assert!(!SampleSpecification::default().is_valid());
        assert!(!SampleSpecification::new(0, ChannelMap::stereo()).is_valid());
        assert!(!SampleSpecification::new(48_000, ChannelMap::invalid()).is_valid());
        assert_ne!(
            specification,
            SampleSpecification::new(44_100, ChannelMap::surround_5_1())
        );
    }

    fn expected_bytes(sample_rate: u32, channel_count: u8, channels: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&sample_rate.to_ne_bytes());
        bytes.extend_from_slice(&channel_count.to_ne_bytes());
        for channel in channels {
            bytes.extend_from_slice(&channel.to_ne_bytes());
        }
        bytes
    }

    #[test]
    fn specifications_go_as_the_rate_the_count_and_each_channel() {
        let specification = SampleSpecification::new(
            44_100,
            ChannelMap::new([Channel::FrontLeft, Channel::FrontRight, Channel::TopSideRight]),
        );
        let expected = expected_bytes(44_100, 3, &[1, 2, 20]);
        let mut encoder = Encoder::new();
        encoder.encode(&specification).unwrap();
        let (bytes, attachments) = encoder.finish();
        assert_eq!(bytes, expected);
        assert!(attachments.is_empty());

        let mut decoder = Decoder::new(&expected, []);
        assert_eq!(decoder.decode::<SampleSpecification>(), Ok(specification));
        assert!(decoder.is_at_end());
    }

    #[test]
    fn specifications_without_channels_go_as_the_rate_and_a_zero_count() {
        let expected = expected_bytes(0, 0, &[]);
        let mut encoder = Encoder::new();
        encoder.encode(&SampleSpecification::default()).unwrap();
        assert_eq!(encoder.finish().0, expected);
        assert_eq!(
            Decoder::new(&expected, []).decode::<SampleSpecification>(),
            Ok(SampleSpecification::default())
        );
    }

    #[test]
    fn specifications_with_every_channel_are_decoded() {
        let channels: Vec<u8> = (0..21).collect();
        let expected = expected_bytes(96_000, 21, &channels);
        let specification = Decoder::new(&expected, []).decode::<SampleSpecification>().unwrap();
        assert_eq!(specification.channel_count(), 21);
        assert_eq!(specification.channel_map().channel_at(0), Channel::Unknown);
        assert_eq!(specification.channel_map().channel_at(20), Channel::TopSideRight);
    }

    #[test]
    fn specifications_with_too_many_channels_are_refused() {
        let channels = [1; 22];
        let bytes = expected_bytes(48_000, 22, &channels);
        assert_eq!(
            Decoder::new(&bytes, []).decode::<SampleSpecification>(),
            Err(DecodeError::InvalidValue("Sample specification has too many channels"))
        );
    }

    #[test]
    fn specifications_with_an_invalid_channel_are_refused() {
        for invalid_channel in [21, 0xff] {
            let bytes = expected_bytes(48_000, 2, &[1, invalid_channel]);
            assert_eq!(
                Decoder::new(&bytes, []).decode::<SampleSpecification>(),
                Err(DecodeError::InvalidValue("Sample specification has an invalid channel"))
            );
        }
    }

    #[test]
    fn specifications_missing_their_channels_are_refused() {
        let bytes = expected_bytes(48_000, 2, &[1]);
        assert_eq!(
            Decoder::new(&bytes, []).decode::<SampleSpecification>(),
            Err(DecodeError::UnexpectedEnd)
        );
        assert_eq!(
            Decoder::new(&48_000u32.to_ne_bytes(), []).decode::<SampleSpecification>(),
            Err(DecodeError::UnexpectedEnd)
        );
    }
}
