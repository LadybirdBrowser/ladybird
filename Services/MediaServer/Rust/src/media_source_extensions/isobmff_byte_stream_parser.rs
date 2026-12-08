/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::media_source_extensions::byte_stream_parser::{
    ByteStreamParser, DemuxedCodedFrame, ParseMediaSegmentResult, SegmentType,
};
use ak::time::Duration;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::container_id::ContainerID;
use libmedia_rust::containers::isobmff::box_types::*;
use libmedia_rust::containers::isobmff::boxes::{
    BoxHeader, HandlerType, Movie, TrackEntries, TrackEntry, TrackFragmentContext, TrackFragmentContexts,
    track_from_track_entry,
};
use libmedia_rust::containers::isobmff::fragment_sample_iterator::FragmentSampleIterator;
use libmedia_rust::containers::isobmff::reader::{IterationDecision, Reader};
use libmedia_rust::containers::isobmff::streamer::Streamer;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::decoder_try_alloc;
use libmedia_rust::frame_flags::FrameFlags;
use libmedia_rust::media_stream::MediaStreamCursor;
use libmedia_rust::track::Track;
use std::collections::HashMap;
use std::sync::Arc;

// https://w3c.github.io/mse-byte-stream-format-isobmff/#iso-media-segments
// Valid top-level boxes defined in [[ISOBMFF]] other than ftyp, moov, styp, moof, and mdat are allowed to
// appear between the end of an initialization segment or media segment and before the beginning of a new media
// segment.
fn box_begins_a_segment(r#type: FourCC) -> bool {
    matches!(
        r#type,
        FILE_TYPE_BOX | MOVIE_BOX | SEGMENT_TYPE_BOX | MOVIE_FRAGMENT_BOX | MEDIA_DATA_BOX
    )
}

