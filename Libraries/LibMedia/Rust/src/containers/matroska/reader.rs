/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2021, Hunter Salyer <thefalsehonesty@gmail.com>
 * Copyright (c) 2022-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::block_frame_reader::BlockFrameReader;
use super::document::{
    AudioTrack, Block, Cluster, ColorFormat, ColorRange, CuePoint, CueTrackPosition, DataExtent, EBMLHeader, Lacing,
    SegmentInformation, TrackEntry, TrackType, VideoTrack, aac_codec_identifier, codec_id_from_matroska_track_entry,
};
use super::element_ids::*;
use super::sample_iterator::{CuePointTarget, SampleIterator, TrackCuePoint};
use super::streamer::Streamer;
use super::track_block_context::{TrackBlockContext, TrackBlockContexts};
use crate::codec_id::{CodecID, track_type_from_codec_id};
use crate::codec_parameters::ParsedCodec;
use crate::codecs::hdr10_plus::{HDR10_PLUS_MAXIMUM_T35_MESSAGE_SIZE, hdr10_plus_maximum_scene_luminance};
use crate::codecs::{aac, av1, h264, h265};
use crate::color::coding_independent_code_points::{
    color_primaries_from_code_point, color_primaries_to_string, matrix_coefficients_from_code_point,
    matrix_coefficients_to_string, transfer_characteristics_from_code_point, transfer_characteristics_to_string,
};
use crate::color::color_metadata::{ContentLightLevelInformation, MasteringDisplayColorVolume};
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::insertion_ordered_map::InsertionOrderedMap;
use crate::limits::MAX_CODEC_CONFIGURATION_SIZE;
use crate::media_stream::{ByteRange, MediaStreamCursor};
use crate::time_ranges::{BufferedRangesScan, Range};
use crate::track_type;
use ak::math::clamp_to;
use ak::time::Duration;
use ak::{dbgln, warnln};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::{Arc, OnceLock};

const MATROSKA_DEBUG: bool = false;
const MATROSKA_TRACE_DEBUG: bool = false;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ElementIterationDecision {
    Continue,
    BreakHere,
    BreakAtEnd,
    EndOfElement,
}

pub type TrackEntryCallback<'a> = &'a mut dyn FnMut(&TrackEntry) -> DecoderErrorOr<ControlFlow<()>>;

