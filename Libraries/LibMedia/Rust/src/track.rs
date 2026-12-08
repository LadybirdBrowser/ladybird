/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022, Gregory Bertilson <zaggy1024@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::codec_parameters::ParsedCodec;
use crate::color::color_metadata::ColorMetadata;
use crate::track_type::TrackType;
use ak::Utf16View;
use libaudio_rust::channel_map::{Channel, ChannelMap};
use libaudio_rust::sample_specification::SampleSpecification;
use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder, Utf16String};
use std::hash::{Hash, Hasher};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VideoData {
    pub pixel_width: u64,
    pub pixel_height: u64,
    pub color_metadata: ColorMetadata,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioData {
    pub sample_specification: SampleSpecification,
}

// Derived from the "kind" attributes in:
// https://dev.w3.org/html5/html-sourcing-inband-tracks/
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Kind {
    None,
    Alternative,
    Captions,
    Descriptions,
    Main,
    MainDesc,
    Metadata,
    Sign,
    Subtitles,
    Translation,
    Commentary,
}

#[derive(Clone, Copy, Debug)]
enum TrackData {
    None,
    Video(VideoData),
    Audio(AudioData),
}

#[derive(Clone, Debug)]
pub struct Track {
    parsed_codec: ParsedCodec,
    r#type: TrackType,
    kind: Kind,
    identifier: usize,
    label: Utf16String,
    language: Utf16String,
    track_data: TrackData,
}

impl Track {
    pub fn new(r#type: TrackType, identifier: usize, kind: Kind, label: Utf16String, language: Utf16String) -> Self {
        let mut track = Self {
            parsed_codec: ParsedCodec::new(CodecID::Unknown),
            r#type,
            kind,
            identifier,
            label,
            language,
            track_data: TrackData::None,
        };
        match track.r#type {
            TrackType::Video => {
                track.track_data = TrackData::Video(VideoData::default());
            }
            TrackType::Audio => {
                track.track_data = TrackData::Audio(AudioData::default());
            }
            _ => {}
        }
        track
    }

    pub fn parsed_codec(&self) -> &ParsedCodec {
        &self.parsed_codec
    }

    pub fn set_parsed_codec(&mut self, parsed_codec: ParsedCodec) {
        self.parsed_codec = parsed_codec;
    }

    pub fn r#type(&self) -> TrackType {
        self.r#type
    }

    pub fn identifier(&self) -> usize {
        self.identifier
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn label(&self) -> &Utf16String {
        &self.label
    }

    pub fn language(&self) -> &Utf16String {
        &self.language
    }

    pub fn set_video_data(&mut self, data: VideoData) {
        assert!(self.r#type == TrackType::Video);
        self.track_data = TrackData::Video(data);
    }

    pub fn video_data(&self) -> &VideoData {
        assert!(self.r#type == TrackType::Video);
        match &self.track_data {
            TrackData::Video(video) => video,
            _ => unreachable!(),
        }
    }

    pub fn set_audio_data(&mut self, data: AudioData) {
        assert!(self.r#type == TrackType::Audio);
        self.track_data = TrackData::Audio(data);
    }

    pub fn audio_data(&self) -> &AudioData {
        assert!(self.r#type == TrackType::Audio);
        match &self.track_data {
            TrackData::Audio(audio) => audio,
            _ => unreachable!(),
        }
    }
}

impl PartialEq for Track {
    fn eq(&self, other: &Self) -> bool {
        self.r#type == other.r#type && self.identifier == other.identifier
    }
}

impl Eq for Track {}

impl Hash for Track {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (self.r#type as u32).hash(state);
        (self.identifier as u32).hash(state);
    }
}

pub const fn track_kind_to_string(kind: Kind) -> Utf16View<'static> {
    match kind {
        Kind::None => Utf16View::Latin1(b""),
        Kind::Alternative => Utf16View::Latin1(b"alternative"),
        Kind::Captions => Utf16View::Latin1(b"captions"),
        Kind::Descriptions => Utf16View::Latin1(b"descriptions"),
        Kind::Main => Utf16View::Latin1(b"main"),
        Kind::MainDesc => Utf16View::Latin1(b"maindesc"),
        Kind::Metadata => Utf16View::Latin1(b"metadata"),
        Kind::Sign => Utf16View::Latin1(b"sign"),
        Kind::Subtitles => Utf16View::Latin1(b"subtitles"),
        Kind::Translation => Utf16View::Latin1(b"translation"),
        Kind::Commentary => Utf16View::Latin1(b"commentary"),
    }
}

// The receiving process does not decode, so the track's codec stays behind.
impl Encode for Track {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&(self.r#type() as u8))?;
        encoder.encode(&(self.identifier() as u64))?;
        encoder.encode(&(self.kind() as u8))?;
        encoder.encode(self.label())?;
        encoder.encode(self.language())?;
        match self.r#type() {
            TrackType::Video => {
                let video_data = self.video_data();
                encoder.encode(&video_data.pixel_width)?;
                encoder.encode(&video_data.pixel_height)?;
                encoder.encode(&video_data.color_metadata)?;
            }
            TrackType::Audio => {
                let sample_specification = &self.audio_data().sample_specification;
                encoder.encode(&sample_specification.sample_rate())?;
                let channel_map = sample_specification.channel_map();
                encoder.encode(&channel_map.channel_count())?;
                for i in 0..channel_map.channel_count() {
                    encoder.encode(&(channel_map.channel_at(i) as u8))?;
                }
            }
            TrackType::Subtitles | TrackType::Unknown => {}
        }
        Ok(())
    }
}

impl Decode for Track {
    const MIN_ENCODED_SIZE: usize =
        size_of::<u8>() + size_of::<u64>() + size_of::<u8>() + 2 * Utf16String::MIN_ENCODED_SIZE;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let r#type = decoder.decode::<u8>()?;
        if r#type > TrackType::Unknown as u8 {
            return Err(DecodeError::InvalidValue("IPC: Invalid track type"));
        }
        let r#type = match r#type {
            0 => TrackType::Video,
            1 => TrackType::Audio,
            2 => TrackType::Subtitles,
            3 => TrackType::Unknown,
            _ => unreachable!(),
        };
        let identifier = decoder.decode::<u64>()?;
        let kind = decoder.decode::<u8>()?;
        if kind > Kind::Commentary as u8 {
            return Err(DecodeError::InvalidValue("IPC: Invalid track kind"));
        }
        let kind = match kind {
            0 => Kind::None,
            1 => Kind::Alternative,
            2 => Kind::Captions,
            3 => Kind::Descriptions,
            4 => Kind::Main,
            5 => Kind::MainDesc,
            6 => Kind::Metadata,
            7 => Kind::Sign,
            8 => Kind::Subtitles,
            9 => Kind::Translation,
            10 => Kind::Commentary,
            _ => unreachable!(),
        };
        let label = decoder.decode::<Utf16String>()?;
        let language = decoder.decode::<Utf16String>()?;

        let mut track = Track::new(r#type, identifier as usize, kind, label, language);
        match r#type {
            TrackType::Video => {
                let video_data = VideoData {
                    pixel_width: decoder.decode::<u64>()?,
                    pixel_height: decoder.decode::<u64>()?,
                    color_metadata: decoder.decode::<ColorMetadata>()?,
                };
                track.set_video_data(video_data);
            }
            TrackType::Audio => {
                let sample_rate = decoder.decode::<u32>()?;
                let channel_count = decoder.decode::<u8>()?;
                if usize::from(channel_count) > ChannelMap::capacity() {
                    return Err(DecodeError::InvalidValue("IPC: Too many audio channels"));
                }
                let mut channels = Vec::with_capacity(ChannelMap::capacity());
                for _ in 0..channel_count {
                    let channel = decoder.decode::<u8>()?;
                    if channel >= Channel::Count as u8 {
                        return Err(DecodeError::InvalidValue("IPC: Invalid audio channel"));
                    }
                    channels.push(Channel::try_from(channel).expect("the channel is below the count"));
                }
                track.set_audio_data(AudioData {
                    sample_specification: SampleSpecification::new(sample_rate, ChannelMap::from_slice(&channels)),
                });
            }
            TrackType::Subtitles | TrackType::Unknown => {}
        }
        Ok(track)
    }
}

#[cfg(test)]
mod tests;
