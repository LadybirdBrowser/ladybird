/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::codecs::{aac, flac, opus, vorbis};
use crate::containers::audio_frames::FrameHeader as _;
use crate::containers::mp3::frame_header::FrameHeader;
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::media_stream::{MediaStreamCursor, MediaStreamCursorExtensions};
use crate::readonly_bytes_cursor::ReadonlyBytesCursor;
use ak::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::upper_case_acronyms)]
enum Implementation {
    AAC { samples: u32, rate: u32 },
    MP3 { rate: u32 },
    PCM { bytes_per_frame: usize, rate: u32 },
    Opus(opus::PacketDurationParser),
    Vorbis(vorbis::PacketDurationParser),
    FLAC(flac::PacketDurationParser),
}

// Reads the duration of coded audio frames in decode order. Must be reset when a discontinuity occurs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioPacketDurationParser {
    implementation: Option<Implementation>,
}

impl AudioPacketDurationParser {
    pub fn create(codec_id: CodecID, codec_initialization_data: &[u8]) -> DecoderErrorOr<AudioPacketDurationParser> {
        match codec_id {
            CodecID::AAC => Ok(aac::packet_samples_and_rate(codec_initialization_data)
                .map(|(samples, rate)| Self::new(Implementation::AAC { samples, rate }))
                .unwrap_or_default()),
            CodecID::MP3 => Ok(Self::new(Implementation::MP3 { rate: 0 })),
            CodecID::Opus => Ok(AudioPacketDurationParser::new(Implementation::Opus(
                opus::PacketDurationParser,
            ))),
            CodecID::Vorbis => Ok(AudioPacketDurationParser::new(Implementation::Vorbis(
                vorbis::PacketDurationParser::create(codec_initialization_data)?,
            ))),
            CodecID::FLAC => Ok(AudioPacketDurationParser::new(Implementation::FLAC(
                flac::PacketDurationParser::create(codec_initialization_data)?,
            ))),
            _ => Ok(AudioPacketDurationParser::default()),
        }
    }

    pub fn pcm(bytes_per_frame: usize, rate: u32) -> Self {
        if bytes_per_frame == 0 || rate == 0 {
            return Self::default();
        }
        Self::new(Implementation::PCM { bytes_per_frame, rate })
    }

    fn new(implementation: Implementation) -> Self {
        Self {
            implementation: Some(implementation),
        }
    }

    pub fn parses_durations(&self) -> bool {
        self.implementation.is_some()
    }

    pub(crate) fn needs_packet_history(&self) -> bool {
        matches!(self.implementation, Some(Implementation::Vorbis(_)))
    }

    pub(crate) fn update_packet_history(&mut self, cursor: &mut dyn MediaStreamCursor, packet_size: usize) {
        if self.parse_duration_in_samples(cursor, packet_size).is_err() {
            self.reset();
        }
    }

    fn samples_per_second(&self) -> u32 {
        match self.implementation.as_ref().unwrap() {
            Implementation::AAC { rate, .. } => *rate,
            Implementation::MP3 { rate } => *rate,
            Implementation::PCM { rate, .. } => *rate,
            Implementation::Opus(_) => opus::PacketDurationParser::samples_per_second(),
            Implementation::Vorbis(implementation) => implementation.samples_per_second(),
            Implementation::FLAC(implementation) => implementation.samples_per_second(),
        }
    }

    pub fn parse_duration_in_samples(
        &mut self,
        cursor: &mut dyn MediaStreamCursor,
        packet_size: usize,
    ) -> DecoderErrorOr<u32> {
        match &mut self.implementation {
            None => Err(DecoderError::not_implemented()),
            Some(Implementation::AAC { samples, .. }) => Ok(*samples),
            Some(Implementation::PCM { bytes_per_frame, .. }) => {
                if !packet_size.is_multiple_of(*bytes_per_frame) {
                    return Err(DecoderError::corrupted("Incomplete PCM sample frame"));
                }
                u32::try_from(packet_size.checked_div(*bytes_per_frame).unwrap())
                    .map_err(|_| DecoderError::corrupted("PCM packet too large"))
            }
            Some(Implementation::MP3 { rate }) => {
                if packet_size < FrameHeader::SIZE {
                    return Err(DecoderError::corrupted("Truncated MPEG audio header"));
                }
                let bytes = crate::decoder_try!(
                    DecoderErrorCategory::Corrupted,
                    cursor.read_array::<{ FrameHeader::SIZE }>()
                );
                let header =
                    FrameHeader::parse(&bytes).ok_or_else(|| DecoderError::corrupted("Invalid MPEG audio header"))?;
                *rate = header.sample_rate;
                Ok(u32::from(header.sample_count))
            }
            Some(Implementation::Opus(_)) => opus::PacketDurationParser::parse_duration_in_samples(cursor, packet_size),
            Some(Implementation::Vorbis(implementation)) => {
                implementation.parse_duration_in_samples(cursor, packet_size)
            }
            Some(Implementation::FLAC(_)) => flac::PacketDurationParser::parse_duration_in_samples(cursor, packet_size),
        }
    }

    pub fn parse_duration_in_samples_of_packet(&mut self, packet: &[u8]) -> DecoderErrorOr<u32> {
        let mut cursor = ReadonlyBytesCursor::new(packet);
        self.parse_duration_in_samples(&mut cursor, packet.len())
    }

    pub fn parse_duration(
        &mut self,
        cursor: &mut dyn MediaStreamCursor,
        packet_size: usize,
    ) -> DecoderErrorOr<Duration> {
        Ok(Duration::from_time_units(
            i64::from(self.parse_duration_in_samples(cursor, packet_size)?),
            1,
            self.samples_per_second(),
        ))
    }

    pub fn reset(&mut self) {
        match &mut self.implementation {
            None => {}
            Some(Implementation::AAC { .. }) => {}
            Some(Implementation::MP3 { .. }) => {}
            Some(Implementation::PCM { .. }) => {}
            Some(Implementation::Opus(_)) => opus::PacketDurationParser::reset(),
            Some(Implementation::Vorbis(implementation)) => implementation.reset(),
            Some(Implementation::FLAC(_)) => flac::PacketDurationParser::reset(),
        }
    }
}

#[cfg(test)]
mod tests;