pub type ElementConsumer<'a> = &'a mut dyn FnMut(&mut Streamer<'_>, u64) -> DecoderErrorOr<ElementIterationDecision>;

const MAX_SEEK_HEADS_TO_PARSE: usize = 8;

#[derive(Clone)]
struct BufferedRange {
    start: usize,
    end: usize,
    iterator: Option<SampleIterator>,
    tracks: HashMap<u64, BufferedTrack>,
}

#[derive(Clone)]
struct BufferedTrack {
    interval: Range,
    frame_reader: BlockFrameReader,
    last_block: Option<Block>,
}

impl BufferedTrack {
    fn extend_to_block_end(&mut self, cursor: &mut dyn MediaStreamCursor, block: &Block) {
        let duration = self
            .frame_reader
            .buffered_duration(&mut Streamer::new(cursor), block)
            .unwrap_or_else(|_| {
                self.frame_reader.reset();
                block.duration().unwrap_or(Duration::zero())
            });
        self.interval.end = self.interval.end.max(block.timestamp().unwrap() + duration);
    }
}

/// The cue points of each track that has any, sorted by timestamp.
type Cues = HashMap<u64, Vec<TrackCuePoint>>;

#[derive(Clone)]
pub struct Reader {
    header: Option<EBMLHeader>,

    segment_contents_position: usize,
    segment_contents_size: Option<usize>,

    seek_entries: HashMap<u32, usize>,
    last_top_level_element_position: usize,

    segment_information: SegmentInformation,

    tracks: InsertionOrderedMap<u64, Arc<TrackEntry>>,

    first_cluster_position: usize,

    // Empty until something needs the cues, which tend to be at the end of the file. Clones of the reader share them.
    cues: Arc<OnceLock<Cues>>,

    buffered_ranges: Vec<BufferedRange>,
}

impl Reader {
    fn new() -> Self {
        Self {
            header: None,
            segment_contents_position: 0,
            segment_contents_size: Some(0),
            seek_entries: HashMap::new(),
            last_top_level_element_position: 0,
            segment_information: SegmentInformation::default(),
            tracks: InsertionOrderedMap::default(),
            first_cluster_position: 0,
            cues: Arc::default(),
            buffered_ranges: Vec::new(),
        }
    }

    pub fn from_stream(stream_cursor: &mut dyn MediaStreamCursor) -> DecoderErrorOr<Reader> {
        let mut reader = Reader::new();
        let mut streamer = Streamer::new(stream_cursor);
        reader.parse_initial_data(&mut streamer)?;
        Ok(reader)
    }

    // Returns the position of the first element that is read from this master element.
    pub fn parse_master_element(
        streamer: &mut Streamer<'_>,
        element_name: &str,
        element_consumer: ElementConsumer<'_>,
    ) -> DecoderErrorOr<usize> {
        let element_data_size = streamer.read_element_size()?;
        if MATROSKA_DEBUG {
            dbgln!("{} has {:?} octets of data.", element_name, element_data_size);
        }

        let mut first_element = true;
        let first_element_position = streamer.position();
        let mut element_data_end: Option<u64> = None;
        if let Some(element_data_size) = element_data_size {
            let Some(end) = first_element_position.checked_add(element_data_size) else {
                return Err(DecoderError::format(
                    DecoderErrorCategory::Corrupted,
                    format_args!("{element_name} extends past the representable size"),
                ));
            };
            element_data_end = Some(end as u64);
        }

        loop {
            if let Some(element_data_end) = element_data_end {
                if streamer.position() as u64 > element_data_end {
                    return Err(DecoderError::format(
                        DecoderErrorCategory::Corrupted,
                        format_args!("Read past the end of the {element_name}"),
                    ));
                }
                if streamer.position() as u64 == element_data_end {
                    break;
                }
            }
            if MATROSKA_TRACE_DEBUG {
                dbgln!("====== Reading  element ======");
            }
            let element_position = streamer.position();
            let element_id = streamer.read_element_id()?;
            if MATROSKA_TRACE_DEBUG {
                dbgln!("{} element ID is {:#010x}", element_name, element_id);
            }

            if element_id == EBML_CRC32_ELEMENT_ID {
                // The CRC-32 Element contains a 32-bit Cyclic Redundancy Check value of all the
                // Element Data of the Parent Element as stored except for the CRC-32 Element itself.
                // When the CRC-32 Element is present, the CRC-32 Element MUST be the first ordered
                // EBML Element within its Parent Element for easier reading.
                if !first_element {
                    return Err(DecoderError::corrupted("CRC32 element must be the first child"));
                }

                // All Top-Level Elements of an EBML Document that are Master Elements SHOULD include a
                // CRC-32 Element as a Child Element. The CRC in use is the IEEE-CRC-32 algorithm as used
                // in the [ISO3309] standard and in Section 8.1.1.6.2 of [ITU.V42], with initial value of
                // 0xFFFFFFFF. The CRC value MUST be computed on a little-endian bytestream and MUST use
                // little-endian storage.

                // FIXME: Currently we skip the CRC-32 Element instead of checking it. It may be worth
                //        verifying the contents of the SeekHead, Segment Info, and Tracks Elements.
                //        Note that Cluster Elements tend to be quite large, so verifying their integrity
                //        will result in longer buffering times in streamed contexts, so it may not be
                //        worth the effort checking those. It would also prevent error correction in
                //        video codecs from taking effect.
                streamer.read_unknown_element()?;
                continue;
            }
            if element_id == EBML_VOID_ELEMENT_ID {
                // Used to void data or to avoid unexpected behaviors when using damaged data.
                // The content is discarded. Also used to reserve space in a subelement for later use.
                streamer.read_unknown_element()?;
                continue;
            }

            let result = element_consumer(streamer, u64::from(element_id));
            let result = match result {
                Ok(result) => result,
                Err(error) => {
                    return Err(DecoderError::format(
                        error.category(),
                        format_args!("{} -> {}", element_name, error.description()),
                    ));
                }
            };
            if result == ElementIterationDecision::BreakHere {
                break;
            }
            if result == ElementIterationDecision::BreakAtEnd
                && let Some(element_data_end) = element_data_end
            {
                streamer.seek_to_position(element_data_end as usize)?;
                break;
            }
            if result == ElementIterationDecision::EndOfElement {
                streamer.seek_to_position(element_position)?;
                break;
            }

            if MATROSKA_TRACE_DEBUG {
                dbgln!(
                    "Read {} octets of the {} so far.",
                    streamer.position().wrapping_sub(first_element_position),
                    element_name
                );
            }
            first_element = false;
        }

        Ok(first_element_position)
    }

    pub fn parse_ebml_header(
        streamer: &mut Streamer<'_>,
        complete_decision: ElementIterationDecision,
    ) -> DecoderErrorOr<EBMLHeader> {
        let mut header = EBMLHeader::default();
        Reader::parse_master_element(streamer, "Header", &mut |streamer, element_id| {
            match element_id as u32 {
                DOCTYPE_ELEMENT_ID => {
                    header.doc_type = streamer.read_string()?;
                    if MATROSKA_DEBUG {
                        dbgln!("Read DocType attribute: {:?}", header.doc_type);
                    }
                }
                DOCTYPE_VERSION_ELEMENT_ID => {
                    header.doc_type_version = streamer.read_u64()?;
                    if header.doc_type_version == 0 {
                        return Err(DecoderError::corrupted("DocTypeVersion was 0"));
                    }
                    if MATROSKA_DEBUG {
                        dbgln!("Read DocTypeVersion attribute: {}", header.doc_type_version);
                    }
                }
                _ => {
                    streamer.read_unknown_element()?;
                }
            }

            if !header.doc_type.as_bytes().is_empty() && header.doc_type_version != 0 {
                return Ok(complete_decision);
            }

            Ok(ElementIterationDecision::Continue)
        })?;

        Ok(header)
    }

    pub fn is_matroska_or_webm(stream_cursor: &mut dyn MediaStreamCursor) -> bool {
        let header = (|| -> DecoderErrorOr<EBMLHeader> {
            let mut streamer = Streamer::new(stream_cursor);
            let first_element_id = streamer.read_element_id()?;
            if first_element_id != EBML_MASTER_ELEMENT_ID {
                return Err(DecoderError::corrupted("First element was not an EBML header"));
            }
            Reader::parse_ebml_header(&mut streamer, ElementIterationDecision::BreakHere)
        })();
        let Ok(header) = header else {
            return false;
        };
        let doc_type = header.doc_type;
        if doc_type.as_bytes() == b"matroska" {
            return true;
        }
        if doc_type.as_bytes() == b"webm" {
            return true;
        }
        false
    }

    fn parse_initial_data(&mut self, streamer: &mut Streamer<'_>) -> DecoderErrorOr<()> {
        let first_element_id = streamer.read_element_id()?;
        if MATROSKA_TRACE_DEBUG {
            dbgln!("First element ID is {:#010x}\n", first_element_id);
        }
        if first_element_id != EBML_MASTER_ELEMENT_ID {
            return Err(DecoderError::corrupted("First element was not an EBML header"));
        }

        self.header = Some(Reader::parse_ebml_header(
            streamer,
            ElementIterationDecision::BreakAtEnd,
        )?);
        if MATROSKA_DEBUG {
            dbgln!("Parsed EBML header");
        }

        let root_element_id = streamer.read_element_id()?;
        if root_element_id != SEGMENT_ELEMENT_ID {
            return Err(DecoderError::corrupted("Second element was not a segment element"));
        }

        self.segment_contents_size = streamer.read_element_size()?;
        self.segment_contents_position = streamer.position();
        if MATROSKA_TRACE_DEBUG {
            dbgln!(
                "Segment is at {} with size {:?}",
                self.segment_contents_position,
                self.segment_contents_size
            );
        }

        self.parse_segment_information(streamer)?;
        self.parse_tracks(streamer)?;

        let first_cluster_position =
            self.find_first_top_level_element_with_id(streamer, "Cluster", CLUSTER_ELEMENT_ID)?;
        let Some(first_cluster_position) = first_cluster_position else {
            return Err(DecoderError::corrupted("No clusters are present in the segment"));
        };
        self.first_cluster_position = first_cluster_position;

        // OPTIMIZATION: Fetching the end of the file takes another request, which playback from the start does not need
        //               to wait for. Only read the cues now if they are among what is read anyway.
        if self
            .seek_entries
            .get(&CUES_ID)
            .is_some_and(|cues_position| *cues_position < first_cluster_position)
        {
            let cues = self.parse_cues(streamer)?;
            let _ = self.cues.set(cues);
        }

        Ok(())
    }

    fn parse_seek_head(
        &mut self,
        streamer: &mut Streamer<'_>,
        parsed_seek_heads: &mut HashSet<usize>,
    ) -> DecoderErrorOr<()> {
        Reader::parse_master_element(streamer, "SeekHead", &mut |streamer, seek_head_child_id| {
            if seek_head_child_id == u64::from(SEEK_ELEMENT_ID) {
                let mut seek_id: Option<u64> = None;
                let mut seek_position: Option<u64> = None;
                Reader::parse_master_element(streamer, "Seek", &mut |streamer, seek_entry_child_id| {
                    match seek_entry_child_id as u32 {
                        SEEK_ID_ELEMENT_ID => {
                            seek_id = Some(streamer.read_u64()?);
                            if MATROSKA_TRACE_DEBUG {
                                dbgln!("Read Seek Element ID value {:#010x}", seek_id.unwrap());
                            }
                        }
                        SEEK_POSITION_ELEMENT_ID => {
                            seek_position = Some(streamer.read_u64()?);
                            if MATROSKA_TRACE_DEBUG {
                                dbgln!("Read Seek Position value {}", seek_position.unwrap());
                            }
                        }
                        _ => {
                            streamer.read_unknown_element()?;
                        }
                    }

                    Ok(ElementIterationDecision::Continue)
                })?;

                let Some(seek_id) = seek_id else {
                    return Err(DecoderError::corrupted("Seek entry is missing the element ID"));
                };
                let Some(seek_position) = seek_position else {
                    return Err(DecoderError::corrupted("Seek entry is missing the seeking position"));
                };
                if seek_id > u64::from(u32::MAX) {
                    return Err(DecoderError::corrupted("Seek entry's element ID is too large"));
                }

                let Some(element_position) = self.segment_contents_position.checked_add(seek_position as usize) else {
                    return Err(DecoderError::corrupted(
                        "Seek entry's position extends past the representable size",
                    ));
                };
                if MATROSKA_TRACE_DEBUG {
                    dbgln!(
                        "Seek entry found with ID {:#010x} and position {} offset from Segment contents at {}",
                        seek_id,
                        seek_position,
                        self.segment_contents_position
                    );
                }

                if seek_id == u64::from(SEEK_HEAD_ELEMENT_ID) {
                    let position_after_seek_entry = streamer.position();
                    self.parse_seek_head_at_position(streamer, element_position, parsed_seek_heads)?;
                    streamer.seek_to_position(position_after_seek_entry)?;
                    return Ok(ElementIterationDecision::Continue);
                }

                crate::decoder_try_alloc!(self.seek_entries.try_reserve(1));
                let insertion_result = self.seek_entries.entry(seek_id as u32);
                if let Entry::Vacant(entry) = insertion_result {
                    entry.insert(element_position);
                } else if MATROSKA_DEBUG {
                    dbgln!(
                        "Duplicate seek entry with ID {:#010x} at position {}",
                        seek_id,
                        seek_position
                    );
                }
            } else {
                if MATROSKA_TRACE_DEBUG {
                    dbgln!("Unknown SeekHead child element ID {:#010x}", seek_head_child_id);
                }
                streamer.read_unknown_element()?;
            }

            Ok(ElementIterationDecision::Continue)
        })?;
        Ok(())
    }

    fn parse_seek_head_at_position(
        &mut self,
        streamer: &mut Streamer<'_>,
        seek_head_position: usize,
        parsed_seek_heads: &mut HashSet<usize>,
    ) -> DecoderErrorOr<()> {
        if parsed_seek_heads.contains(&seek_head_position) {
            return Ok(());
        }

        if parsed_seek_heads.len() >= MAX_SEEK_HEADS_TO_PARSE {
            if MATROSKA_DEBUG {
                dbgln!(
                    "SeekHead chain is longer than {}, ignoring SeekHead at position {}",
                    MAX_SEEK_HEADS_TO_PARSE,
                    seek_head_position
                );
            }
            return Ok(());
        }

        crate::decoder_try_alloc!(parsed_seek_heads.try_reserve(1));
        parsed_seek_heads.insert(seek_head_position);

        let seek_result = streamer.seek_to_position(seek_head_position);
        if seek_result.is_err() {
            return Ok(());
        }

        let element_id = streamer.read_element_id();
        let Ok(element_id) = element_id else {
            return Ok(());
        };
        if element_id != SEEK_HEAD_ELEMENT_ID {
            return Ok(());
        }

        let parse_result = self.parse_seek_head(streamer, parsed_seek_heads);
        if let Err(error) = parse_result {
            if error.category() == DecoderErrorCategory::Memory {
                return Err(error);
            }
            return Ok(());
        }

        Ok(())
    }

    fn find_first_top_level_element_with_id(
        &mut self,
        streamer: &mut Streamer<'_>,
        element_name: &str,
        element_id: u32,
    ) -> DecoderErrorOr<Option<usize>> {
        if MATROSKA_DEBUG {
            dbgln!(
                "====== Finding element {} with ID {:#010x} ======",
                element_name,
                element_id
            );
        }

        if let Some(position) = self.seek_entries.get(&element_id) {
            if MATROSKA_TRACE_DEBUG {
                dbgln!("Cache hit!");
            }
            return Ok(Some(*position));
        }

        if self.last_top_level_element_position != 0 {
            streamer.seek_to_position(self.last_top_level_element_position)?;
        } else {
            streamer.seek_to_position(self.segment_contents_position)?;
        }

        let mut position: Option<usize> = None;
        let mut segment_contents_end: Option<usize> = None;
        if let Some(segment_contents_size) = self.segment_contents_size {
            let Some(end) = self.segment_contents_position.checked_add(segment_contents_size) else {
                return Err(DecoderError::corrupted("Segment extends past the representable size"));
            };
            segment_contents_end = Some(end);
        }

        while segment_contents_end.is_none_or(|segment_contents_end| streamer.position() < segment_contents_end) {
            let found_element_position = streamer.position();
            let found_element_id_or_error = streamer.read_element_id();
            let found_element_id = match found_element_id_or_error {
                Ok(found_element_id) => found_element_id,
                Err(error) => {
                    if error.category() != DecoderErrorCategory::EndOfStream {
                        return Err(error);
                    }
                    break;
                }
            };
            if MATROSKA_TRACE_DEBUG {
                dbgln!(
                    "Found element ID {:#010x} with position {}.",
                    found_element_id,
                    found_element_position
                );
            }

            if found_element_id == SEEK_HEAD_ELEMENT_ID {
                if MATROSKA_TRACE_DEBUG {
                    dbgln!("Found SeekHead, parsing it into the lookup table.");
                }
                let mut parsed_seek_heads = HashSet::new();
                crate::decoder_try_alloc!(parsed_seek_heads.try_reserve(1));
                parsed_seek_heads.insert(found_element_position);
                self.parse_seek_head(streamer, &mut parsed_seek_heads)?;
                self.last_top_level_element_position = 0;
                if let Some(seek_position) = self.seek_entries.get(&element_id) {
                    if MATROSKA_TRACE_DEBUG {
                        dbgln!("SeekHead hit!");
                    }
                    position = Some(*seek_position);
                    break;
                }
                continue;
            }

            if matches!(found_element_id, EBML_MASTER_ELEMENT_ID | SEGMENT_ELEMENT_ID) {
                self.segment_contents_size = Some(found_element_position.wrapping_sub(self.segment_contents_position));
                self.last_top_level_element_position = found_element_position;
                streamer.seek_to_position(found_element_position)?;
                return Ok(position);
            }

            let found_element_size = streamer.read_element_size()?;

            crate::decoder_try_alloc!(self.seek_entries.try_reserve(1));
            self.seek_entries
                .entry(found_element_id)
                .or_insert(found_element_position);

            if found_element_id == element_id {
                position = Some(found_element_position);
                break;
            }

            let Some(found_element_size) = found_element_size else {
                break;
            };

            if segment_contents_end.is_none() && found_element_id == CLUSTER_ELEMENT_ID {
                break;
            }

            streamer.seek_to_position(streamer.position().saturating_add(found_element_size))?;
            self.last_top_level_element_position = streamer.position();

            if MATROSKA_TRACE_DEBUG {
                dbgln!("Skipped to position {}.", self.last_top_level_element_position);
            }
        }

        Ok(position)
    }

    pub fn parse_segment_information_element(streamer: &mut Streamer<'_>) -> DecoderErrorOr<SegmentInformation> {
        let mut segment_information = SegmentInformation::default();
        Reader::parse_master_element(streamer, "Segment Information", &mut |streamer, element_id| {
            match element_id as u32 {
                TIMESTAMP_SCALE_ID => {
                    segment_information.set_timestamp_scale(streamer.read_u64()?);
                    if MATROSKA_DEBUG {
                        dbgln!(
                            "Read TimestampScale attribute: {}",
                            segment_information.timestamp_scale()
                        );
                    }
                }
                MUXING_APP_ID => {
                    segment_information.set_muxing_app(streamer.read_string()?);
                    if MATROSKA_DEBUG {
                        dbgln!("Read MuxingApp attribute: {:?}", segment_information.muxing_app());
                    }
                }
                WRITING_APP_ID => {
                    segment_information.set_writing_app(streamer.read_string()?);
                    if MATROSKA_DEBUG {
                        dbgln!("Read WritingApp attribute: {:?}", segment_information.writing_app());
                    }
                }
                DURATION_ID => {
                    segment_information.set_duration_unscaled(streamer.read_float()?);
                    if MATROSKA_DEBUG {
                        dbgln!(
                            "Read Duration attribute: {}",
                            segment_information.duration_unscaled().unwrap()
                        );
                    }
                }
                _ => {
                    streamer.read_unknown_element()?;
                }
            }

            Ok(ElementIterationDecision::Continue)
        })?;

        if segment_information.timestamp_scale() == 0 {
            return Err(DecoderError::corrupted("TimestampScale was 0"));
        }

        Ok(segment_information)
    }

    fn parse_segment_information(&mut self, streamer: &mut Streamer<'_>) -> DecoderErrorOr<()> {
        let position =
            self.find_first_top_level_element_with_id(streamer, "Segment Information", SEGMENT_INFORMATION_ELEMENT_ID)?;
        let Some(position) = position else {
            return Err(DecoderError::corrupted("No Segment Information element found"));
        };
        streamer.seek_to_position(position)?;
        if streamer.read_element_id()? != SEGMENT_INFORMATION_ELEMENT_ID {
            return Err(DecoderError::corrupted(
                "Unexpected Matroska element when seeking to the Segment element",
            ));
        }
        self.segment_information = Reader::parse_segment_information_element(streamer)?;
        Ok(())
    }

    pub fn parse_track_entry(streamer: &mut Streamer<'_>) -> DecoderErrorOr<Arc<TrackEntry>> {
        let mut track_entry = TrackEntry::default();
        Reader::parse_master_element(streamer, "Track", &mut |streamer, element_id| {
            match element_id as u32 {
                TRACK_NUMBER_ID => {
                    track_entry.set_track_number(streamer.read_u64()?);
                    if MATROSKA_TRACE_DEBUG {
                        dbgln!("Read TrackNumber attribute: {}", track_entry.track_number());
                    }
                }
                TRACK_UID_ID => {
                    track_entry.set_track_uid(streamer.read_u64()?);
                    if MATROSKA_TRACE_DEBUG {
                        dbgln!("Read TrackUID attribute: {}", track_entry.track_uid());
                    }
                }
                TRACK_TYPE_ID => {
                    track_entry.set_track_type(TrackEntry::track_type_from_element_value(streamer.read_u64()?));
                    if MATROSKA_TRACE_DEBUG {
                        dbgln!("Read TrackType attribute: {}", track_entry.track_type() as u8);
                    }
                }
                TRACK_FLAG_DEFAULT_ID => {
                    track_entry.set_flag_default(streamer.read_u64()? != 0);
                    if MATROSKA_TRACE_DEBUG {
                        dbgln!("Read Track's FlagDefault attribute: {}", track_entry.flag_default());
                    }
                }
                TRACK_NAME_ID => {
                    track_entry.set_name(streamer.read_string()?);
                    if MATROSKA_TRACE_DEBUG {
                        dbgln!("Read Track's Name attribute: {:?}", track_entry.name());
                    }
                }
                TRACK_LANGUAGE_ID => {
                    track_entry.set_language(streamer.read_string()?);
                    if MATROSKA_TRACE_DEBUG {
                        dbgln!("Read Track's Language attribute: {:?}", track_entry.language());
                    }
                }
                TRACK_LANGUAGE_BCP_47_ID => {
                    track_entry.set_language_bcp_47(streamer.read_string()?);
                    if MATROSKA_TRACE_DEBUG {
                        dbgln!("Read Track's LanguageBCP47 attribute: {:?}", track_entry.language());
                    }
                }
                TRACK_CODEC_ID => {
                    track_entry.set_codec_id(streamer.read_string()?);
                    if MATROSKA_TRACE_DEBUG {
                        dbgln!("Read Track's CodecID attribute: {:?}", track_entry.codec_id());
                    }
                }
                TRACK_CODEC_PRIVATE_ID => {
                    let codec_private_size = streamer.read_variable_size_integer()?;
                    if codec_private_size > MAX_CODEC_CONFIGURATION_SIZE as u64 {
                        return Err(DecoderError::corrupted("Track's CodecPrivate element is too large"));
                    }
                    let codec_private_data = streamer.read_raw_octets(codec_private_size as usize)?;
                    track_entry.set_codec_private_data(codec_private_data);
                    if MATROSKA_TRACE_DEBUG {
                        dbgln!("Read Track's CodecPrivateData element");
                    }
                }
                TRACK_CODEC_DELAY_ID => {
                    track_entry.set_codec_delay(streamer.read_u64()?);
                    if MATROSKA_TRACE_DEBUG {
                        dbgln!("Read Track's CodecDelay attribute: {}", track_entry.codec_delay());
                    }
                }
                TRACK_SEEK_PRE_ROLL_ID => {
                    track_entry.set_seek_pre_roll(streamer.read_u64()?);
                    if MATROSKA_TRACE_DEBUG {
                        dbgln!("Read Track's SeekPreRoll attribute: {}", track_entry.seek_pre_roll());
                    }
                }
                TRACK_TIMESTAMP_SCALE_ID => {
                    track_entry.set_timestamp_scale(streamer.read_float()?);
                    if MATROSKA_TRACE_DEBUG {
                        dbgln!(
                            "Read Track's TrackTimestampScale attribute: {}",
                            track_entry.timestamp_scale()
                        );
                    }
                }
                TRACK_OFFSET_ID => {
                    track_entry.set_timestamp_offset(streamer.read_i64()?);
                    if MATROSKA_TRACE_DEBUG {
                        dbgln!("Read Track's TrackOffset attribute: {}", track_entry.timestamp_offset());
                    }
                }
                TRACK_DEFAULT_DURATION_ID => {
                    track_entry.set_default_duration(streamer.read_u64()?);
                    if MATROSKA_TRACE_DEBUG {
                        dbgln!(
                            "Read Track's DefaultDuration attribute: {}",
                            track_entry.default_duration()
                        );
                    }
                }
                TRACK_VIDEO_ID => {
                    track_entry.set_video_track(parse_video_track_information(streamer)?);
                }
                TRACK_AUDIO_ID => {
                    track_entry.set_audio_track(parse_audio_track_information(streamer)?);
                }
                _ => {
                    streamer.read_unknown_element()?;
                }
            }

            Ok(ElementIterationDecision::Continue)
        })?;

        if track_entry.track_type() == TrackType::Complex {
            // A mix of different other TrackType. The codec needs to define how the Matroska Player
            // should interpret such data.
            let codec_track_type = track_type_from_codec_id(codec_id_from_matroska_track_entry(&track_entry));
            match codec_track_type {
                track_type::TrackType::Video => {
                    track_entry.set_track_type(TrackType::Video);
                }
                track_type::TrackType::Audio => {
                    track_entry.set_track_type(TrackType::Audio);
                }
                track_type::TrackType::Subtitles => {
                    track_entry.set_track_type(TrackType::Subtitle);
                }
                track_type::TrackType::Unknown => {}
            }
        }

        if let Some(parsed_codec) = parse_codec_private_data(
            codec_id_from_matroska_track_entry(&track_entry),
            track_entry.codec_private_data(),
        ) {
            track_entry.set_parsed_codec(parsed_codec);
        }

        Ok(Arc::new(track_entry))
    }

    fn parse_tracks(&mut self, streamer: &mut Streamer<'_>) -> DecoderErrorOr<()> {
        let position = self.find_first_top_level_element_with_id(streamer, "Tracks", TRACK_ELEMENT_ID)?;
        let Some(position) = position else {
            return Err(DecoderError::corrupted("No Tracks element found"));
        };
        streamer.seek_to_position(position)?;

        if streamer.read_element_id()? != TRACK_ELEMENT_ID {
            return Err(DecoderError::corrupted(
                "Unexpected Matroska element when seeking to the Tracks element",
            ));
        }

        let tracks = &mut self.tracks;
        Reader::parse_master_element(streamer, "Tracks", &mut |streamer, element_id| {
            if element_id == u64::from(TRACK_ENTRY_ID) {
                let track_entry = Reader::parse_track_entry(streamer)?;
                if MATROSKA_DEBUG {
                    dbgln!("Parsed track {}", track_entry.track_number());
                }
                crate::decoder_try_alloc!(tracks.try_reserve(1));
                tracks.set(track_entry.track_number(), track_entry);
            } else {
                streamer.read_unknown_element()?;
            }

            Ok(ElementIterationDecision::Continue)
        })?;

        self.fix_track_quirks();

        Ok(())
    }

    fn fix_track_quirks(&mut self) {
        self.fix_ffmpeg_webm_quirk();
        self.synthesize_missing_aac_configurations();
    }

    fn synthesize_missing_aac_configurations(&mut self) {
        for (track_number, track) in self.tracks.iter_mut() {
            if codec_id_from_matroska_track_entry(track) != CodecID::AAC || !track.codec_private_data().is_empty() {
                continue;
            }
            let Some(audio_track) = track.audio_track() else {
                continue;
            };

            let codec_id = track.codec_id();
            let codec_id_view = codec_id.as_bytes();
            let Some(identifier) = aac_codec_identifier(codec_id_view) else {
                continue;
            };

            let mut spectral_band_replication_sample_rate: Option<u32> = None;
            if identifier.spectral_band_replication {
                spectral_band_replication_sample_rate = Some(clamp_to::<u32, _>(
                    audio_track
                        .output_sampling_frequency
                        .unwrap_or(audio_track.sampling_frequency * 2.0),
                ));
            }

            let configuration_record = aac::create_configuration_record(
                identifier.audio_object_type,
                clamp_to::<u32, _>(audio_track.sampling_frequency),
                clamp_to::<u8, _>(audio_track.channels),
                spectral_band_replication_sample_rate,
                &aac::GeneralAudioSpecificConfig::default(),
            );
            let configuration_record = match configuration_record {
                Ok(configuration_record) => configuration_record,
                Err(error) => {
                    if MATROSKA_DEBUG {
                        dbgln!(
                            "Could not describe track {}'s AAC stream: {}",
                            track_number,
                            error.description()
                        );
                    }
                    continue;
                }
            };
            Arc::make_mut(track).set_codec_private_data(configuration_record);
        }
    }

    fn fix_ffmpeg_webm_quirk(&mut self) {
        // In libavformat versions <= 59.30.100, blocks were not allowed to have negative timestamps. This means that
        // all blocks were shifted forward until any negative timestamps became zero.
        //
        // Additionally, the pre-skip value for Opus tracks was incorrectly scaled based on the audio sample rate when
        // it was written to the CodecDelay element.
        //
        // In order to get the correct timestamps, we must shift all tracks' timestamps back by the maximum of all the
        // tracks' codec-inherent delays, corrected based on the sample rate in the case of Opus.
        let muxing_app = self.segment_information.muxing_app().as_bytes();
        let libavformat_prefix = b"Lavf";

        if muxing_app.starts_with(libavformat_prefix) {
            let version_string = &muxing_app[libavformat_prefix.len()..];
            let split: Vec<&[u8]> = version_string
                .split(|&byte| byte == b'.')
                .filter(|part| !part.is_empty())
                .collect();

            if split.len() < 3 {
                return;
            }

            let to_number = |bytes: &[u8]| -> Option<u32> {
                let is_whitespace = |byte: &u8| b" \n\t\x0B\x0C\r".contains(byte);
                let start = bytes
                    .iter()
                    .position(|byte| !is_whitespace(byte))
                    .unwrap_or(bytes.len());
                let end = bytes
                    .iter()
                    .rposition(|byte| !is_whitespace(byte))
                    .map_or(start, |end| end.wrapping_add(1));
                ak::parse_ascii_digits::<u32>(&bytes[start..end], 10)
            };

            let is_affected_version = (|| {
                const FINAL_MAJOR_VERSION: u32 = 59;
                const FINAL_MINOR_VERSION: u32 = 30;
                const FINAL_MICRO_VERSION: u32 = 100;

                let major_version = to_number(split[0]);
                let Some(major_version) = major_version.filter(|&version| version <= FINAL_MAJOR_VERSION) else {
                    return false;
                };
                if major_version < FINAL_MAJOR_VERSION {
                    return true;
                }

                let minor_version = to_number(split[1]);
                let Some(minor_version) = minor_version.filter(|&version| version <= FINAL_MINOR_VERSION) else {
                    return false;
                };
                if minor_version < FINAL_MINOR_VERSION {
                    return true;
                }

                let micro_version = to_number(split[2]);
                micro_version.is_some_and(|version| version <= FINAL_MICRO_VERSION)
            })();
            if !is_affected_version {
                return;
            }

            let mut max_codec_delay: u64 = 0;
            for (_, track) in self.tracks.iter() {
                let mut delay = track.codec_delay();

                if codec_id_from_matroska_track_entry(track) == CodecID::Opus
                    && let Some(audio_track) = track.audio_track()
                {
                    let sampling_frequency = clamp_to::<u64, _>(audio_track.sampling_frequency);
                    if sampling_frequency == 0 {
                        return;
                    }
                    delay = delay.wrapping_mul(48_000).checked_div(sampling_frequency).unwrap();
                }

                max_codec_delay = max_codec_delay.max(delay);
            }

            let timestamp_scale = self.segment_information.timestamp_scale();
            max_codec_delay = max_codec_delay
                .wrapping_add(timestamp_scale / 2)
                .checked_div(timestamp_scale)
                .unwrap()
                .wrapping_mul(timestamp_scale);

            for (_, track) in self.tracks.iter_mut() {
                if track.codec_delay() != 0 {
                    continue;
                }
                Arc::make_mut(track).set_codec_delay(max_codec_delay);
            }

            let duration = self.segment_information.duration_unscaled();

            if let Some(duration) = duration {
                let max_codec_delay_in_duration_units =
                    max_codec_delay as f64 / self.segment_information.timestamp_scale() as f64;
                self.segment_information
                    .set_duration_unscaled(duration - max_codec_delay_in_duration_units);
            }
        }
    }

    pub fn duration(&self) -> Option<Duration> {
        self.segment_information.duration()
    }

    pub fn is_webm(&self) -> bool {
        self.header
            .as_ref()
            .is_some_and(|header| header.doc_type.as_bytes() == b"webm")
    }

    pub fn for_each_track(&self, callback: TrackEntryCallback<'_>) -> DecoderErrorOr<()> {
        for (_, track_entry) in self.tracks.iter() {
            let decision = callback(track_entry)?;
            if decision == ControlFlow::Break(()) {
                break;
            }
        }
        Ok(())
    }

    pub fn for_each_track_of_type(&self, r#type: TrackType, callback: TrackEntryCallback<'_>) -> DecoderErrorOr<()> {
        self.for_each_track(&mut |track_entry| {
            if track_entry.track_type() != r#type {
                return Ok(ControlFlow::Continue(()));
            }
            callback(track_entry)
        })
    }

    pub fn track_for_track_number(&self, track_number: u64) -> DecoderErrorOr<Arc<TrackEntry>> {
        let optional_track_entry = self.tracks.get(track_number);
        let Some(track_entry) = optional_track_entry else {
            return Err(DecoderError::format(
                DecoderErrorCategory::Invalid,
                format_args!("No track found with number {track_number}"),
            ));
        };
        Ok(track_entry.clone())
    }

    pub fn track_count(&self) -> DecoderErrorOr<usize> {
        Ok(self.tracks.len())
    }

    pub fn parse_cluster_element(streamer: &mut Streamer<'_>, timestamp_scale: u64) -> DecoderErrorOr<Cluster> {
        let mut timestamp: Option<u64> = None;

        let first_element_position = Reader::parse_master_element(streamer, "Cluster", &mut |streamer, element_id| {
            match element_id as u32 {
                TIMESTAMP_ID => {
                    timestamp = Some(streamer.read_u64()?);
                    return Ok(ElementIterationDecision::BreakHere);
                }
                _ => {
                    streamer.read_unknown_element()?;
                }
            }

            Ok(ElementIterationDecision::Continue)
        })?;

        let Some(timestamp) = timestamp else {
            return Err(DecoderError::corrupted("Cluster was missing a timestamp"));
        };
        if first_element_position == 0 {
            return Err(DecoderError::corrupted("Cluster had no children"));
        }

        if MATROSKA_TRACE_DEBUG {
            dbgln!("Seeking back to position {}", first_element_position);
        }
        streamer.seek_to_position(first_element_position)?;

        let mut cluster = Cluster::default();
        cluster.set_timestamp(Duration::from_nanoseconds(clamp_to::<i64, _>(
            timestamp.saturating_mul(timestamp_scale),
        )));
        Ok(cluster)
    }

    // Empty for a block that came without alpha.
    pub fn read_alpha_of_block(streamer: &mut Streamer<'_>, block: &Block) -> DecoderErrorOr<Option<Box<[u8]>>> {
        let extent = block.alpha_extent();
        let Some(extent) = extent.filter(|extent| extent.size != 0) else {
            return Ok(None);
        };
        streamer.seek_to_position(extent.position)?;
        Ok(Some(streamer.read_raw_octets(extent.size)?))
    }

    pub fn parse_simple_block(
        streamer: &mut Streamer<'_>,
        cluster_timestamp: Duration,
        segment_timestamp_scale: u64,
        contexts: &TrackBlockContexts,
    ) -> DecoderErrorOr<Block> {
        let mut block = Block::default();

        let content_size = streamer.read_variable_size_integer()?;
        let Some(content_end) = streamer.position().checked_add(content_size as usize) else {
            return Err(DecoderError::corrupted(
                "SimpleBlock extends past the representable size",
            ));
        };

        block.set_track_number(streamer.read_variable_size_integer()?);

        let timestamp_offset = streamer.read_i16()?;

        let flags = streamer.read_octet()?;
        block.set_only_keyframes((flags & (1u8 << 7u8)) != 0);
        block.set_invisible((flags & (1u8 << 3u8)) != 0);
        block.set_lacing(Lacing::from_bits((flags & 0b110u8) >> 1u8));
        block.set_discardable((flags & 1u8) != 0);

        let data_position = streamer.position();
        if content_end < data_position {
            return Err(DecoderError::corrupted("SimpleBlock is smaller than its header"));
        }
        let data_size = content_end.wrapping_sub(data_position);
        block.set_data(data_position, data_size);

        streamer.read_and_discard_octets(data_size)?;

        if let Some(context) = contexts.get(&block.track_number()) {
            block.set_timestamp(block_timestamp_to_duration(
                cluster_timestamp,
                segment_timestamp_scale,
                context,
                timestamp_offset,
            ));
        }

        Ok(block)
    }

    pub fn parse_block_group(
        streamer: &mut Streamer<'_>,
        cluster_timestamp: Duration,
        segment_timestamp_scale: u64,
        contexts: &TrackBlockContexts,
    ) -> DecoderErrorOr<Block> {
        let mut block = Block::default();
        let mut timestamp_offset: i16 = 0;
        let mut raw_block_duration: Option<u64> = None;

        let mut parsed_a_block = false;
        let mut has_reference_block = false;
        Reader::parse_master_element(streamer, "BlockGroup", &mut |streamer, element_id| {
            match element_id as u32 {
                BLOCK_ID => {
                    if parsed_a_block {
                        return Err(DecoderError::with_description(
                            DecoderErrorCategory::Corrupted,
                            "Block group contained multiple blocks",
                        ));
                    }

                    let content_size = streamer.read_variable_size_integer()?;
                    let Some(content_end) = streamer.position().checked_add(content_size as usize) else {
                        return Err(DecoderError::corrupted("Block extends past the representable size"));
                    };

                    block.set_track_number(streamer.read_variable_size_integer()?);
                    timestamp_offset = streamer.read_i16()?;

                    let flags = streamer.read_octet()?;
                    block.set_invisible((flags & (1u8 << 3)) != 0);
                    block.set_lacing(Lacing::from_bits((flags & 0b110) >> 1u8));

                    let data_position = streamer.position();
                    if content_end < data_position {
                        return Err(DecoderError::corrupted("Block is smaller than its header"));
                    }
                    let data_size = content_end.wrapping_sub(data_position);
                    block.set_data(data_position, data_size);

                    streamer.read_and_discard_octets(data_size)?;
                    parsed_a_block = true;
                }
                BLOCK_DURATION_ID => {
                    raw_block_duration = Some(streamer.read_u64()?);
                }
                REFERENCE_BLOCK_ID => {
                    has_reference_block = true;
                    streamer.read_unknown_element()?;
                }
                BLOCK_ADDITIONS_ID => {
                    parse_or_skip_block_additions(streamer, &mut block)?;
                }
                _ => {
                    streamer.read_unknown_element()?;
                }
            }

            Ok(ElementIterationDecision::Continue)
        })?;

        if !parsed_a_block {
            return Err(DecoderError::corrupted("Block group contained no block"));
        }

        // https://www.matroska.org/technical/elements.html
        // If the BlockGroup doesn't have a ReferenceBlock element, then the Block it contains can be decoded without
        // using any other Block data.
        block.set_only_keyframes(!has_reference_block);

        if let Some(context) = contexts.get(&block.track_number()) {
            block.set_timestamp(block_timestamp_to_duration(
                cluster_timestamp,
                segment_timestamp_scale,
                context,
                timestamp_offset,
            ));

            if let Some(raw_block_duration) = raw_block_duration {
                let mut duration_nanoseconds =
                    clamp_to::<i64, _>(raw_block_duration).saturating_mul(clamp_to::<i64, _>(segment_timestamp_scale));
                if context.timestamp_scale != 1.0 {
                    duration_nanoseconds = clamp_to::<i64, _>(duration_nanoseconds as f64 * context.timestamp_scale);
                }
                block.set_duration(Duration::from_nanoseconds(duration_nanoseconds));
            }
        }

        Ok(block)
    }

    pub fn create_sample_iterator(&self, track_number: Option<u64>) -> DecoderErrorOr<SampleIterator> {
        self.create_sample_iterator_at_byte_position(0, track_number)
    }

    pub fn create_sample_iterator_at_byte_position(
        &self,
        position: usize,
        track_number: Option<u64>,
    ) -> DecoderErrorOr<SampleIterator> {
        let mut cluster_position: Option<usize> = None;

        if self.first_cluster_position >= position {
            cluster_position = Some(self.first_cluster_position);
        } else {
            for (track_number_with_cues, cue_points) in self.cues.get().into_iter().flatten() {
                if track_number.is_some_and(|track_number| track_number != *track_number_with_cues) {
                    continue;
                }
                for cue_point in cue_points {
                    let Some(cue_cluster_position) = self
                        .segment_contents_position
                        .checked_add(cue_point.position.cluster_position())
                    else {
                        return Err(DecoderError::corrupted(
                            "Cue point's cluster position extends past the representable size",
                        ));
                    };
                    if cue_cluster_position < position {
                        continue;
                    }
                    if cluster_position.is_none_or(|cluster_position| cue_cluster_position < cluster_position) {
                        cluster_position = Some(cue_cluster_position);
                    }
                }
            }
        }

        let Some(cluster_position) = cluster_position else {
            return Err(DecoderError::format(
                DecoderErrorCategory::EndOfStream,
                format_args!("Could not find a Cluster element after {position}"),
            ));
        };

        if MATROSKA_DEBUG {
            dbgln!(
                "Creating sample iterator starting at {} relative to segment at {}",
                cluster_position,
                self.segment_contents_position
            );
        }
        let mut track_contexts = TrackBlockContexts::new();
        if let Some(track_number) = track_number {
            let track = self.track_for_track_number(track_number)?;
            track_contexts.insert(track_number, TrackBlockContext::from_track_entry(&track));
        } else {
            for (number, track_entry) in self.tracks.iter() {
                track_contexts.insert(number, TrackBlockContext::from_track_entry(track_entry));
            }
        }
        Ok(SampleIterator::new(
            track_number,
            track_contexts,
            self.segment_information.timestamp_scale(),
            self.segment_contents_position,
            cluster_position,
        ))
    }

    /// Reads the cues unless that was done before, waiting for the data if necessary. If this fails, they can be read
    /// later. A file whose cues are damaged is treated as one without any.
    pub fn load_cues(&self, stream_cursor: &mut dyn MediaStreamCursor) -> DecoderErrorOr<()> {
        if self.cues.get().is_some() {
            return Ok(());
        }
        let cues = match self.clone().parse_cues(&mut Streamer::new(stream_cursor)) {
            Ok(cues) => cues,
            Err(error)
                if matches!(
                    error.category(),
                    DecoderErrorCategory::Corrupted | DecoderErrorCategory::EndOfStream
                ) =>
            {
                dbgln!("Not using the cues of a Matroska file: {}", error.description());
                Cues::new()
            }
            Err(error) => return Err(error),
        };
        let _ = self.cues.set(cues);
        Ok(())
    }

    /// Reads the cues unless that was done before, if all of them can be read with a cursor that does not wait for data.
    pub fn load_cues_if_available(&self, non_blocking_cursor: &mut dyn MediaStreamCursor) {
        // NB: To such a cursor, data that is yet to arrive looks like the end of the stream, so finding no cues does not
        //     mean that there are none.
        if self.cues.get().is_none()
            && let Ok(cues) = self.clone().parse_cues(&mut Streamer::new(non_blocking_cursor))
            && !cues.is_empty()
        {
            let _ = self.cues.set(cues);
        }
    }

    fn parse_cues(&mut self, streamer: &mut Streamer<'_>) -> DecoderErrorOr<Cues> {
        let mut cues = Cues::new();

        let position = self.find_first_top_level_element_with_id(streamer, "Cues", CUES_ID)?;
        let Some(position) = position else {
            return Ok(cues);
        };
        streamer.seek_to_position(position)?;
        if streamer.read_element_id()? != CUES_ID {
            dbgln!("Unexpected Matroska element when seeking to the Cues element, skipping parsing.");
            return Ok(cues);
        }

        let timestamp_scale = self.segment_information.timestamp_scale();
        let tracks = &self.tracks;
        Reader::parse_master_element(streamer, "Cues", &mut |streamer, element_id| {
            match element_id as u32 {
                CUE_POINT_ID => {
                    let cue_point = parse_cue_point(streamer, timestamp_scale, tracks)?;

                    // FIXME: Verify that these are already in order of timestamp. If they are not, return a corrupted
                    //        error for now, but if it turns out that Matroska files with out-of-order cue points are
                    //        valid, sort them instead.

                    for (track_id, track_position) in cue_point.track_positions().iter() {
                        let cue_points_for_track = cues.entry(track_id).or_default();
                        cue_points_for_track.push(TrackCuePoint {
                            timestamp: cue_point.timestamp(),
                            position: *track_position,
                        });
                    }
                }
                _ => {
                    return Err(DecoderError::format(
                        DecoderErrorCategory::Corrupted,
                        format_args!("Unknown Cues child ID {element_id:#010x}"),
                    ));
                }
            }

            Ok(ElementIterationDecision::Continue)
        })?;

        Ok(cues)
    }

    pub fn find_cue_point_index_at_or_before(
        cue_points: &[TrackCuePoint],
        total_duration: Option<Duration>,
        target: Duration,
    ) -> usize {
        assert!(!cue_points.is_empty());

        // Take a guess at where in the cues the target will be and correct from there.
        let mut index: usize = 0;
        if let Some(total_duration) = total_duration
            && total_duration.to_nanoseconds() > 0
        {
            let guess = (target.to_nanoseconds() as u64)
                .wrapping_mul(cue_points.len() as u64)
                .checked_div(total_duration.to_nanoseconds() as u64)
                .unwrap();
            index = guess.clamp(0, cue_points.len().wrapping_sub(1) as u64) as usize;
        }
        if MATROSKA_DEBUG {
            dbgln!(
                "Finding Matroska cue points for timestamp {}ms starting from cue at {}ms",
                target.to_milliseconds(),
                cue_points[index].timestamp.to_milliseconds()
            );
        }

        if cue_points[index].timestamp > target {
            while index > 0 && cue_points[index].timestamp > target {
                index = index.wrapping_sub(1);
                if MATROSKA_DEBUG {
                    dbgln!(
                        "Checking previous cue point {}ms",
                        cue_points[index].timestamp.to_milliseconds()
                    );
                }
            }
            if cue_points[index].timestamp > target {
                return 0;
            }
            return index;
        }

        while index.wrapping_add(1) < cue_points.len() {
            let next_cue_point = &cue_points[index.wrapping_add(1)];
            if MATROSKA_DEBUG {
                dbgln!(
                    "Checking future cue point {}ms",
                    next_cue_point.timestamp.to_milliseconds()
                );
            }
            if next_cue_point.timestamp > target {
                break;
            }
            index = index.wrapping_add(1);
        }
        index
    }

    fn seek_to_cue_for_timestamp(
        &self,
        stream_cursor: &mut dyn MediaStreamCursor,
        iterator: &mut SampleIterator,
        timestamp: Duration,
        cue_points: &[TrackCuePoint],
        target: CuePointTarget,
    ) -> DecoderErrorOr<()> {
        let index =
            Reader::find_cue_point_index_at_or_before(cue_points, self.segment_information.duration(), timestamp);
        iterator.seek_to_cue_point(stream_cursor, &cue_points[index], target)?;
        Ok(())
    }

    pub fn seek_to_random_access_point(
        &self,
        stream_cursor: &mut dyn MediaStreamCursor,
        mut iterator: SampleIterator,
        mut timestamp: Duration,
    ) -> DecoderErrorOr<SampleIterator> {
        assert!(iterator.track_number.is_some());
        let track_number = iterator.track_number.unwrap();
        let seek_pre_roll = iterator.track_block_contexts.get(&track_number).unwrap().seek_pre_roll;
        timestamp -= Duration::from_nanoseconds(clamp_to::<i64, _>(seek_pre_roll));

        // OPTIMIZATION: The start of the file can be found without the cues.
        if timestamp > Duration::zero() {
            self.load_cues(stream_cursor)?;
        }

        let mut cue_points = self.cue_points_for_track(track_number);
        let mut seek_target = CuePointTarget::Block;

        // If no cues are present for the track, use the first track's cues.
        if cue_points.is_none() && self.cues.get().is_some_and(|cues| !cues.is_empty()) {
            let first_track_number = self.tracks.first_key().unwrap();
            cue_points = self.cue_points_for_track(first_track_number);
            seek_target = CuePointTarget::Cluster;
        }

        if let Some(cue_points) = cue_points {
            self.seek_to_cue_for_timestamp(stream_cursor, &mut iterator, timestamp, cue_points, seek_target)?;
            assert!(iterator.last_timestamp().is_some());
        }

        if let Some(last_timestamp) = iterator.last_timestamp()
            && timestamp >= last_timestamp
        {
            let keyframe = search_clusters_for_keyframe_before_timestamp(stream_cursor, iterator.clone(), timestamp)?;
            if let Some(keyframe) = keyframe {
                return Ok(keyframe);
            }
        }

        // If the timestamp is before the iterator's current position, or no keyframe lies between that position and the
        // timestamp, then the keyframe is behind us, so we need to start from the beginning of the Segment.
        if timestamp > Duration::zero() {
            warnln!(
                "Seeking track {} to {}s required restarting the sample iterator from the start, streaming may be broken for this file.",
                track_number,
                timestamp
            );
        }
        iterator = self.create_sample_iterator(iterator.track_number)?;
        let keyframe = search_clusters_for_keyframe_before_timestamp(stream_cursor, iterator.clone(), timestamp)?;
        // The first block is the random access point even if it isn't marked as a keyframe.
        Ok(keyframe.unwrap_or(iterator))
    }

    /// The cue points of a track, if the cues were read and have any for it.
    pub fn cue_points_for_track(&self, track_number: u64) -> Option<&[TrackCuePoint]> {
        self.cues.get()?.get(&track_number).map(Vec::as_slice)
    }

    pub fn earliest_possible_position(&self, cursor: &mut dyn MediaStreamCursor) -> Duration {
        let mut tracks_without_blocks: HashSet<u64> = HashSet::new();
        for (track_number, track) in self.tracks.iter() {
            if matches!(track.track_type(), TrackType::Video | TrackType::Audio) {
                tracks_without_blocks.insert(track_number);
            }
        }

        let iterator_or_error = self.create_sample_iterator(None);
        let Ok(mut iterator) = iterator_or_error else {
            return Duration::zero();
        };

        let mut earliest: Option<Duration> = None;
        while !tracks_without_blocks.is_empty() {
            let block_or_error = iterator.next_block(cursor);
            let Ok(block) = block_or_error else {
                break;
            };

            let Some(timestamp) = block.timestamp() else {
                continue;
            };
            if !tracks_without_blocks.remove(&block.track_number()) {
                continue;
            }
            earliest = Some(earliest.unwrap_or(Duration::max()).min(timestamp));
        }

        earliest.unwrap_or(Duration::zero()).max(Duration::zero())
    }

    pub fn buffered_time_ranges_by_track(
        &mut self,
        cursor: &mut dyn MediaStreamCursor,
        byte_ranges: &[ByteRange],
    ) -> Vec<BufferedRangesScan> {
        // The stream may drop the end of the file later, so take the cues while they are there. Looking for cues that the
        // file does not point to would take too long to do every time.
        if self.seek_entries.contains_key(&CUES_ID) {
            self.load_cues_if_available(cursor);
        }

        let create_iterator =
            |reader: &Reader, cursor: &mut dyn MediaStreamCursor, position: usize| -> Option<SampleIterator> {
                // Only the cues say where the first cluster after a gap starts.
                if position > reader.first_cluster_position {
                    reader.load_cues_if_available(cursor);
                }
                reader.create_sample_iterator_at_byte_position(position, None).ok()
            };

        let mut cached_range_index: usize = 0;
        let mut byte_range_index: usize = 0;
        while byte_range_index < byte_ranges.len() {
            let byte_range = &byte_ranges[byte_range_index];
            assert!(byte_range.start < byte_range.end);

            let previous_byte_range = byte_ranges.get(byte_range_index.wrapping_sub(1));
            if let Some(previous_byte_range) = previous_byte_range {
                assert!(previous_byte_range.end < byte_range.start);
            }

            // If the current byte range precedes the current cached range, insert a new one for that byte range.
            // Restart the loop with the same cached range.
            if self
                .buffered_ranges
                .get(cached_range_index)
                .is_none_or(|cached_range| byte_range.start < cached_range.start)
            {
                let new_cached_range = BufferedRange {
                    start: byte_range.start,
                    end: byte_range.end,
                    iterator: create_iterator(self, cursor, byte_range.start),
                    tracks: HashMap::new(),
                };
                self.buffered_ranges.insert(cached_range_index, new_cached_range);
                cached_range_index = cached_range_index.wrapping_add(1);
                byte_range_index = byte_range_index.wrapping_add(1);
                continue;
            }

            // If the current range's start matches, just update the end and advance. If it shrunk, clear the scan.
            if byte_range.start == self.buffered_ranges[cached_range_index].start {
                if byte_range.end >= self.buffered_ranges[cached_range_index].end {
                    self.buffered_ranges[cached_range_index].end = byte_range.end;
                    // The cues may have arrived since the range was first seen without them.
                    if self.buffered_ranges[cached_range_index].iterator.is_none() && self.cues.get().is_some() {
                        self.buffered_ranges[cached_range_index].iterator = self
                            .create_sample_iterator_at_byte_position(byte_range.start, None)
                            .ok();
                    }
                } else {
                    self.buffered_ranges[cached_range_index] = BufferedRange {
                        start: byte_range.start,
                        end: byte_range.end,
                        iterator: create_iterator(self, cursor, byte_range.start),
                        tracks: HashMap::new(),
                    };
                }
                cached_range_index = cached_range_index.wrapping_add(1);
                byte_range_index = byte_range_index.wrapping_add(1);
                continue;
            }

            if let Some(previous_cached_range) = self.buffered_ranges.get(cached_range_index.wrapping_sub(1)) {
                let cached_range = &self.buffered_ranges[cached_range_index];
                assert!(previous_cached_range.start < cached_range.start);

                // If the current cached range is entirely encompassed by the previous one, then remove that range.
                // We'll need to rescan its contents.
                if previous_cached_range.end >= cached_range.end {
                    self.buffered_ranges.remove(cached_range_index);
                    continue;
                }
            }

            // The range has shifted forward. We'll need to re-read from the new start position.
            let mut new_iterator = create_iterator(self, cursor, byte_range.start);

            // If the cached range's last read is still contained in the new byte range, we can keep using its end time.
            // Just grab the first frame at the new byte range's start and update the cached range's start from it.
            let cached_range = &mut self.buffered_ranges[cached_range_index];
            if let (Some(cached_iterator), Some(new_iterator)) = (&cached_range.iterator, &mut new_iterator) {
                let last_cached_position = cached_iterator.position();
                if byte_range.start <= last_cached_position && last_cached_position <= byte_range.end {
                    let first_block = new_iterator.next_block(cursor);

                    if let Ok(first_block) = &first_block
                        && let Some(new_time_start) = first_block.timestamp()
                    {
                        cached_range.start = byte_range.start;
                        cached_range.end = byte_range.end;
                        // The evicted front may have carried any track's earliest blocks; the first
                        // block remaining is the earliest coverage still claimable for every track.
                        for track in cached_range.tracks.values_mut() {
                            track.interval.start = track.interval.start.max(new_time_start);
                        }
                        cached_range_index = cached_range_index.wrapping_add(1);
                        byte_range_index = byte_range_index.wrapping_add(1);
                        continue;
                    }
                }
            }

            // Otherwise, we have to reset everything for this range.
            *cached_range = BufferedRange {
                start: byte_range.start,
                end: byte_range.end,
                iterator: new_iterator,
                tracks: HashMap::new(),
            };
            cached_range_index = cached_range_index.wrapping_add(1);
            byte_range_index = byte_range_index.wrapping_add(1);
        }

        // Remove any leftover ranges. We should be left with only the exact ranges provided to us.
        self.buffered_ranges.truncate(cached_range_index);

        // All previously known buffered ranges are now matched up or discarded. Iterate the blocks to update each
        // track's interval end times.
        assert!(self.buffered_ranges.len() == byte_ranges.len());

        for (cached_range, byte_range) in self.buffered_ranges.iter_mut().zip(byte_ranges) {
            assert!(cached_range.start == byte_range.start);
            assert!(cached_range.end == byte_range.end);

            if let Some(iterator) = &mut cached_range.iterator
                && iterator.position() < cached_range.end
            {
                while iterator.position() < byte_range.end {
                    let iterator_before_block = iterator.clone();
                    let block_or_error = iterator.next_block(cursor);
                    let Ok(block) = block_or_error else {
                        break;
                    };
                    if iterator.position() > byte_range.end {
                        *iterator = iterator_before_block;
                        break;
                    }
                    let Some(timestamp) = block.timestamp() else { continue };
                    let Some(entry) = self.tracks.get(block.track_number()) else {
                        continue;
                    };
                    let track = cached_range
                        .tracks
                        .entry(block.track_number())
                        .or_insert_with(|| BufferedTrack {
                            interval: Range {
                                start: timestamp,
                                end: timestamp,
                            },
                            frame_reader: BlockFrameReader::new(entry.clone(), iterator.timestamp_precision()),
                            last_block: None,
                        });
                    if track.frame_reader.needs_packet_history() {
                        track.extend_to_block_end(cursor, &block);
                    } else if let Some(duration) = block.duration() {
                        track.interval.end = track.interval.end.max(timestamp + duration);
                    } else if track
                        .last_block
                        .as_ref()
                        .is_none_or(|last| block.timestamp() >= last.timestamp())
                    {
                        track.last_block = Some(block);
                    }
                }
                for track in cached_range.tracks.values_mut() {
                    if let Some(block) = track.last_block.take() {
                        track.extend_to_block_end(cursor, &block);
                    }
                }
            }
        }

        // Produce a scan for each video and audio track in the file, even those without any samples.
        let mut scans = Vec::new();
        for (track_number, track) in self.tracks.iter() {
            if track.track_type() != TrackType::Video && track.track_type() != TrackType::Audio {
                continue;
            }

            let mut scan = BufferedRangesScan {
                track_identifier: track_number,
                ..Default::default()
            };
            for cached_range in &self.buffered_ranges {
                let Some(track) = cached_range.tracks.get(&track_number) else {
                    continue;
                };
                let interval = &track.interval;
                // Data from the first cluster onward is playable from the start of the timeline.
                let mut start = Duration::zero().max(interval.start);
                if cached_range.start <= self.first_cluster_position {
                    start = Duration::zero();
                }
                scan.time_ranges.add_range(start, interval.end, Duration::zero());
            }
            scan.last_byte_range_has_samples = self
                .buffered_ranges
                .last()
                .is_some_and(|last| last.tracks.contains_key(&track_number));
            scans.push(scan);
        }
        scans
    }
}