fn is_ignorable_top_level_box(r#type: FourCC) -> bool {
    is_top_level_box(r#type) && !box_begins_a_segment(r#type)
}

fn read_top_level_box_header(streamer: &mut Streamer<'_>) -> DecoderErrorOr<BoxHeader> {
    let header = Reader::read_box_header(streamer)?;
    if header.content_size.is_none() {
        return Err(DecoderError::format(
            DecoderErrorCategory::Corrupted,
            format_args!("{} box may not extend to the end of the stream", header.r#type),
        ));
    }
    Ok(header)
}

// A movie fragment describes all of its samples before any of their data follows, so the fragment is
// parsed once and its samples are read across as many appends as it takes for their data to arrive.
struct MediaSegment {
    samples: FragmentSampleIterator,
    // Media Data boxes are discovered as the samples they hold are reached.
    next_media_data_header_position: usize,
    media_data_start: usize,
    media_data_end: usize,
    has_media_data_box: bool,
    // How far into the segment the cursor has reached. The input buffer is rebased as it is consumed,
    // so the segment is only ever moved through by relative distances.
    position: usize,
}

// Holds a strong reference to the track entry to ensure that addresses are not reused to break comparison.
#[derive(Clone, Default)]
struct ActiveSampleDescription {
    track_entry: Option<Arc<TrackEntry>>,
    index: u32,
}

impl PartialEq for ActiveSampleDescription {
    fn eq(&self, other: &Self) -> bool {
        let track_entries_are_equal = match (&self.track_entry, &other.track_entry) {
            (Some(track_entry), Some(other_track_entry)) => Arc::ptr_eq(track_entry, other_track_entry),
            (None, None) => true,
            _ => false,
        };
        track_entries_are_equal && self.index == other.index
    }
}

// AD-HOC: Moving through the segment by relative distances keeps its positions from ever having to be mapped onto
//         the input buffer's, which is rebased every time the bytes behind the cursor are released.
fn skip_to(streamer: &mut Streamer<'_>, segment: &mut MediaSegment, position: usize) -> DecoderErrorOr<()> {
    if position < segment.position {
        return Err(DecoderError::corrupted("Sample data positions are not ordered"));
    }
    streamer.skip(position.wrapping_sub(segment.position))?;
    segment.position = position;
    Ok(())
}

fn rewind_to(
    streamer: &mut Streamer<'_>,
    segment: &mut MediaSegment,
    cursor_position: usize,
    segment_position: usize,
) -> DecoderErrorOr<()> {
    streamer.seek_to_position(cursor_position)?;
    segment.position = segment_position;
    Ok(())
}

fn read_sample(
    streamer: &mut Streamer<'_>,
    segment: &mut MediaSegment,
    track_entries: &TrackEntries,
    active_sample_descriptions: &mut HashMap<u32, ActiveSampleDescription>,
    result: &mut ParseMediaSegmentResult,
) -> DecoderErrorOr<()> {
    let sample = segment.samples.peek();

    while !segment.has_media_data_box || sample.data_position.wrapping_add(sample.data_size) > segment.media_data_end {
        skip_to(streamer, segment, segment.next_media_data_header_position)?;
        let position_before_header = streamer.position();
        let media_data_header = read_top_level_box_header(streamer)?;
        segment.position = segment
            .position
            .wrapping_add(streamer.position().wrapping_sub(position_before_header));

        if media_data_header.r#type != MEDIA_DATA_BOX {
            return Err(DecoderError::format(
                DecoderErrorCategory::Corrupted,
                format_args!(
                    "Found a {} box where a Media Data box was expected",
                    media_data_header.r#type
                ),
            ));
        }
        segment.media_data_start = segment.position;
        let media_data_size = media_data_header.content_size.unwrap();
        let Some(media_data_end) = segment.media_data_start.checked_add(media_data_size) else {
            return Err(DecoderError::corrupted("Media Data box size is too large"));
        };
        segment.media_data_end = media_data_end;
        segment.next_media_data_header_position = segment.media_data_end;
        segment.has_media_data_box = true;
    }

    //   - The Media Data Boxes do not contain all the samples referenced by the Track Fragment
    //     Run Boxes (trun) of the Movie Fragment Box.
    if sample.data_position < segment.media_data_start {
        return Err(DecoderError::corrupted(
            "A sample is not contained by any Media Data box",
        ));
    }

    skip_to(streamer, segment, sample.data_position)?;
    // AD-HOC: Skip samples that contain no data, as they are invalid for any codec we support.
    if sample.data_size == 0 {
        return Ok(());
    }
    let data = streamer.read_bytes(sample.data_size)?;
    segment.position = segment.position.wrapping_add(sample.data_size);

    let track_entry = track_entries.get(sample.track_id).unwrap();
    let sample_entry = track_entry
        .sample_entry_for_description_index(sample.sample_description_index)
        .unwrap();

    let mut new_codec_configuration: Option<Box<[u8]>> = None;
    let active_description = active_sample_descriptions.entry(sample.track_id).or_default();
    let current_sample_description = ActiveSampleDescription {
        track_entry: Some(track_entry.clone()),
        index: sample.sample_description_index,
    };
    if *active_description != current_sample_description {
        let mut copy = Vec::new();
        decoder_try_alloc!(copy.try_reserve_exact(sample_entry.codec_initialization_data.len()));
        copy.extend_from_slice(&sample_entry.codec_initialization_data);
        new_codec_configuration = Some(copy.into_boxed_slice());
    }
    *active_description = current_sample_description;

    result.coded_frames.push(DemuxedCodedFrame {
        track_number: u64::from(sample.track_id),
        coded_frame: CodedFrame::new(
            sample_entry.codec_id,
            sample.presentation_timestamp,
            sample.decode_timestamp,
            sample.duration,
            if sample.is_sync_sample {
                FrameFlags::Keyframe
            } else {
                FrameFlags::None
            },
            data,
            new_codec_configuration,
        ),
    });
    Ok(())
}

// https://w3c.github.io/mse-byte-stream-format-isobmff/
#[derive(Default)]
pub struct ISOBMFFByteStreamParser {
    current_media_segment: Option<MediaSegment>,

    duration: Option<Duration>,
    track_entries: TrackEntries,
    track_fragment_contexts: TrackFragmentContexts,
    active_sample_descriptions: HashMap<u32, ActiveSampleDescription>,

    video_tracks: Vec<Track>,
    audio_tracks: Vec<Track>,
    text_tracks: Vec<Track>,
}

impl ISOBMFFByteStreamParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn supports_codec(codec_string: &str, codec_id: CodecID) -> bool {
        if !Reader::supports_codec(codec_id) {
            return false;
        }
        if codec_id == CodecID::VP8 {
            return false;
        }
        if codec_id == CodecID::VP9 {
            return codec_string.starts_with("vp09");
        }
        if codec_id == CodecID::MP3 {
            return codec_string.starts_with("mp4a.");
        }
        true
    }

    // https://w3c.github.io/mse-byte-stream-format-isobmff/#iso-media-segments
    fn parse_movie_fragment(&self, streamer: &mut Streamer<'_>) -> DecoderErrorOr<MediaSegment> {
        let mut header = read_top_level_box_header(streamer)?;

        // An ISO BMFF media segment is defined in this specification as one optional Segment Type Box (styp)...
        if header.r#type == SEGMENT_TYPE_BOX {
            // FIXME: Run the append error algorithm if this Segment Type Box is not compatible with the
            //        initialization segment's File Type Box. Note that segments of a DASH presentation carry
            //        brands such as 'msdh' that never appear in the initialization segment's brands, so this
            //        cannot be a comparison of the two boxes' brand lists.
            Reader::parse_file_type_box(streamer, &header)?;

            streamer.seek_to_position(header.end_position().unwrap())?;
            header = read_top_level_box_header(streamer)?;
        }

        // AD-HOC: Mirror the top-level box skip allowed before the Movie Box (moov) in an initialization segment here.
        //         Media in the wild does not follow spec by immediately following styp with moof.
        while header.r#type != MOVIE_FRAGMENT_BOX {
            if !is_ignorable_top_level_box(header.r#type) {
                return Err(DecoderError::format(
                    DecoderErrorCategory::Corrupted,
                    format_args!(
                        "Found a {} box where the Movie Fragment box was expected",
                        header.r#type
                    ),
                ));
            }
            streamer.seek_to_position(header.end_position().unwrap())?;
            header = read_top_level_box_header(streamer)?;
        }

        // ...followed by a single Movie Fragment Box (moof)...

        let mut movie_fragment = Reader::parse_movie_fragment_box(streamer, &header, &self.track_fragment_contexts)?;
        let movie_fragment_end = header.end_position().unwrap();

        //   - The Movie Fragment Box does not contain at least one Track Fragment Box (traf).
        if movie_fragment.track_fragment_count == 0 {
            return Err(DecoderError::corrupted(
                "Movie Fragment box contains no Track Fragment boxes",
            ));
        }

        //   - The Movie Fragment Box does not use movie-fragment relative addressing.
        if !movie_fragment.uses_movie_fragment_relative_addressing {
            return Err(DecoderError::corrupted(
                "Movie Fragment box does not use movie-fragment relative addressing",
            ));
        }

        //   - At least one Track Fragment Box does not contain a Track Fragment Decode Time Box (tfdt)
        if !movie_fragment.all_track_fragments_have_decode_times {
            return Err(DecoderError::corrupted(
                "A Track Fragment box contains no Track Fragment Decode Time box",
            ));
        }

        // ...followed by one or more Media Data Boxes (mdat).
        for run in &movie_fragment.track_runs {
            if run.sample_count == 0 {
                continue;
            }
            if run.data_position < movie_fragment_end {
                return Err(DecoderError::corrupted(
                    "A sample is stored before the end of the Movie Fragment box",
                ));
            }
            // AD-HOC: A media segment's Media Data boxes must contain all of its samples, so a run whose samples
            //         occupy no bytes could declare any number of them without the appended data growing to match.
            if run.total_data_size == 0 {
                return Err(DecoderError::corrupted(
                    "A Track Run box declares samples that contain no data",
                ));
            }
        }

        // AD-HOC: Coded frame processing is allowed to run as complete coded frames arrive rather than once per media
        //         segment, so the runs are ordered by position to turn the separate indices of the Track Fragment Run
        //         boxes into the single forward sequence that their data arrives in. A run's samples are contiguous, so
        //         ordering the runs orders their samples too.
        movie_fragment
            .track_runs
            .sort_by_key(|run| (run.data_position, run.total_data_size));

        let mut previous_run_end: Option<usize> = None;
        for run in &movie_fragment.track_runs {
            if run.sample_count == 0 {
                continue;
            }
            if let Some(previous_run_end) = previous_run_end
                && run.data_position < previous_run_end
            {
                return Err(DecoderError::corrupted("Sample data ranges overlap"));
            }
            previous_run_end = Some(run.data_end());
        }

        Ok(MediaSegment {
            samples: FragmentSampleIterator::new(movie_fragment),
            next_media_data_header_position: movie_fragment_end,
            media_data_start: movie_fragment_end,
            media_data_end: movie_fragment_end,
            has_media_data_box: false,
            position: movie_fragment_end,
        })
    }
}

