/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2021, Hunter Salyer <thefalsehonesty@gmail.com>
 * Copyright (c) 2022-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::document::{Block, Cluster, CueTrackPosition, Lacing};
use super::element_ids::{BLOCK_GROUP_ID, CLUSTER_ELEMENT_ID, SEGMENT_ELEMENT_ID, SIMPLE_BLOCK_ID};
use super::reader::Reader;
use super::streamer::Streamer;
use super::track_block_context::TrackBlockContexts;
use crate::decoder_error::{DecoderError, DecoderErrorOr};
use crate::media_stream::MediaStreamCursor;
use ak::dbgln;
use ak::time::Duration;

const MATROSKA_DEBUG: bool = false;
const MATROSKA_TRACE_DEBUG: bool = false;

#[derive(Clone, Copy, Debug)]
pub struct TrackCuePoint {
    pub timestamp: Duration,
    pub position: CueTrackPosition,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CuePointTarget {
    Cluster,
    Block,
}

pub type Frames = Vec<Box<[u8]>>;

// Every read goes through the cursor passed in, which must be the one the iterator was created with.
#[derive(Clone, Debug)]
pub struct SampleIterator {
    pub(super) track_number: Option<u64>,
    pub(super) track_block_contexts: TrackBlockContexts,
    segment_timestamp_scale: u64,
    segment_contents_position: usize,

    // Must always point to an element ID or the end of the stream.
    position: usize,

    last_timestamp: Option<Duration>,

    current_cluster: Option<Cluster>,
}

impl SampleIterator {
    pub(super) fn new(
        track_number: Option<u64>,
        track_contexts: TrackBlockContexts,
        timestamp_scale: u64,
        segment_contents_position: usize,
        position: usize,
    ) -> Self {
        Self {
            track_number,
            track_block_contexts: track_contexts,
            segment_timestamp_scale: timestamp_scale,
            segment_contents_position,
            position,
            last_timestamp: None,
            current_cluster: None,
        }
    }

    pub fn next_block(&mut self, stream_cursor: &mut dyn MediaStreamCursor) -> DecoderErrorOr<Block> {
        let mut streamer = Streamer::new(stream_cursor);
        streamer.seek_to_position(self.position)?;

        let mut block: Option<Block> = None;

        loop {
            let element_position = streamer.position();
            let element_id = streamer.read_element_id()?;
            if MATROSKA_TRACE_DEBUG {
                dbgln!(
                    "Iterator found element with ID {:#010x} at offset {} within the segment.",
                    element_id,
                    element_position
                );
            }

            let track_number = self.track_number;
            let mut maybe_set_block = |candidate_block: Block| {
                if track_number.is_some_and(|track_number| candidate_block.track_number() != track_number) {
                    return;
                }
                block = Some(candidate_block);
            };

            if element_id == CLUSTER_ELEMENT_ID {
                if MATROSKA_DEBUG {
                    dbgln!("  Iterator is parsing new cluster.");
                }
                self.current_cluster = Some(Reader::parse_cluster_element(
                    &mut streamer,
                    self.segment_timestamp_scale,
                )?);
            } else if element_id == SIMPLE_BLOCK_ID {
                if let Some(current_cluster) = &self.current_cluster {
                    if MATROSKA_TRACE_DEBUG {
                        dbgln!("  Iterator is parsing a new simple block.");
                    }
                    let candidate_block = Reader::parse_simple_block(
                        &mut streamer,
                        current_cluster.timestamp(),
                        self.segment_timestamp_scale,
                        &mut self.track_block_contexts,
                    )?;
                    maybe_set_block(candidate_block);
                } else {
                    dbgln!("  Iterator encountered a simple block before parsing a Cluster.");
                    streamer.read_unknown_element()?;
                }
            } else if element_id == BLOCK_GROUP_ID {
                if let Some(current_cluster) = &self.current_cluster {
                    if MATROSKA_TRACE_DEBUG {
                        dbgln!("  Iterator is parsing a new block group.");
                    }
                    let candidate_block = Reader::parse_block_group(
                        &mut streamer,
                        current_cluster.timestamp(),
                        self.segment_timestamp_scale,
                        &mut self.track_block_contexts,
                    )?;
                    maybe_set_block(candidate_block);
                } else {
                    dbgln!("  Iterator encountered a BlockGroup before parsing a Cluster.");
                    streamer.read_unknown_element()?;
                }
            } else if element_id == SEGMENT_ELEMENT_ID {
                dbgln!("Malformed file, found a segment element within the root segment element. Jumping into it.");
                let _segment_size = streamer.read_variable_size_integer()?;
            } else {
                if MATROSKA_TRACE_DEBUG {
                    dbgln!("  Iterator is skipping unknown element with ID {:#010x}.", element_id);
                }
                streamer.read_unknown_element()?;
            }

            self.position = streamer.position();
            if let Some(block) = block {
                self.last_timestamp = block.timestamp();
                return Ok(block);
            }
        }
    }