fn parse_mastering_metadata(streamer: &mut Streamer<'_>) -> DecoderErrorOr<Option<MasteringDisplayColorVolume>> {
    let mut volume = MasteringDisplayColorVolume::default();
    // A field the element leaves out stays NaN, so the volume is only kept when every field is present.
    volume.red.x = f32::NAN;
    volume.red.y = f32::NAN;
    volume.green.x = f32::NAN;
    volume.green.y = f32::NAN;
    volume.blue.x = f32::NAN;
    volume.blue.y = f32::NAN;
    volume.white_point.x = f32::NAN;
    volume.white_point.y = f32::NAN;
    volume.maximum_luminance = f32::NAN;
    volume.minimum_luminance = f32::NAN;
    let mut is_usable = true;

    Reader::parse_master_element(streamer, "MasteringMetadata", &mut |streamer, element_id| {
        let mut read_value = |streamer: &mut Streamer<'_>, value: &mut f32| -> DecoderErrorOr<()> {
            let value_position = streamer.position();
            let value_or_error = streamer.read_float();
            match value_or_error {
                Ok(read) => {
                    *value = read as f32;
                    Ok(())
                }
                Err(error) => {
                    if error.category() != DecoderErrorCategory::Invalid {
                        return Err(error);
                    }
                    streamer.seek_to_position(value_position)?;
                    streamer.read_unknown_element()?;
                    is_usable = false;
                    Ok(())
                }
            }
        };
        match element_id as u32 {
            PRIMARY_R_CHROMATICITY_X_ID => read_value(streamer, &mut volume.red.x)?,
            PRIMARY_R_CHROMATICITY_Y_ID => read_value(streamer, &mut volume.red.y)?,
            PRIMARY_G_CHROMATICITY_X_ID => read_value(streamer, &mut volume.green.x)?,
            PRIMARY_G_CHROMATICITY_Y_ID => read_value(streamer, &mut volume.green.y)?,
            PRIMARY_B_CHROMATICITY_X_ID => read_value(streamer, &mut volume.blue.x)?,
            PRIMARY_B_CHROMATICITY_Y_ID => read_value(streamer, &mut volume.blue.y)?,
            WHITE_POINT_CHROMATICITY_X_ID => read_value(streamer, &mut volume.white_point.x)?,
            WHITE_POINT_CHROMATICITY_Y_ID => read_value(streamer, &mut volume.white_point.y)?,
            LUMINANCE_MAX_ID => read_value(streamer, &mut volume.maximum_luminance)?,
            LUMINANCE_MIN_ID => read_value(streamer, &mut volume.minimum_luminance)?,
            _ => {
                streamer.read_unknown_element()?;
            }
        }

        Ok(ElementIterationDecision::Continue)
    })?;

    if MATROSKA_TRACE_DEBUG {
        dbgln!(
            "Read Colour's MasteringMetadata with luminance {} to {}",
            volume.minimum_luminance,
            volume.maximum_luminance
        );
    }
    if !is_usable {
        return Ok(None);
    }
    // https://www.rfc-editor.org/rfc/rfc9559#section-5.1.4.1.28.31: chromaticities range from 0 to 1, and luminances
    // are at least 0.
    let chromaticity_values = [
        volume.red.x,
        volume.red.y,
        volume.green.x,
        volume.green.y,
        volume.blue.x,
        volume.blue.y,
        volume.white_point.x,
        volume.white_point.y,
    ];
    let luminance_values = [volume.maximum_luminance, volume.minimum_luminance];
    for value in chromaticity_values {
        if !value.is_finite() || value < 0.0 || value > 1.0 {
            return Ok(None);
        }
    }
    for value in luminance_values {
        if !value.is_finite() || value < 0.0 {
            return Ok(None);
        }
    }
    Ok(Some(volume))
}

