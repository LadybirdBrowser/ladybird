/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::byte_stream_parser::{ByteStreamParser, DemuxedCodedFrame, ParseMediaSegmentResult, SegmentType};
use ak::math::clamp_to;
use ak::time::Duration;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::container_id::ContainerID;
use libmedia_rust::containers::matroska::document::{
    self, Block, Lacing, SegmentInformation, TrackEntry, TrackType, codec_id_from_matroska_track_entry,
    track_from_track_entry,
};
use libmedia_rust::containers::matroska::element_ids::*;
use libmedia_rust::containers::matroska::reader::{ElementIterationDecision, Reader};
use libmedia_rust::containers::matroska::streamer::Streamer;
use libmedia_rust::containers::matroska::track_block_context::{TrackBlockContext, TrackBlockContexts};
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::frame_flags::FrameFlags;
use libmedia_rust::insertion_ordered_map::InsertionOrderedMap;
use libmedia_rust::media_stream::{MediaStreamCursor, StreamSeekMode};
use libmedia_rust::track::Track;
use std::collections::HashSet;
use std::ops::ControlFlow;
use std::sync::Arc;

type TrackEntries = InsertionOrderedMap<u64, Arc<TrackEntry>>;

struct MediaSegmentParsingData {
    timecode: Duration,
    remaining_bytes: Option<usize>,
    seen_track_numbers: HashSet<u64>,
    last_block_timestamp: Duration,
}

// https://w3c.github.io/mse-byte-stream-format-webm/
#[derive(Default)]
pub struct WebMByteStreamParser {
    segment_information: Option<SegmentInformation>,
    track_entries: TrackEntries,
    tracks_needing_codec_configuration: HashSet<u64>,
    track_block_contexts: TrackBlockContexts,

    video_tracks: Vec<Track>,
    audio_tracks: Vec<Track>,
    text_tracks: Vec<Track>,

    current_media_segment_data: Option<MediaSegmentParsingData>,
    cluster_has_been_read: bool,
}

fn codec_id_for_track(track_entries: &TrackEntries, track_number: u64) -> CodecID {
    let Some(entry) = track_entries.get(track_number) else {
        return CodecID::Unknown;
    };
    codec_id_from_matroska_track_entry(entry)
}

fn track_has_alpha_in_block_additions(track_entries: &TrackEntries, track_number: u64) -> bool {
    track_entries
        .get(track_number)
        .is_some_and(|entry| document::track_has_alpha_in_block_additions(entry))
}

fn codec_initialization_data_for_track(track_entries: &TrackEntries, track_number: u64) -> &[u8] {
    let Some(entry) = track_entries.get(track_number) else {
        return &[];
    };
    entry.codec_private_data()
}

fn seek_cursor_to(cursor: &mut dyn MediaStreamCursor, position: usize) -> DecoderErrorOr<()> {
    cursor.seek(position as i64, StreamSeekMode::SetPosition)
}

impl WebMByteStreamParser {
    pub fn new() -> Self {
        Self::default()
    }