    pub fn get_frames(&mut self, stream_cursor: &mut dyn MediaStreamCursor, block: Block) -> DecoderErrorOr<Frames> {
        let mut streamer = Streamer::new(stream_cursor);
        streamer.seek_to_position(block.data_position())?;
        let mut frames = Frames::new();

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

            for i in 0..frame_count {
                let current_frame_size = frame_sizes[i as usize];
                frames.push(streamer.read_raw_octets(current_frame_size as usize)?);
            }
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
            for _ in 0..frame_count {
                frames.push(streamer.read_raw_octets(individual_frame_size)?);
            }
        } else if block.lacing() == Lacing::XIPH {
            let frames_start_position = streamer.position();

            let frame_count_minus_one = streamer.read_octet()?;
            frames.reserve(usize::from(frame_count_minus_one).wrapping_add(1));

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

            for frame_size in frame_sizes {
                frames.push(streamer.read_raw_octets(frame_size)?);
            }
            frames.push(streamer.read_raw_octets(last_frame_size)?);
        } else {
            frames.push(streamer.read_raw_octets(block.data_size())?);
        }

        Ok(frames)
    }

    pub fn get_alpha_data(
        &mut self,
        stream_cursor: &mut dyn MediaStreamCursor,
        block: &Block,
    ) -> DecoderErrorOr<Option<Box<[u8]>>> {
        let mut streamer = Streamer::new(stream_cursor);
        Reader::read_alpha_of_block(&mut streamer, block)
    }

    pub fn last_timestamp(&self) -> Option<Duration> {
        self.last_timestamp
    }

    pub fn position(&self) -> usize {
        self.position
    }

    pub(super) fn seek_to_cue_point(
        &mut self,
        stream_cursor: &mut dyn MediaStreamCursor,
        cue_point: &TrackCuePoint,
        target: CuePointTarget,
    ) -> DecoderErrorOr<()> {
        // This is a private function. The position getter can return optional, but the caller should already know that
        // this track has a position.
        let cue_position = &cue_point.position;
        let Some(cluster_position) = self
            .segment_contents_position
            .checked_add(cue_position.cluster_position())
        else {
            return Err(DecoderError::corrupted(
                "Cue point's cluster position extends past the representable size",
            ));
        };
        let mut streamer = Streamer::new(stream_cursor);
        streamer.seek_to_position(cluster_position)?;

        let element_id = streamer.read_element_id()?;
        if element_id != CLUSTER_ELEMENT_ID {
            return Err(DecoderError::corrupted(
                "Cue point's cluster position didn't point to a cluster",
            ));
        }

        let current_cluster = Reader::parse_cluster_element(&mut streamer, self.segment_timestamp_scale)?;
        self.current_cluster = Some(current_cluster);
        if MATROSKA_DEBUG {
            dbgln!(
                "SampleIterator set to cue point at timestamp {}ms",
                current_cluster.timestamp().to_milliseconds()
            );
        }

        if target == CuePointTarget::Cluster {
            self.position = streamer.position();
            self.last_timestamp = Some(current_cluster.timestamp());
        } else {
            let Some(block_position) = streamer.position().checked_add(cue_position.block_offset()) else {
                return Err(DecoderError::corrupted(
                    "Cue point's block offset extends past the representable size",
                ));
            };
            self.position = block_position;
            self.last_timestamp = Some(cue_point.timestamp);
        }

        for context in self.track_block_contexts.values_mut() {
            context.packet_duration_parser.reset();
        }
        Ok(())
    }
}
