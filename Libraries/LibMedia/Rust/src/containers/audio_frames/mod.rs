/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Streams of nothing but audio frames, each of which begins with a header that says how long it is, such as those of
//! MP3 and ADTS files.

use crate::codec_id::CodecID;
use crate::codec_parameters::ParsedCodec;
use crate::container_id::ContainerID;
use crate::decoder_error::DecoderErrorOr;
use crate::media_stream::MediaStreamCursor;
use ak::time::Duration;
use std::fmt::Debug;

pub mod demuxer;
pub mod reader;

#[derive(Clone, Copy, Debug, Default)]
pub struct AudioTiming {
    pub delay: Duration,
    pub seek_preroll: Duration,
    pub output_end: Option<Duration>,
}

impl AudioTiming {
    pub fn presented_duration(&self, coded_duration: Duration) -> Duration {
        if let Some(end) = self.output_end {
            return end;
        }
        if coded_duration == Duration::max() {
            return coded_duration;
        }
        (coded_duration - self.delay).max(Duration::zero())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct StreamInfo {
    pub sample_count: Option<u64>,
    pub byte_count: Option<u32>,
    pub timing: AudioTiming,
}

/// The header of a frame, which decides the format of the stream.
pub trait FrameHeader: Copy + Debug + Default + Send + Sync + 'static {
    const DEMUXER_NAME: &'static str;
    const CONTAINER_ID: ContainerID;
    const CODEC_ID: CodecID;

    /// The size of the header in bytes, at most reader::MAXIMUM_HEADER_SIZE.
    const SIZE: usize;
    /// How many bytes of frames to scan for the bitrate that the duration of a stream is estimated from.
    const BITRATE_SCAN_BYTE_COUNT: usize;

    fn has_sync_code(value: u16) -> bool;
    fn parse(bytes: &[u8]) -> Option<Self>;

    fn sample_rate(&self) -> u32;
    fn channel_count(&self) -> u8;
    fn sample_count(&self) -> u16;
    fn frame_byte_size(&self) -> u16;

    fn default_timing(&self) -> AudioTiming {
        AudioTiming::default()
    }

    /// Whether the two agree on what holds for all the frames of a stream.
    fn describes_the_same_stream_as(&self, other: &Self) -> bool;

    /// Where the data that a decoder takes begins in the frame.
    fn payload_offset(&self) -> usize {
        0
    }

    /// What the first frame of the stream, which begins at the position, says about the whole stream instead of
    /// carrying audio.
    fn read_stream_info<Cursor: MediaStreamCursor + ?Sized>(
        &self,
        _cursor: &mut Cursor,
        _position: usize,
    ) -> DecoderErrorOr<Option<StreamInfo>> {
        Ok(None)
    }

    /// The codec of the stream, and the configuration that its decoder needs beyond the frames themselves.
    fn codec(&self) -> DecoderErrorOr<(ParsedCodec, Box<[u8]>)>;
}