    fn parse_initialization_segment_contents(&mut self, streamer: &mut Streamer<'_>) -> DecoderErrorOr<()> {
        // The initialization segment MUST start with an EBML Header element...
        let ebml_element_id = streamer.read_element_id()?;
        if ebml_element_id != EBML_MASTER_ELEMENT_ID {
            return Err(DecoderError::corrupted(
                "WebM initialization segments must start with an EBML header",
            ));
        }

        let _header = Reader::parse_ebml_header(streamer, ElementIterationDecision::BreakAtEnd)?;

        // ...followed by a Segment header.
        let segment_element_id = streamer.read_element_id()?;
        if segment_element_id != SEGMENT_ELEMENT_ID {
            return Err(DecoderError::corrupted(
                "Expected a Segment element after the EBML header",
            ));
        }

        // The size value in the Segment header MUST signal an 'unknown size' or contain a value large enough
        // to include the Segment Information and Track elements that follow.
        let segment_start = streamer.position();
        let segment_size = streamer.read_element_size()?;

        // A Segment Information element and a Track element MUST appear, in that order, after the Segment header and
        // before any further EBML Header or Cluster elements.

        // The user agent MUST accept and ignore any elements other than an EBML Header or a Cluster that occur before,
        // in between, or after the Segment Information and Track elements.
        let mut found_segment_info = false;
        let mut found_tracks = false;

        while !found_segment_info || !found_tracks {
            let child_position = streamer.position();
            let child_element_id = streamer.read_element_id()?;

            // NB: Stop reading the initialization segment upon finding another EBML Header, or a Cluster element.
            if child_element_id == EBML_MASTER_ELEMENT_ID || child_element_id == CLUSTER_ELEMENT_ID {
                seek_cursor_to(streamer.cursor(), child_position)?;
                break;
            }

            if child_element_id == SEGMENT_INFORMATION_ELEMENT_ID {
                if found_segment_info {
                    return Err(DecoderError::corrupted("Found a duplicate Segment Information element"));
                }

                self.segment_information = Some(Reader::parse_segment_information_element(streamer)?);
                found_segment_info = true;
            } else if child_element_id == TRACK_ELEMENT_ID {
                if !found_segment_info {
                    return Err(DecoderError::corrupted(
                        "Track element appeared before Segment Information",
                    ));
                }
                if found_tracks {
                    return Err(DecoderError::corrupted("Found a duplicate Track element"));
                }

                self.track_entries.clear();
                let track_entries = &mut self.track_entries;
                Reader::parse_master_element(streamer, "Track", &mut |streamer, element_id| {
                    if element_id == u64::from(TRACK_ENTRY_ID) {
                        let track_entry = Reader::parse_track_entry(streamer)?;
                        if !track_entries.set(track_entry.track_number(), track_entry) {
                            return Err(DecoderError::corrupted("Found a duplicate track number"));
                        }
                    } else {
                        streamer.read_unknown_element()?;
                    }
                    Ok(ElementIterationDecision::Continue)
                })?;
                found_tracks = true;
            } else {
                streamer.read_unknown_element()?;
            }
        }

        if let Some(segment_size) = segment_size
            && streamer.position() > segment_start.wrapping_add(segment_size)
        {
            return Err(DecoderError::corrupted(
                "Segment size was smaller than its required elements",
            ));
        }
        if !found_segment_info {
            return Err(DecoderError::corrupted(
                "Initialization segment had no Segment Info element",
            ));
        }
        if !found_tracks {
            return Err(DecoderError::corrupted("Initialization segment had no Track element"));
        }

        self.video_tracks.clear();
        self.audio_tracks.clear();
        self.text_tracks.clear();
        self.track_block_contexts.clear();

        for (track_number, track_entry) in self.track_entries.iter() {
            let maybe_tracks_for_type = match track_entry.track_type() {
                TrackType::Video => Some(&mut self.video_tracks),
                TrackType::Audio => Some(&mut self.audio_tracks),
                TrackType::Subtitle | TrackType::Metadata => Some(&mut self.text_tracks),
                _ => None,
            };
            let Some(tracks_for_type) = maybe_tracks_for_type else {
                continue;
            };
            let is_first_of_type = tracks_for_type.is_empty();
            tracks_for_type.push(track_from_track_entry(track_entry, is_first_of_type));
            self.track_block_contexts
                .insert(track_number, TrackBlockContext::from_track_entry(track_entry));
            self.tracks_needing_codec_configuration.insert(track_number);
        }

        self.current_media_segment_data = None;
        self.cluster_has_been_read = false;
        Ok(())
    }
}

fn try_read_cluster_header(
    streamer: &mut Streamer<'_>,
    segment_information: &SegmentInformation,
) -> DecoderErrorOr<MediaSegmentParsingData> {
    let first_element_id = streamer.read_element_id()?;
    if first_element_id != CLUSTER_ELEMENT_ID {
        return Err(DecoderError::format(
            DecoderErrorCategory::Invalid,
            format_args!("Media segment did not begin with a Cluster element"),
        ));
    }

    let cluster_size = streamer.read_element_size()?;
    let cluster_data_position = streamer.position();

    // - The Timecode element MUST appear before any Block & SimpleBlock elements in a Cluster.
    let first_child_element_id = streamer.read_element_id()?;
    if first_child_element_id != TIMESTAMP_ID {
        return Err(DecoderError::format(
            DecoderErrorCategory::Invalid,
            format_args!("The Cluster element did not begin with a Timecode element"),
        ));
    }

    let timestamp_scale = segment_information.timestamp_scale();
    let timecode = Duration::from_nanoseconds(clamp_to::<i64, _>(streamer.read_u64()?.saturating_mul(timestamp_scale)));

    let mut remaining_bytes = None;
    if let Some(cluster_size) = cluster_size {
        let cluster_end = cluster_data_position.saturating_add(cluster_size);
        let Some(bytes_after_timecode) = cluster_end.checked_sub(streamer.position()) else {
            return Err(DecoderError::corrupted(
                "The Timecode element extends past the end of the Cluster",
            ));
        };
        remaining_bytes = Some(bytes_after_timecode);
    }

    Ok(MediaSegmentParsingData {
        timecode,
        remaining_bytes,
        seen_track_numbers: HashSet::new(),
        last_block_timestamp: Duration::min(),
    })
}