fn read_light_level_or_skip_if_malformed(streamer: &mut Streamer<'_>) -> DecoderErrorOr<Option<u16>> {
    let value_position = streamer.position();
    let value_or_error = streamer.read_u64();
    let error = match value_or_error {
        Ok(value) => return Ok(Some(clamp_to::<u16, _>(value))),
        Err(error) => error,
    };
    if error.category() != DecoderErrorCategory::Corrupted {
        return Err(error);
    }
    streamer.seek_to_position(value_position)?;
    streamer.read_unknown_element()?;
    Ok(None)
}

fn parse_video_color_information(streamer: &mut Streamer<'_>) -> DecoderErrorOr<ColorFormat> {
    let mut color_format = ColorFormat::default();

    Reader::parse_master_element(streamer, "Colour", &mut |streamer, element_id| {
        match element_id as u32 {
            PRIMARIES_ID => {
                color_format.color_primaries = color_primaries_from_code_point(streamer.read_u64()?);
                if MATROSKA_TRACE_DEBUG {
                    dbgln!(
                        "Read Colour's Primaries attribute: {}",
                        color_primaries_to_string(color_format.color_primaries)
                    );
                }
            }
            TRANSFER_CHARACTERISTICS_ID => {
                color_format.transfer_characteristics = transfer_characteristics_from_code_point(streamer.read_u64()?);
                if MATROSKA_TRACE_DEBUG {
                    dbgln!(
                        "Read Colour's TransferCharacteristics attribute: {}",
                        transfer_characteristics_to_string(color_format.transfer_characteristics)
                    );
                }
            }
            MATRIX_COEFFICIENTS_ID => {
                color_format.matrix_coefficients = matrix_coefficients_from_code_point(streamer.read_u64()?);
                if MATROSKA_TRACE_DEBUG {
                    dbgln!(
                        "Read Colour's MatrixCoefficients attribute: {}",
                        matrix_coefficients_to_string(color_format.matrix_coefficients)
                    );
                }
            }
            RANGE_ID => {
                color_format.range = ColorRange::from_underlying(streamer.read_u64()? as u8);
                if MATROSKA_TRACE_DEBUG {
                    dbgln!("Read Colour's Range attribute: {}", color_format.range.to_underlying());
                }
            }
            BITS_PER_CHANNEL_ID => {
                color_format.bits_per_channel = streamer.read_u64()?;
                if MATROSKA_TRACE_DEBUG {
                    dbgln!(
                        "Read Colour's BitsPerChannel attribute: {}",
                        color_format.bits_per_channel
                    );
                }
            }
            MAX_CLL_ID => {
                if let Some(level) = read_light_level_or_skip_if_malformed(streamer)? {
                    color_format
                        .content_light_level_information
                        .get_or_insert_with(ContentLightLevelInformation::default)
                        .maximum_content_light_level = level;
                    if MATROSKA_TRACE_DEBUG {
                        dbgln!("Read Colour's MaxCLL attribute: {}", level);
                    }
                }
            }
            MAX_FALL_ID => {
                if let Some(level) = read_light_level_or_skip_if_malformed(streamer)? {
                    color_format
                        .content_light_level_information
                        .get_or_insert_with(ContentLightLevelInformation::default)
                        .maximum_frame_average_light_level = level;
                    if MATROSKA_TRACE_DEBUG {
                        dbgln!("Read Colour's MaxFALL attribute: {}", level);
                    }
                }
            }
            MASTERING_METADATA_ID => {
                color_format.mastering_display_color_volume = parse_mastering_metadata(streamer)?;
            }
            _ => {
                streamer.read_unknown_element()?;
            }
        }

        Ok(ElementIterationDecision::Continue)
    })?;

    Ok(color_format)
}