impl ByteStreamParser for ISOBMFFByteStreamParser {
    fn skip_ignored_bytes(&mut self, cursor: &mut dyn MediaStreamCursor) -> DecoderErrorOr<()> {
        // NB: The cursor sits within the Media Data boxes of a partly read media segment, not at a box that could be
        //     skipped.
        if self.current_media_segment.is_some() {
            return Ok(());
        }

        let skip_box = |streamer: &mut Streamer<'_>| -> DecoderErrorOr<IterationDecision> {
            let header = read_top_level_box_header(streamer)?;
            if box_begins_a_segment(header.r#type) {
                return Ok(IterationDecision::Break);
            }
            if !is_top_level_box(header.r#type) {
                return Err(DecoderError::format(
                    DecoderErrorCategory::Corrupted,
                    format_args!("Found a {} box that is not valid at the top level", header.r#type),
                ));
            }

            // These boxes MUST be accepted and ignored by the user agent and are not considered part of the
            // media segment in this specification.
            streamer.seek_to_position(header.end_position().unwrap())?;
            Ok(IterationDecision::Continue)
        };

        loop {
            let position_before = cursor.position();

            let skip_result = skip_box(&mut Streamer::new(&mut *cursor));
            // NB: Restore the cursor to the start of the box so that an incomplete box is not dropped from the
            //     input buffer before it can be skipped.
            if skip_result.is_err() || skip_result == Ok(IterationDecision::Break) {
                cursor.seek_to_position(position_before)?;
                skip_result?;
                return Ok(());
            }
        }
    }

