/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libipc_rust::wire::{Decode, Encode};
use std::fmt;
use std::fmt::Write;
use std::mem::offset_of;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[repr(u8)]
#[ipc(validate = Self::validate)]
pub enum Channel {
    Unknown,
    FrontLeft,
    FrontRight,
    FrontCenter,
    LowFrequency,
    BackLeft,
    BackRight,
    FrontLeftOfCenter,
    FrontRightOfCenter,
    BackCenter,
    SideLeft,
    SideRight,
    TopCenter,
    TopFrontLeft,
    TopFrontCenter,
    TopFrontRight,
    TopBackLeft,
    TopBackCenter,
    TopBackRight,
    TopSideLeft,
    TopSideRight,
    Count,
}

impl Channel {
    fn validate(&self) -> Result<(), &'static str> {
        if *self == Self::Count {
            return Err("Channel");
        }
        Ok(())
    }
}

impl TryFrom<u8> for Channel {
    type Error = u8;

    fn try_from(value: u8) -> Result<Self, u8> {
        Ok(match value {
            0 => Self::Unknown,
            1 => Self::FrontLeft,
            2 => Self::FrontRight,
            3 => Self::FrontCenter,
            4 => Self::LowFrequency,
            5 => Self::BackLeft,
            6 => Self::BackRight,
            7 => Self::FrontLeftOfCenter,
            8 => Self::FrontRightOfCenter,
            9 => Self::BackCenter,
            10 => Self::SideLeft,
            11 => Self::SideRight,
            12 => Self::TopCenter,
            13 => Self::TopFrontLeft,
            14 => Self::TopFrontCenter,
            15 => Self::TopFrontRight,
            16 => Self::TopBackLeft,
            17 => Self::TopBackCenter,
            18 => Self::TopBackRight,
            19 => Self::TopSideLeft,
            20 => Self::TopSideRight,
            21 => Self::Count,
            _ => return Err(value),
        })
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ChannelMap {
    channel_count: u8,
    channels: [Channel; Channel::Count as usize],
}

const _: () = assert!(size_of::<ChannelMap>() == 22);
const _: () = assert!(align_of::<ChannelMap>() == 1);
const _: () = assert!(offset_of!(ChannelMap, channel_count) == 0);
const _: () = assert!(offset_of!(ChannelMap, channels) == 1);

impl ChannelMap {
    pub const fn invalid() -> Self {
        Self::new([])
    }

    pub const fn mono() -> Self {
        Self::new([Channel::FrontCenter])
    }

    pub const fn stereo() -> Self {
        Self::new([Channel::FrontLeft, Channel::FrontRight])
    }

    pub const fn surround_3_0() -> Self {
        Self::new([Channel::FrontLeft, Channel::FrontRight, Channel::FrontCenter])
    }

    pub const fn quadrophonic() -> Self {
        Self::new([
            Channel::FrontLeft,
            Channel::FrontRight,
            Channel::BackLeft,
            Channel::BackRight,
        ])
    }

    pub const fn surround_5_1() -> Self {
        Self::new([
            Channel::FrontLeft,
            Channel::FrontRight,
            Channel::FrontCenter,
            Channel::LowFrequency,
            Channel::BackLeft,
            Channel::BackRight,
        ])
    }

    pub const fn surround_5_0() -> Self {
        Self::new([
            Channel::FrontLeft,
            Channel::FrontRight,
            Channel::FrontCenter,
            Channel::SideLeft,
            Channel::SideRight,
        ])
    }

    pub const fn surround_6_1() -> Self {
        Self::new([
            Channel::FrontLeft,
            Channel::FrontRight,
            Channel::FrontCenter,
            Channel::LowFrequency,
            Channel::BackCenter,
            Channel::SideLeft,
            Channel::SideRight,
        ])
    }

    pub const fn surround_7_1() -> Self {
        Self::new([
            Channel::FrontLeft,
            Channel::FrontRight,
            Channel::FrontCenter,
            Channel::LowFrequency,
            Channel::BackLeft,
            Channel::BackRight,
            Channel::SideLeft,
            Channel::SideRight,
        ])
    }

    /// The speakers a stream's channels are taken to be for when nothing says, if its channel count has a default.
    pub const fn default_for_channel_count(channel_count: usize) -> Option<Self> {
        match channel_count {
            1 => Some(Self::mono()),
            2 => Some(Self::stereo()),
            3 => Some(Self::surround_3_0()),
            4 => Some(Self::quadrophonic()),
            5 => Some(Self::surround_5_0()),
            6 => Some(Self::surround_5_1()),
            7 => Some(Self::surround_6_1()),
            8 => Some(Self::surround_7_1()),
            _ => None,
        }
    }

    pub const fn new<const N: usize>(channels: [Channel; N]) -> Self {
        Self::from_slice(&channels)
    }

    pub const fn from_slice(channels: &[Channel]) -> Self {
        assert!(channels.len() <= Self::capacity());
        let mut channel_map = Self {
            channel_count: channels.len() as u8,
            channels: [Channel::Unknown; Channel::Count as usize],
        };
        channel_map
            .channels
            .split_at_mut(channels.len())
            .0
            .copy_from_slice(channels);
        channel_map
    }

    pub const fn is_valid(&self) -> bool {
        self.channel_count > 0
    }

    pub const fn channel_count(&self) -> u8 {
        self.channel_count
    }

    pub const fn channel_at(&self, index: u8) -> Channel {
        assert!(index < self.channel_count());
        self.channels[index as usize]
    }

    pub const fn capacity() -> usize {
        Channel::Count as usize
    }
}

impl Default for ChannelMap {
    fn default() -> Self {
        Self::invalid()
    }
}

impl PartialEq for ChannelMap {
    fn eq(&self, other: &Self) -> bool {
        self.channel_count() == other.channel_count()
            && (0..self.channel_count()).all(|i| self.channel_at(i) == other.channel_at(i))
    }
}

impl Eq for ChannelMap {}

pub const fn audio_channel_to_string(channel: Channel) -> &'static str {
    match channel {
        Channel::Unknown => "None",
        Channel::FrontLeft => "FrontLeft",
        Channel::FrontRight => "FrontRight",
        Channel::FrontCenter => "FrontCenter",
        Channel::LowFrequency => "LowFrequency",
        Channel::BackLeft => "BackLeft",
        Channel::BackRight => "BackRight",
        Channel::FrontLeftOfCenter => "FrontLeftOfCenter",
        Channel::FrontRightOfCenter => "FrontRightOfCenter",
        Channel::BackCenter => "BackCenter",
        Channel::SideLeft => "SideLeft",
        Channel::SideRight => "SideRight",
        Channel::TopCenter => "TopCenter",
        Channel::TopFrontLeft => "TopFrontLeft",
        Channel::TopFrontCenter => "TopFrontCenter",
        Channel::TopFrontRight => "TopFrontRight",
        Channel::TopBackLeft => "TopBackLeft",
        Channel::TopBackCenter => "TopBackCenter",
        Channel::TopBackRight => "TopBackRight",
        Channel::TopSideLeft => "TopSideLeft",
        Channel::TopSideRight => "TopSideRight",
        Channel::Count => unreachable!(),
    }
}

impl fmt::Display for Channel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.pad(audio_channel_to_string(*self))
    }
}