struct BlockReadingState<'a> {
    segment_information: &'a SegmentInformation,
    track_entries: &'a TrackEntries,
    tracks_needing_codec_configuration: &'a mut HashSet<u64>,
    track_block_contexts: &'a mut TrackBlockContexts,
    media_segment_data: &'a mut MediaSegmentParsingData,
    result: &'a mut ParseMediaSegmentResult,
}

fn try_read_block(
    streamer: &mut Streamer<'_>,
    state: &mut BlockReadingState<'_>,
    block_position: usize,
) -> DecoderErrorOr<ControlFlow<()>> {
    let element_id = streamer.read_element_id()?;

    if element_id == SIMPLE_BLOCK_ID || element_id == BLOCK_GROUP_ID {
        let block: Block = if element_id == SIMPLE_BLOCK_ID {
            Reader::parse_simple_block(
                streamer,
                state.media_segment_data.timecode,
                state.segment_information.timestamp_scale(),
                state.track_block_contexts,
            )?
        } else {
            assert!(element_id == BLOCK_GROUP_ID);
            Reader::parse_block_group(
                streamer,
                state.media_segment_data.timecode,
                state.segment_information.timestamp_scale(),
                state.track_block_contexts,
            )?
        };

        // NB: The parser calculates the timestamp from the context selected by the block's track identifier.
        //     Produce an error if one is not found.
        let Some(timestamp) = block.timestamp() else {
            return Err(DecoderError::corrupted("Block belongs to an unknown track"));
        };

        // - Block & SimpleBlock elements are in time increasing order consistent with [WEBM].
        if timestamp < state.media_segment_data.last_block_timestamp {
            return Err(DecoderError::corrupted("Block timestamps are not in increasing order"));
        }
        state.media_segment_data.last_block_timestamp = timestamp;

        // - If the most recent WebM initialization segment describes multiple tracks, then blocks from all the
        //   tracks MUST be interleaved in time increasing order. At least one block from all audio and video
        //   tracks MUST be present.
        state.media_segment_data.seen_track_numbers.insert(block.track_number());

        let data_position = block.data_position();
        let data_size = block.data_size();
        // AD-HOC: Skip blocks that contain no data, as they are invalid for any codec we support.
        if data_size == 0 {
            return Ok(ControlFlow::Continue(()));
        }
        let current_position = streamer.position();
        seek_cursor_to(streamer.cursor(), data_position)?;

        // FIXME: Support lacing.
        if block.lacing() != Lacing::None {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "Block lacing is not supported",
            ));
        }
        let frame_data = streamer.read_raw_octets(data_size)?;
        let mut flags = if block.only_keyframes() {
            FrameFlags::Keyframe
        } else {
            FrameFlags::None
        };
        let mut alpha_data: Option<Box<[u8]>> = None;
        if track_has_alpha_in_block_additions(state.track_entries, block.track_number()) {
            flags |= FrameFlags::AlphaIsCodedBesidePictures;
            alpha_data = Reader::read_alpha_of_block(streamer, &block)?;
        }
        seek_cursor_to(streamer.cursor(), current_position)?;

        // Every decode sequence begins with the track's configuration, so that a decoder can be created
        // for the frame that starts it.
        let mut codec_configuration: Option<Box<[u8]>> = None;
        if state.tracks_needing_codec_configuration.remove(&block.track_number()) {
            codec_configuration = Some(Box::from(codec_initialization_data_for_track(
                state.track_entries,
                block.track_number(),
            )));
        }

        let mut coded_frame = CodedFrame::new(
            codec_id_for_track(state.track_entries, block.track_number()),
            timestamp,
            timestamp,
            block.duration().unwrap_or(Duration::zero()),
            flags,
            frame_data,
            codec_configuration,
        );
        coded_frame.set_maximum_scene_luminance(block.maximum_scene_luminance());
        if let Some(alpha_data) = alpha_data {
            coded_frame.set_alpha_data(alpha_data);
        }
        state.result.coded_frames.push(DemuxedCodedFrame {
            track_number: block.track_number(),
            coded_frame,
        });
        return Ok(ControlFlow::Continue(()));
    }

    // - The Cluster header MAY contain an "unknown" size value. If it does then the end of the cluster is
    //   reached when another Cluster header or an element header that indicates the start of a WebM
    //   initialization segment is encountered.
    if state.media_segment_data.remaining_bytes.is_none()
        && matches!(element_id, EBML_MASTER_ELEMENT_ID | CLUSTER_ELEMENT_ID)
    {
        seek_cursor_to(streamer.cursor(), block_position)?;
        return Ok(ControlFlow::Break(()));
    }

    streamer.read_unknown_element()?;
    Ok(ControlFlow::Continue(()))
}