    fn sniff_segment_type(&mut self, cursor: &mut dyn MediaStreamCursor) -> DecoderErrorOr<SegmentType> {
        // NB: The samples of a partly read media segment remain to be read before any other segment can begin.
        if self.current_media_segment.is_some() {
            return Ok(SegmentType::MediaSegment);
        }

        let position_before = cursor.position();

        let header_or_error = read_top_level_box_header(&mut Streamer::new(&mut *cursor));
        // NB: Sniffing must not consume bytes, so the cursor is always restored.
        cursor.seek_to_position(position_before)?;

        let header = match header_or_error {
            Ok(header) => header,
            Err(error) => {
                if error.category() == DecoderErrorCategory::EndOfStream {
                    return Ok(SegmentType::Incomplete);
                }
                return Err(error);
            }
        };

        // https://w3c.github.io/mse-byte-stream-format-isobmff/#iso-init-segments
        // An ISO BMFF initialization segment is defined in this specification as a single File Type Box (ftyp)
        // followed by a single Movie Box (moov).
        if header.r#type == FILE_TYPE_BOX {
            return Ok(SegmentType::InitializationSegment);
        }

        // https://w3c.github.io/mse-byte-stream-format-isobmff/#iso-media-segments
        // An ISO BMFF media segment is defined in this specification as one optional Segment Type Box (styp)
        // followed by a single Movie Fragment Box (moof) followed by one or more Media Data Boxes (mdat).
        if matches!(header.r#type, SEGMENT_TYPE_BOX | MOVIE_FRAGMENT_BOX) {
            return Ok(SegmentType::MediaSegment);
        }

