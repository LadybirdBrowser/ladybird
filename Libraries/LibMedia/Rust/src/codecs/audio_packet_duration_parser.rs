/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::codecs::{flac, opus, vorbis};
use crate::decoder_error::{DecoderError, DecoderErrorOr};
use crate::media_stream::MediaStreamCursor;
use crate::readonly_bytes_cursor::ReadonlyBytesCursor;
use ak::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Implementation {
    Opus(opus::PacketDurationParser),
    Vorbis(vorbis::PacketDurationParser),
    Flac(flac::PacketDurationParser),
}

// Reads the duration of coded audio frames in decode order. Must be reset when a discontinuity occurs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioPacketDurationParser {
    implementation: Option<Implementation>,
}

impl AudioPacketDurationParser {
    pub fn create(codec_id: CodecID, codec_initialization_data: &[u8]) -> DecoderErrorOr<AudioPacketDurationParser> {
        match codec_id {
            CodecID::Opus => Ok(AudioPacketDurationParser::new(Implementation::Opus(
                opus::PacketDurationParser,
            ))),
            CodecID::Vorbis => Ok(AudioPacketDurationParser::new(Implementation::Vorbis(
                vorbis::PacketDurationParser::create(codec_initialization_data)?,
            ))),
            CodecID::FLAC => Ok(AudioPacketDurationParser::new(Implementation::Flac(
                flac::PacketDurationParser::create(codec_initialization_data)?,
            ))),
            _ => Ok(AudioPacketDurationParser::default()),
        }
    }

    fn new(implementation: Implementation) -> Self {
        Self {
            implementation: Some(implementation),
        }
    }

    pub fn parses_durations(&self) -> bool {
        self.implementation.is_some()
    }

    fn samples_per_second(&self) -> u32 {
        match self.implementation.as_ref().unwrap() {
            Implementation::Opus(_) => opus::PacketDurationParser::samples_per_second(),
            Implementation::Vorbis(implementation) => implementation.samples_per_second(),
            Implementation::Flac(implementation) => implementation.samples_per_second(),
        }
    }

    pub fn parse_duration_in_samples(
        &mut self,
        cursor: &mut dyn MediaStreamCursor,
        packet_size: usize,
    ) -> DecoderErrorOr<u32> {
        match &mut self.implementation {
            None => Err(DecoderError::not_implemented()),
            Some(Implementation::Opus(_)) => opus::PacketDurationParser::parse_duration_in_samples(cursor, packet_size),
            Some(Implementation::Vorbis(implementation)) => {
                implementation.parse_duration_in_samples(cursor, packet_size)
            }
            Some(Implementation::Flac(_)) => flac::PacketDurationParser::parse_duration_in_samples(cursor, packet_size),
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
            Some(Implementation::Opus(_)) => opus::PacketDurationParser::reset(),
            Some(Implementation::Vorbis(implementation)) => implementation.reset(),
            Some(Implementation::Flac(_)) => flac::PacketDurationParser::reset(),
        }
    }
}

#[cfg(test)]
mod tests;
