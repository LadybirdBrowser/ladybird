/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::time::Duration;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::container_id::ContainerID;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::media_stream::MediaStreamCursor;
use libmedia_rust::track::Track;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SegmentType {
    Incomplete,
    Unknown,
    InitializationSegment,
    MediaSegment,
}

pub struct DemuxedCodedFrame {
    pub track_number: u64,
    pub coded_frame: CodedFrame,
}

#[derive(Default)]
pub struct ParseMediaSegmentResult {
    pub completed_segment: bool,
    pub coded_frames: Vec<DemuxedCodedFrame>,
}

// Parsing an element only once all of it is buffered keeps each append from parsing it again from the start.
pub fn wait_until_buffered_to(cursor: &dyn MediaStreamCursor, end_position: usize) -> DecoderErrorOr<()> {
    if cursor.size().is_some_and(|size| size < end_position as u64) {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::EndOfStream,
            "The element is not buffered to its end yet",
        ));
    }
    Ok(())
}

// https://w3c.github.io/media-source/#sourcebuffer-segment-parser-loop
// ByteStreamParser abstracts the format-specific parsing that the segment parser loop requires.
// All methods operate on a MediaStreamCursor which which will be used to determine what the last read data was when
// the loop needs to remove data from the input buffer.
pub trait ByteStreamParser: Send {
    fn skip_ignored_bytes(&mut self, cursor: &mut dyn MediaStreamCursor) -> DecoderErrorOr<()>;
    fn sniff_segment_type(&mut self, cursor: &mut dyn MediaStreamCursor) -> DecoderErrorOr<SegmentType>;
    fn parse_initialization_segment(&mut self, cursor: &mut dyn MediaStreamCursor) -> DecoderErrorOr<()>;
    fn parse_media_segment(&mut self, cursor: &mut dyn MediaStreamCursor) -> DecoderErrorOr<ParseMediaSegmentResult>;
    fn reset_parser_state(&mut self);

    fn container_id(&self) -> ContainerID;

    fn duration(&self) -> Option<Duration>;

    fn video_tracks(&self) -> &[Track];
    fn audio_tracks(&self) -> &[Track];
    fn text_tracks(&self) -> &[Track];
}