impl ByteStreamParser for WebMByteStreamParser {
    fn skip_ignored_bytes(&mut self, cursor: &mut dyn MediaStreamCursor) -> DecoderErrorOr<()> {
        // AD-HOC: The cursor sits within a partly read Cluster, not at an element that could be skipped.
        if self.current_media_segment_data.is_some() {
            return Ok(());
        }

        let mut streamer = Streamer::new(cursor);

        loop {
            let position_before = streamer.position();
            let restore_position = |streamer: &mut Streamer<'_>| {
                seek_cursor_to(streamer.cursor(), position_before).unwrap();
            };

            let element_id = match streamer.read_element_id() {
                Ok(element_id) => element_id,
                Err(error) => {
                    restore_position(&mut streamer);
                    return Err(error);
                }
            };

            let element_is_ignored = (|| {
                // https://w3c.github.io/mse-byte-stream-format-webm/#webm-init-segments
                // The user agent MUST accept and ignore any elements other than an EBML Header or a Cluster that occur
                // before, in between, or after the Segment Information and Track elements.
                if !self.cluster_has_been_read {
                    return !matches!(element_id, EBML_MASTER_ELEMENT_ID | CLUSTER_ELEMENT_ID);
                }

                // https://www.w3.org/TR/mse-byte-stream-format-webm/#webm-media-segments
                // The user agent MUST accept and ignore Cues or Chapters elements that follow a Cluster element.
                matches!(element_id, CUES_ID | CHAPTERS_ELEMENT_ID)
            })();

            if !element_is_ignored {
                restore_position(&mut streamer);
                break;
            }

            if let Err(error) = streamer.read_unknown_element() {
                restore_position(&mut streamer);
                return Err(error);
            }
        }
        Ok(())
    }

    fn sniff_segment_type(&mut self, cursor: &mut dyn MediaStreamCursor) -> DecoderErrorOr<SegmentType> {
        let position_before = cursor.position();
        let mut streamer = Streamer::new(cursor);

        let element_id_or_error = streamer.read_element_id();
        // Always restore cursor — sniffing must not consume bytes.
        seek_cursor_to(streamer.cursor(), position_before)?;

        let element_id = match element_id_or_error {
            Ok(element_id) => element_id,
            Err(error) => {
                if error.category() == DecoderErrorCategory::EndOfStream {
                    return Ok(SegmentType::Incomplete);
                }
                return Err(error);
            }
        };

        // https://w3c.github.io/mse-byte-stream-format-webm/#webm-init-segments
        // 1. The initialization segment MUST start with an EBML Header element, followed by a Segment header.
        if element_id == EBML_MASTER_ELEMENT_ID {
            return Ok(SegmentType::InitializationSegment);
        }

        // https://w3c.github.io/mse-byte-stream-format-webm/#webm-media-segments
        // A WebM media segment is a single Cluster element.
        if element_id == CLUSTER_ELEMENT_ID {
            return Ok(SegmentType::MediaSegment);
        }

        Ok(SegmentType::Unknown)
    }

    // https://w3c.github.io/mse-byte-stream-format-webm/#webm-init-segments
    fn parse_initialization_segment(&mut self, cursor: &mut dyn MediaStreamCursor) -> DecoderErrorOr<()> {
        let prior_position = cursor.position();
        let mut streamer = Streamer::new(cursor);
        let result = self.parse_initialization_segment_contents(&mut streamer);
        if result.is_err() {
            seek_cursor_to(streamer.cursor(), prior_position).unwrap();
        }
        result
    }

    // https://w3c.github.io/mse-byte-stream-format-webm/#webm-media-segments
    fn parse_media_segment(&mut self, cursor: &mut dyn MediaStreamCursor) -> DecoderErrorOr<ParseMediaSegmentResult> {
        let Some(segment_information) = self.segment_information.as_ref() else {
            return Err(DecoderError::corrupted(
                "A media segment appeared before any initialization segment",
            ));
        };

        let mut streamer = Streamer::new(cursor);
        let mut result = ParseMediaSegmentResult::default();

        // NB: If we haven't started parsing a cluster yet, try to read the new cluster's size and base timestamp.
        if self.current_media_segment_data.is_none() {
            let cluster_position = streamer.position();

            let cluster_header_result = try_read_cluster_header(&mut streamer, segment_information);
            let cluster_header = match cluster_header_result {
                Ok(cluster_header) => cluster_header,
                Err(error) => {
                    if error.category() == DecoderErrorCategory::EndOfStream {
                        seek_cursor_to(streamer.cursor(), cluster_position)?;
                        return Ok(result);
                    }
                    return Err(error);
                }
            };

            self.current_media_segment_data = Some(cluster_header);
            self.cluster_has_been_read = true;
        }

        assert!(self.current_media_segment_data.is_some());

        // NB: Read all the blocks we can until we reach the end of the cluster.
        let mut state = BlockReadingState {
            segment_information,
            track_entries: &self.track_entries,
            tracks_needing_codec_configuration: &mut self.tracks_needing_codec_configuration,
            track_block_contexts: &mut self.track_block_contexts,
            media_segment_data: self.current_media_segment_data.as_mut().unwrap(),
            result: &mut result,
        };
        while state
            .media_segment_data
            .remaining_bytes
            .is_none_or(|remaining_bytes| remaining_bytes > 0)
        {
            let block_position = streamer.position();

            let read_block_result = try_read_block(&mut streamer, &mut state, block_position);
            let read_block_decision = match read_block_result {
                Ok(read_block_decision) => read_block_decision,
                Err(error) => {
                    if error.category() == DecoderErrorCategory::EndOfStream {
                        seek_cursor_to(streamer.cursor(), block_position)?;
                        return Ok(result);
                    }
                    return Err(error);
                }
            };

            if read_block_decision == ControlFlow::Break(()) {
                break;
            }

            if let Some(remaining_bytes) = &mut state.media_segment_data.remaining_bytes {
                let element_size = streamer.position().wrapping_sub(block_position);
                let Some(bytes_after_element) = remaining_bytes.checked_sub(element_size) else {
                    return Err(DecoderError::corrupted(
                        "An element extends past the end of its Cluster",
                    ));
                };
                *remaining_bytes = bytes_after_element;
            }
        }

        let seen_track_numbers = &state.media_segment_data.seen_track_numbers;
        for (track_number, _) in self.track_entries.iter() {
            if !seen_track_numbers.contains(&track_number) {
                return Err(DecoderError::format(
                    DecoderErrorCategory::Corrupted,
                    format_args!("Found no blocks for track number {track_number}"),
                ));
            }
        }

        self.current_media_segment_data = None;

        result.completed_segment = true;
        Ok(result)
    }

    fn reset_parser_state(&mut self) {
        self.current_media_segment_data = None;
        for context in self.track_block_contexts.values_mut() {
            context.packet_duration_parser.reset();
        }
    }

    fn container_id(&self) -> ContainerID {
        ContainerID::WebM
    }

    fn duration(&self) -> Option<Duration> {
        let segment_information = self.segment_information.as_ref()?;
        let duration = segment_information.duration()?;
        Some(duration)
    }

    fn video_tracks(&self) -> &[Track] {
        &self.video_tracks
    }

    fn audio_tracks(&self) -> &[Track] {
        &self.audio_tracks
    }

    fn text_tracks(&self) -> &[Track] {
        &self.text_tracks
    }
}

#[cfg(test)]
mod tests;