fn parse_video_track_information(streamer: &mut Streamer<'_>) -> DecoderErrorOr<VideoTrack> {
    let mut video_track = VideoTrack::default();

    Reader::parse_master_element(streamer, "VideoTrack", &mut |streamer, element_id| {
        match element_id as u32 {
            PIXEL_WIDTH_ID => {
                video_track.pixel_width = streamer.read_u64()?;
                if MATROSKA_TRACE_DEBUG {
                    dbgln!("Read VideoTrack's PixelWidth attribute: {}", video_track.pixel_width);
                }
            }
            PIXEL_HEIGHT_ID => {
                video_track.pixel_height = streamer.read_u64()?;
                if MATROSKA_TRACE_DEBUG {
                    dbgln!("Read VideoTrack's PixelHeight attribute: {}", video_track.pixel_height);
                }
            }
            COLOR_ENTRY_ID => {
                video_track.color_format = parse_video_color_information(streamer)?;
            }
            ALPHA_MODE_ID => {
                // https://www.rfc-editor.org/rfc/rfc9559#section-5.1.4.1.28.4
                // 1: The BlockAdditional element with BlockAddID of "1" contains alpha channel data.
                video_track.says_block_additions_hold_alpha = streamer.read_u64()? == 1;
            }
            _ => {
                streamer.read_unknown_element()?;
            }
        }

        Ok(ElementIterationDecision::Continue)
    })?;

    Ok(video_track)
}

