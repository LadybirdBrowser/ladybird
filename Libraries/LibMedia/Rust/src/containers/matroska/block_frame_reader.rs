/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2021, Hunter Salyer <thefalsehonesty@gmail.com>
 * Copyright (c) 2022-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::document::{
    Block, Lacing, TrackEntry, TrackType, codec_id_from_matroska_track_entry, track_has_alpha_in_block_additions,
};
use super::reader::Reader;
use super::streamer::Streamer;
use crate::codec_id::CodecID;
use crate::codecs::audio_packet_duration_parser::AudioPacketDurationParser;
use crate::coded_frame::CodedFrame;
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr, try_copy_bytes};
use crate::frame_flags::FrameFlags;
use crate::readonly_bytes_cursor::ReadonlyBytesCursor;
use ak::math::clamp_to;
use ak::time::Duration;
use std::sync::Arc;

#[derive(Clone)]
pub struct BlockFrameReader {
    entry: Arc<TrackEntry>,
    codec: CodecID,
    timestamp_precision: Duration,
    default_duration: Option<Duration>,
    packet_duration_parser: AudioPacketDurationParser,
    next_audio_timestamp: Option<Duration>,
    needs_codec_configuration: bool,
}

impl BlockFrameReader {
    pub fn new(entry: Arc<TrackEntry>, segment_tick: Duration) -> Self {
        let codec = codec_id_from_matroska_track_entry(&entry);
        let packet_duration_parser = match (codec, entry.audio_track()) {
            (CodecID::U8 | CodecID::S16LE | CodecID::S24LE | CodecID::S32LE | CodecID::F32LE, Some(audio)) => {
                let bytes = audio.channels.checked_mul(audio.bit_depth >> 3).unwrap_or(0);
                AudioPacketDurationParser::pcm(usize::try_from(bytes).unwrap_or(0), audio.sampling_frequency as u32)
            }
            // Invalid initialization data leaves the durations unknown here, and fails when decoding.
            _ => AudioPacketDurationParser::create(codec, entry.codec_private_data()).unwrap_or_default(),
        };

        Self {
            default_duration: (entry.default_duration() != 0)
                .then(|| Duration::from_nanoseconds(clamp_to::<i64, _>(entry.default_duration()))),
            timestamp_precision: Duration::from_nanoseconds(clamp_to::<i64, _>(
                (segment_tick.to_nanoseconds() as f64 * entry.timestamp_scale()).ceil(),
            )),
            entry,
            codec,
            packet_duration_parser,
            next_audio_timestamp: None,
            needs_codec_configuration: true,
        }
    }

    pub fn round_default_duration_to_timestamp_precision(&mut self) {
        if let Some(duration) = self.default_duration {
            let nanos = duration.to_nanoseconds();
            if let Some(remainder) = nanos.checked_rem(self.timestamp_precision.to_nanoseconds()) {
                self.default_duration = (nanos > remainder).then(|| duration - Duration::from_nanoseconds(remainder));
            }
        }
    }

    pub fn reset(&mut self) {
        self.packet_duration_parser.reset();
        self.next_audio_timestamp = None;
    }

    pub fn request_codec_configuration(&mut self) {
        self.needs_codec_configuration = true;
    }

    fn block_timestamp(&self, block: &Block) -> DecoderErrorOr<Duration> {
        let timestamp = block
            .timestamp()
            .ok_or_else(|| DecoderError::corrupted("Block belongs to an unknown track"))?;
        if let Some(expected) = self.next_audio_timestamp {
            // A muxer can round either way, but a whole tick cannot be a rounding error.
            if timestamp > expected - self.timestamp_precision && timestamp < expected + self.timestamp_precision {
                return Ok(expected);
            }
        }
        Ok(timestamp)
    }

    fn note_block_end(&mut self, start: Duration, end: Duration) {
        if self.entry.track_type() == TrackType::Audio {
            self.next_audio_timestamp = (end > start).then_some(end);
        }
    }