impl fmt::Display for ChannelMap {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The standard layouts are named, and any other is listed by channel, since its order is part of what it says.
        if *self == ChannelMap::mono() {
            return formatter.write_str("mono");
        }
        if *self == ChannelMap::stereo() {
            return formatter.write_str("stereo");
        }
        if *self == ChannelMap::quadrophonic() {
            return formatter.write_str("quadrophonic");
        }
        if *self == ChannelMap::surround_5_1() {
            return formatter.write_str("5.1");
        }
        if *self == ChannelMap::surround_7_1() {
            return formatter.write_str("7.1");
        }

        let mut builder = String::from("[ ");
        let count = self.channel_count();
        for i in 0..count {
            write!(builder, "{}, ", self.channel_at(i))?;
        }
        if count > 0 {
            builder.truncate(builder.len().saturating_sub(2));
        }
        builder.push_str(" ]");
        formatter.write_str(&builder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libipc_rust::wire::{DecodeError, Decoder, EncodeError, Encoder};

    #[test]
    fn channels_convert_from_their_underlying_values() {
        for value in 0..=Channel::Count as u8 {
            assert_eq!(Channel::try_from(value).unwrap() as u8, value);
        }
        assert_eq!(Channel::try_from(Channel::Count as u8 + 1), Err(22));
        assert_eq!(Channel::try_from(0xff), Err(0xff));
    }

    #[test]
    fn channels_go_as_their_byte_and_the_count_is_refused() {
        let channels = [
            Channel::Unknown,
            Channel::FrontLeft,
            Channel::FrontRight,
            Channel::FrontCenter,
            Channel::LowFrequency,
            Channel::BackLeft,
            Channel::BackRight,
            Channel::FrontLeftOfCenter,
            Channel::FrontRightOfCenter,
            Channel::BackCenter,
            Channel::SideLeft,
            Channel::SideRight,
            Channel::TopCenter,
            Channel::TopFrontLeft,
            Channel::TopFrontCenter,
            Channel::TopFrontRight,
            Channel::TopBackLeft,
            Channel::TopBackCenter,
            Channel::TopBackRight,
            Channel::TopSideLeft,
            Channel::TopSideRight,
        ];
        for (byte, channel) in (0u8..).zip(channels) {
            let mut encoder = Encoder::new();
            encoder.encode(&channel).unwrap();
            assert_eq!(encoder.finish().0, [byte]);
            assert_eq!(Decoder::new(&[byte], []).decode::<Channel>(), Ok(channel));
        }
        for byte in Channel::Count as u8..=u8::MAX {
            assert_eq!(
                Decoder::new(&[byte], []).decode::<Channel>(),
                Err(DecodeError::InvalidValue("Channel"))
            );
        }
        assert!(matches!(
            Encoder::new().encode(&Channel::Count),
            Err(EncodeError::InvalidValue("Channel"))
        ));
    }

    #[test]
    fn maps_hold_their_channels_in_order() {
        let map = ChannelMap::from_slice(&[Channel::TopCenter, Channel::FrontLeft, Channel::Unknown]);
        assert!(map.is_valid());
        assert_eq!(map.channel_count(), 3);
        assert_eq!(map.channel_at(0), Channel::TopCenter);
        assert_eq!(map.channel_at(1), Channel::FrontLeft);
        assert_eq!(map.channel_at(2), Channel::Unknown);
        assert_eq!(ChannelMap::capacity(), 21);
        assert!(!ChannelMap::invalid().is_valid());
        assert_eq!(ChannelMap::default(), ChannelMap::invalid());
        assert_eq!(ChannelMap::new([Channel::FrontCenter]), ChannelMap::mono());
        assert_ne!(
            ChannelMap::stereo(),
            ChannelMap::new([Channel::FrontRight, Channel::FrontLeft])
        );
        assert_ne!(ChannelMap::stereo(), ChannelMap::mono());
    }

    #[test]
    #[should_panic(expected = "assertion failed: index < self.channel_count()")]
    fn reading_past_the_channel_count_fails() {
        ChannelMap::stereo().channel_at(2);
    }

    #[test]
    #[should_panic(expected = "assertion failed: channels.len() <= Self::capacity()")]
    fn maps_hold_no_more_than_their_capacity() {
        ChannelMap::from_slice(&[Channel::FrontLeft; 22]);
    }

    #[test]
    fn maps_are_formatted_by_name_or_by_channel() {
        assert_eq!(ChannelMap::quadrophonic().to_string(), "quadrophonic");
        assert_eq!(ChannelMap::invalid().to_string(), "[  ]");
        assert_eq!(
            ChannelMap::new([Channel::Unknown, Channel::TopSideRight, Channel::BackCenter]).to_string(),
            "[ None, TopSideRight, BackCenter ]"
        );
        assert_eq!(format!("{:>12}", Channel::FrontLeft), "   FrontLeft");
    }
}