fn parse_audio_track_information(streamer: &mut Streamer<'_>) -> DecoderErrorOr<AudioTrack> {
    let mut audio_track = AudioTrack::default();

    Reader::parse_master_element(streamer, "AudioTrack", &mut |streamer, element_id| {
        match element_id as u32 {
            CHANNELS_ID => {
                audio_track.channels = streamer.read_u64()?;
                if MATROSKA_TRACE_DEBUG {
                    dbgln!("Read AudioTrack's Channels attribute: {}", audio_track.channels);
                }
            }
            SAMPLING_FREQUENCY_ID => {
                audio_track.sampling_frequency = streamer.read_float()?;
                if MATROSKA_TRACE_DEBUG {
                    dbgln!(
                        "Read AudioTrack's SamplingFrequency attribute: {}",
                        audio_track.sampling_frequency
                    );
                }
            }
            OUTPUT_SAMPLING_FREQUENCY_ID => {
                audio_track.output_sampling_frequency = Some(streamer.read_float()?);
                if MATROSKA_TRACE_DEBUG {
                    dbgln!(
                        "Read AudioTrack's OutputSamplingFrequency attribute: {}",
                        audio_track.output_sampling_frequency.unwrap()
                    );
                }
            }
            BIT_DEPTH_ID => {
                audio_track.bit_depth = streamer.read_u64()?;
                if MATROSKA_TRACE_DEBUG {
                    dbgln!("Read AudioTrack's BitDepth attribute: {}", audio_track.bit_depth);
                }
            }
            _ => {
                streamer.read_unknown_element()?;
            }
        }

        Ok(ElementIterationDecision::Continue)
    })?;

    Ok(audio_track)
}