    pub fn read_frames(&mut self, streamer: &mut Streamer<'_>, block: &Block) -> DecoderErrorOr<Vec<CodedFrame>> {
        let start = self.block_timestamp(block)?;
        let mut timestamp = start;
        let mut flags = if block.only_keyframes() {
            FrameFlags::Keyframe
        } else {
            FrameFlags::None
        };
        let mut alpha = if track_has_alpha_in_block_additions(&self.entry) {
            flags |= FrameFlags::AlphaIsCodedBesidePictures;
            Reader::read_alpha_of_block(streamer, block)?
        } else {
            None
        };
        let mut configuration = self
            .needs_codec_configuration
            .then(|| try_copy_bytes(self.entry.codec_private_data()))
            .transpose()?;
        streamer.seek_to_position(block.data_position())?;
        let laced_sizes;
        let sizes = if block.lacing() == Lacing::None {
            &[block.data_size()][..]
        } else {
            laced_sizes = Self::read_laced_sizes(streamer, block)?;
            &laced_sizes
        };
        let mut parser = self.packet_duration_parser;
        let declared_duration = if block.lacing() == Lacing::None {
            block.duration().or(self.default_duration)
        } else if parser.parses_durations() {
            None
        } else {
            self.default_duration
        };
        let mut frames = Vec::with_capacity(sizes.len());
        for &size in sizes {
            let data = streamer.read_raw_octets(size)?;
            let duration = match declared_duration {
                Some(duration) => {
                    if parser.needs_packet_history() {
                        parser.update_packet_history(&mut ReadonlyBytesCursor::new(&data), size);
                    }
                    duration
                }
                None if parser.parses_durations() => {
                    parser.parse_duration(&mut ReadonlyBytesCursor::new(&data), size)?
                }
                None => Duration::zero(),
            };
            if duration.is_zero() && block.lacing() != Lacing::None {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::NotImplemented,
                    "Cannot determine the duration of a laced Matroska frame",
                ));
            }
            let mut frame = CodedFrame::new(
                self.codec,
                timestamp,
                timestamp,
                duration,
                flags,
                data,
                configuration.take(),
            );
            frame.set_maximum_scene_luminance(block.maximum_scene_luminance());
            if let Some(alpha) = alpha.take() {
                frame.set_alpha_data(alpha);
            }
            frames.push(frame);
            timestamp += duration;
        }
        self.packet_duration_parser = parser;
        self.needs_codec_configuration = false;
        self.note_block_end(start, timestamp);
        Ok(frames)
    }

    pub(super) fn buffered_block_end(
        &mut self,
        streamer: &mut Streamer<'_>,
        block: &Block,
    ) -> DecoderErrorOr<Duration> {
        let start = self.block_timestamp(block)?;
        let end = start + self.buffered_duration(streamer, block)?;
        self.note_block_end(start, end);
        Ok(end)
    }

    fn buffered_duration(&mut self, streamer: &mut Streamer<'_>, block: &Block) -> DecoderErrorOr<Duration> {
        if block.lacing() == Lacing::None {
            if let Some(duration) = block.duration().or(self.default_duration) {
                if self.packet_duration_parser.needs_packet_history() {
                    streamer.seek_to_position(block.data_position())?;
                    self.packet_duration_parser
                        .update_packet_history(streamer.cursor(), block.data_size());
                }
                return Ok(duration);
            }
            if !self.packet_duration_parser.parses_durations() {
                return Ok(Duration::zero());
            }
            streamer.seek_to_position(block.data_position())?;
            return self
                .packet_duration_parser
                .parse_duration(streamer.cursor(), block.data_size());
        }
        streamer.seek_to_position(block.data_position())?;
        let sizes = Self::read_laced_sizes(streamer, block)?;
        let mut duration = Duration::zero();
        for size in sizes {
            if !self.packet_duration_parser.parses_durations() {
                duration += self.default_duration.unwrap_or(Duration::zero());
                continue;
            }
            let position = streamer.position();
            duration += self.packet_duration_parser.parse_duration(streamer.cursor(), size)?;
            streamer.seek_to_position(
                position
                    .checked_add(size)
                    .ok_or_else(|| DecoderError::corrupted("Lace exceeds block"))?,
            )?;
        }
        if self.entry.track_type() == TrackType::Audio {
            return Ok(duration);
        }
        Ok(block.duration().unwrap_or(duration))
    }

    fn read_laced_sizes(streamer: &mut Streamer<'_>, block: &Block) -> DecoderErrorOr<Vec<usize>> {
        if block.lacing() == Lacing::EBML {
            let frames_start_position = streamer.position();
            let frame_count = i32::from(streamer.read_octet()?).wrapping_add(1);
            let mut frame_sizes: Vec<u64> = Vec::with_capacity(frame_count as usize);

            let mut frame_size_sum: u64 = 0;
            let mut previous_frame_size: u64;
            let first_frame_size = streamer.read_variable_size_integer()?;
            frame_sizes.push(first_frame_size);
            frame_size_sum = frame_size_sum.wrapping_add(first_frame_size);
            previous_frame_size = first_frame_size;

            for _ in 0..frame_count.wrapping_sub(2) {
                let frame_size_difference = streamer.read_variable_size_signed_integer()?;
                let Some(frame_size) = previous_frame_size.checked_add_signed(frame_size_difference) else {
                    return Err(DecoderError::corrupted("Laced frame size is negative"));
                };
                let Some(new_frame_size_sum) = frame_size_sum.checked_add(frame_size) else {
                    return Err(DecoderError::corrupted("Laced frame sizes exceed the block size"));
                };
                frame_sizes.push(frame_size);
                frame_size_sum = new_frame_size_sum;
                previous_frame_size = frame_size;
            }
            let lacing_header_size = streamer.position().wrapping_sub(frames_start_position) as u64;
            let last_frame_size = (block.data_size() as u64)
                .checked_sub(lacing_header_size)
                .and_then(|laced_data_size| laced_data_size.checked_sub(frame_size_sum));
            let Some(last_frame_size) = last_frame_size else {
                return Err(DecoderError::corrupted("Laced frame sizes exceed the block size"));
            };
            frame_sizes.push(last_frame_size);

            Ok(frame_sizes.into_iter().map(|size| size as usize).collect())
        } else if block.lacing() == Lacing::FixedSize {
            let frame_count = i32::from(streamer.read_octet()?).wrapping_add(1);
            let Some(frames_data_size) = block.data_size().checked_sub(1) else {
                return Err(DecoderError::corrupted(
                    "Block with fixed-size frames has no frame count",
                ));
            };
            if frames_data_size.checked_rem(frame_count as usize).unwrap() != 0 {
                return Err(DecoderError::corrupted(
                    "Block with fixed-size frames has non-divisible size",
                ));
            }
            let individual_frame_size = frames_data_size.checked_div(frame_count as usize).unwrap();
            Ok(vec![individual_frame_size; frame_count as usize])
        } else {
            assert_eq!(block.lacing(), Lacing::XIPH);
            let frames_start_position = streamer.position();

            let frame_count_minus_one = streamer.read_octet()?;

            let mut frame_sizes: Vec<usize> = Vec::with_capacity(usize::from(frame_count_minus_one));
            for _ in 0..frame_count_minus_one {
                let mut frame_size: usize = 0;
                loop {
                    let octet = streamer.read_octet()?;
                    let Some(new_frame_size) = frame_size.checked_add(usize::from(octet)) else {
                        return Err(DecoderError::corrupted("Laced frame size is too large"));
                    };
                    frame_size = new_frame_size;
                    if octet < 255 {
                        break;
                    }
                }
                frame_sizes.push(frame_size);
            }

            let lacing_header_size = streamer.position().wrapping_sub(frames_start_position);
            let Some(frame_size_sum) = frame_sizes
                .iter()
                .try_fold(0usize, |sum, &frame_size| sum.checked_add(frame_size))
            else {
                return Err(DecoderError::corrupted("Laced frame sizes exceed the block size"));
            };
            let last_frame_size = block
                .data_size()
                .checked_sub(lacing_header_size)
                .and_then(|laced_data_size| laced_data_size.checked_sub(frame_size_sum));
            let Some(last_frame_size) = last_frame_size else {
                return Err(DecoderError::corrupted("Laced frame sizes exceed the block size"));
            };

            frame_sizes.push(last_frame_size);
            Ok(frame_sizes)
        }
    }
}