        Ok(SegmentType::Unknown)
    }

    // https://w3c.github.io/mse-byte-stream-format-isobmff/#iso-init-segments
    fn parse_initialization_segment(&mut self, cursor: &mut dyn MediaStreamCursor) -> DecoderErrorOr<()> {
        let prior_position = cursor.position();
        let movie_or_error = (|| -> DecoderErrorOr<Movie> {
            let mut streamer = Streamer::new(&mut *cursor);

            // An ISO BMFF initialization segment is defined in this specification as a single File Type Box (ftyp)...
            let file_type_header = read_top_level_box_header(&mut streamer)?;
            if file_type_header.r#type != FILE_TYPE_BOX {
                return Err(DecoderError::corrupted(
                    "ISO BMFF initialization segments must start with a File Type box",
                ));
            }
            // FIXME: Run the append error algorithm if the File Type Box contains a major_brand or compatible_brand
            //        that we do not support.
            Reader::parse_file_type_box(&mut streamer, &file_type_header)?;
            streamer.seek_to_position(file_type_header.end_position().unwrap())?;

            // Valid top-level boxes such as pdin, free, and sidx are allowed to appear before the moov box. These boxes
            // MUST be accepted and ignored by the user agent and are not considered part of the initialization segment
            // in this specification.
            let mut next_header = read_top_level_box_header(&mut streamer)?;
            while next_header.r#type != MOVIE_BOX {
                if !is_ignorable_top_level_box(next_header.r#type) {
                    return Err(DecoderError::format(
                        DecoderErrorCategory::Corrupted,
                        format_args!("Found a {} box where the Movie box was expected", next_header.r#type),
                    ));
                }
                streamer.seek_to_position(next_header.end_position().unwrap())?;
                next_header = read_top_level_box_header(&mut streamer)?;
            }

            // ...followed by a single Movie Box (moov).

            let movie = Reader::parse_movie_box(&mut streamer, &next_header)?;
            streamer.seek_to_position(next_header.end_position().unwrap())?;

            // The user agent MUST run the append error algorithm if any of the following conditions are met:

            //   - A Movie Extends (mvex) box is not contained in the Movie (moov) box to indicate that Movie Fragments
            //     are to be expected.
            if !movie.has_movie_extends_box {
                return Err(DecoderError::corrupted("Movie box contains no Movie Extends box"));
            }

            for (track_id, track_entry) in movie.tracks.iter() {
                //   - The tracks in the Movie Box contain samples (i.e., the entry_count in the stts, stsc or stco
                //     boxes are not set to zero).
                if track_entry.sample_table_entry_count != 0 {
                    return Err(DecoderError::format(
                        DecoderErrorCategory::Corrupted,
                        format_args!("Track {track_id} in the Movie box contains samples"),
                    ));
                }
            }

            Ok(movie)
        })();
        let movie = match movie_or_error {
            Ok(movie) => movie,
            Err(error) => {
                cursor.seek_to_position(prior_position).unwrap();
                return Err(error);
            }
        };

        self.duration = movie.duration_as_time();
        self.track_entries = movie.tracks;

        self.video_tracks.clear();
        self.audio_tracks.clear();
        self.text_tracks.clear();
        self.track_fragment_contexts.clear();
        self.current_media_segment = None;

        for (track_id, track_entry) in self.track_entries.iter() {
            let maybe_tracks_for_type = match track_entry.handler_type {
                HandlerType::Video => Some(&mut self.video_tracks),
                HandlerType::Audio => Some(&mut self.audio_tracks),
                HandlerType::Text => Some(&mut self.text_tracks),
                HandlerType::Unknown => None,
            };

            self.track_fragment_contexts.insert(
                track_id,
                TrackFragmentContext {
                    timescale: track_entry.timescale,
                    composition_to_presentation_offset: track_entry.composition_to_presentation_offset,
                    sample_description_count: track_entry.sample_entries.len(),
                    sample_defaults: track_entry.fragment_defaults,
                    ..TrackFragmentContext::default()
                },
            );

            let Some(tracks_for_type) = maybe_tracks_for_type else {
                continue;
            };
            let is_first_of_type = tracks_for_type.is_empty();
            tracks_for_type.push(track_from_track_entry(track_entry, is_first_of_type));
        }

        Ok(())
    }

    // https://w3c.github.io/mse-byte-stream-format-isobmff/#iso-media-segments
    fn parse_media_segment(&mut self, cursor: &mut dyn MediaStreamCursor) -> DecoderErrorOr<ParseMediaSegmentResult> {
        let mut streamer = Streamer::new(cursor);

        if self.current_media_segment.is_none() {
            let segment_position = streamer.position();
            let segment_or_error = self.parse_movie_fragment(&mut streamer);
            match segment_or_error {
                Ok(segment) => self.current_media_segment = Some(segment),
                Err(error) => {
                    if error.category() != DecoderErrorCategory::EndOfStream {
                        return Err(error);
                    }

                    // NB: The Movie Fragment box is incomplete, so leave it in the input buffer to be parsed again
                    //     once the rest of it has been appended.
                    streamer.cursor().seek_to_position(segment_position)?;
                    return Ok(ParseMediaSegmentResult::default());
                }
            }
        }

        let segment = self.current_media_segment.as_mut().unwrap();
        let mut result = ParseMediaSegmentResult::default();

        let mut read_buffered_samples = |streamer: &mut Streamer<'_>, result: &mut ParseMediaSegmentResult| {
            while segment.samples.has_next() {
                let cursor_position = streamer.position();
                let segment_position = segment.position;

                let read_result = read_sample(
                    streamer,
                    segment,
                    &self.track_entries,
                    &mut self.active_sample_descriptions,
                    result,
                );
                if let Err(error) = read_result {
                    if error.category() != DecoderErrorCategory::EndOfStream {
                        return Err(error);
                    }
                    return rewind_to(streamer, segment, cursor_position, segment_position);
                }
                segment.samples.advance();
            }
            Ok(())
        };

        read_buffered_samples(&mut streamer, &mut result)?;

        let segment = self.current_media_segment.as_mut().unwrap();
        if segment.samples.has_next() {
            return Ok(result);
        }

        if !segment.has_media_data_box {
            let cursor_position = streamer.position();
            let segment_position = segment.position;
            let read_media_data_header =
                |streamer: &mut Streamer<'_>, segment: &mut MediaSegment| -> DecoderErrorOr<()> {
                    let position_before_header = streamer.position();
                    let media_data_header = read_top_level_box_header(streamer)?;
                    segment.position = segment
                        .position
                        .wrapping_add(streamer.position().wrapping_sub(position_before_header));
                    if media_data_header.r#type != MEDIA_DATA_BOX {
                        return Err(DecoderError::format(
                            DecoderErrorCategory::Corrupted,
                            format_args!(
                                "Found a {} box where a Media Data box was expected",
                                media_data_header.r#type
                            ),
                        ));
                    }
                    segment.media_data_start = segment.position;
                    let media_data_size = media_data_header.content_size.unwrap();
                    let Some(media_data_end) = segment.media_data_start.checked_add(media_data_size) else {
                        return Err(DecoderError::corrupted("Media Data box size is too large"));
                    };
                    segment.media_data_end = media_data_end;
                    segment.next_media_data_header_position = segment.media_data_end;
                    segment.has_media_data_box = true;
                    Ok(())
                };
            let read_result = read_media_data_header(&mut streamer, segment);
            if let Err(error) = read_result {
                if error.category() != DecoderErrorCategory::EndOfStream {
                    return Err(error);
                }
                rewind_to(&mut streamer, segment, cursor_position, segment_position)?;
                return Ok(result);
            }
        }

        // NB: Whatever follows the samples in the last Media Data box is skipped, so the segment is only finished once
        //     that has been appended too.
        let cursor_position = streamer.position();
        let segment_position = segment.position;
        let media_data_end = segment.media_data_end;
        let skip_result = skip_to(&mut streamer, segment, media_data_end);
        if let Err(error) = skip_result {
            if error.category() != DecoderErrorCategory::EndOfStream {
                return Err(error);
            }
            rewind_to(&mut streamer, segment, cursor_position, segment_position)?;
            return Ok(result);
        }

        self.current_media_segment = None;
        result.completed_segment = true;
        Ok(result)
    }

    fn reset_parser_state(&mut self) {
        self.current_media_segment = None;
    }

    fn container_id(&self) -> ContainerID {
        ContainerID::ISOBMFF
    }

    fn duration(&self) -> Option<Duration> {
        self.duration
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