fn parse_codec_private_data(codec_id: CodecID, codec_private_data: &[u8]) -> Option<ParsedCodec> {
    match codec_id {
        CodecID::AAC => aac::parse_configuration_record(codec_private_data, aac::MPEG4_AUDIO_OBJECT_TYPE_INDICATION)
            .map(ParsedCodec::from_aac),
        CodecID::AV1 => av1::parse_configuration_record(codec_private_data).map(ParsedCodec::from_av1),
        CodecID::H264 => h264::parse_configuration_record(codec_private_data).map(ParsedCodec::from_h264),
        CodecID::H265 => h265::parse_configuration_record(codec_private_data).map(ParsedCodec::from_h265),
        // According to the WebM Project, VP9's CodecPrivate data uses tagged values, so all fields are optional.
        // This isn't used by FFmpeg, so we likely won't find any use out of parsing it either.
        // See: https://www.webmproject.org/docs/container/#vp9-codec-feature-metadata-codecprivate
        _ => None,
    }
}

pub fn block_timestamp_to_duration(
    cluster_timestamp: Duration,
    segment_timestamp_scale: u64,
    context: &TrackBlockContext,
    timestamp_offset: i16,
) -> Duration {
    // https://www.matroska.org/technical/notes.html
    // Block Timestamps:
    //     The Block Element and SimpleBlock Element store their timestamps as signed integers,
    //     relative to the Cluster\Timestamp value of the Cluster they are stored in. To get the
    //     timestamp of a Block or SimpleBlock in nanoseconds you have to use the following formula:
    //         `( Cluster\Timestamp + ( block timestamp * TrackTimestampScale ) ) * TimestampScale`
    //
    //     When a CodecDelay Element is set, its value MUST be subtracted from each Block timestamp
    //     of that track. To get the timestamp in nanoseconds of the first frame in a Block or
    //     SimpleBlock, the formula becomes:
    //         `( ( Cluster\Timestamp + ( block timestamp * TrackTimestampScale ) ) * TimestampScale ) - CodecDelay`
    let mut timestamp_offset_in_cluster_offset =
        i64::from(timestamp_offset).saturating_mul(clamp_to::<i64, _>(segment_timestamp_scale));
    if context.timestamp_scale != 1.0 {
        timestamp_offset_in_cluster_offset =
            clamp_to::<i64, _>(timestamp_offset_in_cluster_offset as f64 * context.timestamp_scale);
    }
    timestamp_offset_in_cluster_offset =
        timestamp_offset_in_cluster_offset.saturating_sub(clamp_to::<i64, _>(context.codec_delay));
    // This is only mentioned in the elements specification under TrackOffset.
    // https://www.matroska.org/technical/elements.html
    timestamp_offset_in_cluster_offset = timestamp_offset_in_cluster_offset.saturating_add(context.timestamp_offset);
    cluster_timestamp + Duration::from_nanoseconds(timestamp_offset_in_cluster_offset)
}

// https://www.matroska.org/technical/codec_specs.html#block-addition-mappings
// An ITU-T T.35 message, which is how WebM carries HDR10+ for VP9.
const ITU_T_T35_BLOCK_ADD_ID: u64 = 4;
// https://www.matroska.org/technical/codec_specs.html#codec-blockadditions
// A BlockAddID of 1 means the data in the BlockAdditional element are tied to the codec.
const CODEC_DEFINED_BLOCK_ADD_ID: u64 = 1;

fn parse_block_additions(streamer: &mut Streamer<'_>, block: &mut Block) -> DecoderErrorOr<()> {
    Reader::parse_master_element(streamer, "BlockAdditions", &mut |streamer, element_id| {
        if element_id != u64::from(BLOCK_MORE_ID) {
            streamer.read_unknown_element()?;
            return Ok(ElementIterationDecision::Continue);
        }

        // https://www.matroska.org/technical/elements.html
        // BlockAddID: default 1
        let mut block_add_id: u64 = CODEC_DEFINED_BLOCK_ADD_ID;
        let mut block_additional: Option<Box<[u8]>> = None;
        let mut block_additional_extent: Option<DataExtent> = None;
        Reader::parse_master_element(streamer, "BlockMore", &mut |streamer, block_more_element_id| {
            match block_more_element_id as u32 {
                BLOCK_ADD_ID_ID => {
                    block_add_id = streamer.read_u64()?;
                }
                BLOCK_ADDITIONAL_ID => {
                    let size = streamer.read_variable_size_integer()?;
                    block_additional_extent = Some(DataExtent {
                        position: streamer.position(),
                        size: size as usize,
                    });
                    // An addition too large to be HDR10+ is skipped rather than read, whatever its BlockAddID.
                    if size > HDR10_PLUS_MAXIMUM_T35_MESSAGE_SIZE as u64 {
                        block_additional = None;
                        let Some(end) = streamer.position().checked_add(size as usize) else {
                            return Err(DecoderError::corrupted(
                                "BlockAdditional extends past the representable size",
                            ));
                        };
                        streamer.seek_to_position(end)?;
                        return Ok(ElementIterationDecision::Continue);
                    }
                    block_additional = Some(streamer.read_raw_octets(size as usize)?);
                }
                _ => {
                    streamer.read_unknown_element()?;
                }
            }
            Ok(ElementIterationDecision::Continue)
        })?;

        if block_add_id == CODEC_DEFINED_BLOCK_ADD_ID && block_additional_extent.is_some() {
            block.set_alpha_extent(block_additional_extent);
        }
        if block_add_id == ITU_T_T35_BLOCK_ADD_ID
            && let Some(block_additional) = &block_additional
            && let Some(luminance) = hdr10_plus_maximum_scene_luminance(block_additional)
        {
            block.set_maximum_scene_luminance(Some(luminance));
        }
        Ok(ElementIterationDecision::Continue)
    })?;
    Ok(())
}

fn parse_or_skip_block_additions(streamer: &mut Streamer<'_>, block: &mut Block) -> DecoderErrorOr<()> {
    let additions_position = streamer.position();
    let result = parse_block_additions(streamer, block);
    match &result {
        Ok(()) => return result,
        Err(error)
            if matches!(
                error.category(),
                DecoderErrorCategory::EndOfStream | DecoderErrorCategory::Aborted
            ) =>
        {
            return result;
        }
        Err(_) => {}
    }

    // Malformed additions are skipped as an unrecognized element would be, rather than failing the block they
    // accompany.
    block.set_maximum_scene_luminance(None);
    block.set_alpha_extent(None);
    streamer.seek_to_position(additions_position)?;
    streamer.read_unknown_element()
}

fn parse_cue_track_position(streamer: &mut Streamer<'_>) -> DecoderErrorOr<CueTrackPosition> {
    let mut track_position = CueTrackPosition::default();

    let mut had_cluster_position = false;

    Reader::parse_master_element(streamer, "CueTrackPositions", &mut |streamer, element_id| {
        match element_id as u32 {
            CUE_TRACK_ID => {
                track_position.set_track_number(streamer.read_u64()?);
                if MATROSKA_TRACE_DEBUG {
                    dbgln!("Read CueTrackPositions track number {}", track_position.track_number());
                }
            }
            CUE_CLUSTER_POSITION_ID => {
                track_position.set_cluster_position(streamer.read_u64()? as usize);
                if MATROSKA_TRACE_DEBUG {
                    dbgln!(
                        "Read CueTrackPositions cluster position {}",
                        track_position.cluster_position()
                    );
                }
                had_cluster_position = true;
            }
            CUE_RELATIVE_POSITION_ID => {
                track_position.set_block_offset(streamer.read_u64()? as usize);
                if MATROSKA_TRACE_DEBUG {
                    dbgln!(
                        "Read CueTrackPositions relative position {}",
                        track_position.block_offset()
                    );
                }
            }
            CUE_CODEC_STATE_ID => {
                // Mandatory in spec, but not present in files? 0 means use TrackEntry's codec state.
                // FIXME: Do something with this value.
                if MATROSKA_DEBUG {
                    dbgln!("Found CodecState, skipping");
                }
                streamer.read_unknown_element()?;
            }
            CUE_REFERENCE_ID => {
                return Err(DecoderError::not_implemented());
            }
            _ => {
                streamer.read_unknown_element()?;
            }
        }

        Ok(ElementIterationDecision::Continue)
    })?;

    if track_position.track_number() == 0 {
        return Err(DecoderError::corrupted("Track number was not present or 0"));
    }

    if !had_cluster_position {
        return Err(DecoderError::corrupted("Cluster was missing the cluster position"));
    }

    Ok(track_position)
}

fn parse_cue_point(
    streamer: &mut Streamer<'_>,
    timestamp_scale: u64,
    tracks: &InsertionOrderedMap<u64, Arc<TrackEntry>>,
) -> DecoderErrorOr<CuePoint> {
    let mut cue_point = CuePoint::default();
    let mut had_track_positions = false;

    Reader::parse_master_element(streamer, "CuePoint", &mut |streamer, element_id| {
        match element_id as u32 {
            CUE_TIME_ID => {
                // On https://www.matroska.org/technical/elements.html, spec says of the CueTime element:
                // > Absolute timestamp of the seek point, expressed in Matroska Ticks -- ie in nanoseconds; see
                // > timestamp-ticks.
                // Matroska Ticks are specified in https://www.matroska.org/technical/notes.html:
                // > For such elements, the timestamp value is stored directly in nanoseconds.
                // However, my test files appear to use Segment Ticks, which uses the segment's timestamp scale, and
                // Mozilla's nestegg parser agrees:
                // https://github.com/mozilla/nestegg/tree/ec6adfbbf979678e3058cc4695257366f39e290b/src/nestegg.c#L1941
                // https://github.com/mozilla/nestegg/tree/ec6adfbbf979678e3058cc4695257366f39e290b/src/nestegg.c#L2411-L2416
                // https://github.com/mozilla/nestegg/tree/ec6adfbbf979678e3058cc4695257366f39e290b/src/nestegg.c#L1383-L1392
                // Other fields that specify Matroska Ticks may also use Segment Ticks instead, who knows :^(
                let timestamp = Duration::from_nanoseconds(clamp_to::<i64, _>(
                    streamer.read_u64()?.saturating_mul(timestamp_scale),
                ));
                cue_point.set_timestamp(timestamp);
                if MATROSKA_DEBUG {
                    dbgln!("Read CuePoint timestamp {}ms", cue_point.timestamp().to_milliseconds());
                }
            }
            CUE_TRACK_POSITIONS_ID => {
                let track_position = parse_cue_track_position(streamer)?;
                had_track_positions = true;
                if tracks.get(track_position.track_number()).is_none() {
                    return Ok(ElementIterationDecision::Continue);
                }
                crate::decoder_try_alloc!(cue_point.track_positions_mut().try_reserve(1));
                cue_point
                    .track_positions_mut()
                    .set(track_position.track_number(), track_position);
            }
            _ => {
                streamer.read_unknown_element()?;
            }
        }

        Ok(ElementIterationDecision::Continue)
    })?;

    if cue_point.timestamp().is_negative() {
        return Err(DecoderError::corrupted("CuePoint was missing a timestamp"));
    }

    if !had_track_positions {
        return Err(DecoderError::corrupted("CuePoint was missing track positions"));
    }

    Ok(cue_point)
}

fn search_clusters_for_keyframe_before_timestamp(
    stream_cursor: &mut dyn MediaStreamCursor,
    mut iterator: SampleIterator,
    timestamp: Duration,
) -> DecoderErrorOr<Option<SampleIterator>> {
    let mut inter_frames_count: usize = 0;
    let mut last_keyframe: Option<SampleIterator> = None;

    loop {
        let rewind_iterator = iterator.clone();
        let block_result = iterator.next_block(stream_cursor);
        let block = match block_result {
            Ok(block) => block,
            Err(error) => {
                if error.category() == DecoderErrorCategory::EndOfStream {
                    break;
                }
                return Err(error);
            }
        };

        if block.timestamp().unwrap() > timestamp {
            break;
        }

        if block.only_keyframes() {
            last_keyframe = Some(rewind_iterator);
            inter_frames_count = 0;
        }

        inter_frames_count = inter_frames_count.wrapping_add(1);
    }

    if MATROSKA_DEBUG {
        dbgln!("Seeked to a keyframe with {} inter frames to skip", inter_frames_count);
    }
    Ok(last_keyframe)
}

#[cfg(test)]
mod tests;
