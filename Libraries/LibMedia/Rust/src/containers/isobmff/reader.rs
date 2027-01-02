/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::codec_parameters::ParsedCodec;
use crate::codecs::{aac, av1, h264, h265, mpeg4_audio, vp9};
use crate::codecs::{flac, opus};
use crate::color::coding_independent_code_points::{
    CodingIndependentCodePoints, VideoFullRangeFlag, color_primaries_from_code_point,
    matrix_coefficients_from_code_point, transfer_characteristics_from_code_point,
};
use crate::color::color_metadata::{Chromaticity, ContentLightLevelInformation, MasteringDisplayColorVolume};
use crate::containers::isobmff::box_types::*;
use crate::containers::isobmff::boxes::*;
use crate::containers::isobmff::streamer::Streamer;
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::decoder_try_alloc;
use crate::limits::MAX_CODEC_CONFIGURATION_SIZE;
use ak::dbgln;
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::Arc;

const ISOBMFF_DEBUG: bool = false;
const ISOBMFF_TRACE_DEBUG: bool = false;

const TRACK_FRAGMENT_BASE_DATA_OFFSET_PRESENT: u32 = 0x000001;
const TRACK_FRAGMENT_SAMPLE_DESCRIPTION_INDEX_PRESENT: u32 = 0x000002;
const TRACK_FRAGMENT_DEFAULT_SAMPLE_DURATION_PRESENT: u32 = 0x000008;
const TRACK_FRAGMENT_DEFAULT_SAMPLE_SIZE_PRESENT: u32 = 0x000010;
const TRACK_FRAGMENT_DEFAULT_SAMPLE_FLAGS_PRESENT: u32 = 0x000020;
const TRACK_FRAGMENT_DEFAULT_BASE_IS_MOVIE_FRAGMENT: u32 = 0x020000;

const TRACK_RUN_DATA_OFFSET_PRESENT: u32 = 0x000001;
const TRACK_RUN_FIRST_SAMPLE_FLAGS_PRESENT: u32 = 0x000004;
const TRACK_RUN_SAMPLE_DURATION_PRESENT: u32 = 0x000100;
const TRACK_RUN_SAMPLE_SIZE_PRESENT: u32 = 0x000200;
const TRACK_RUN_SAMPLE_FLAGS_PRESENT: u32 = 0x000400;
const TRACK_RUN_SAMPLE_COMPOSITION_TIME_OFFSETS_PRESENT: u32 = 0x000800;

const ELEMENTARY_STREAM_DESCRIPTOR_TAG: u8 = 0x03;
const DECODER_CONFIGURATION_DESCRIPTOR_TAG: u8 = 0x04;
const DECODER_SPECIFIC_INFO_TAG: u8 = 0x05;

const DATA_REFERENCE_IS_SELF_CONTAINED: u32 = 0x1;

const COMPOSITION_OFFSET_BOX: FourCC = FourCC::from_characters(b"ctts");
const COMPACT_SAMPLE_SIZE_BOX: FourCC = FourCC::from_characters(b"stz2");
const SAMPLE_GROUP_DESCRIPTION_BOX: FourCC = FourCC::from_characters(b"sgpd");
const SAMPLE_TO_GROUP_BOX: FourCC = FourCC::from_characters(b"sbgp");
const SYNC_SAMPLE_BOX: FourCC = FourCC::from_characters(b"stss");

// A box may only extend to the end of the file if it is in a top-level container (ISO/IEC 14496-12 § 4.2), which
// only the caller that read its header knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IsTopLevel {
    Yes,
    No,
}

fn codec_id_from_sample_entry_format(format: FourCC) -> CodecID {
    if format == AV1_SAMPLE_ENTRY {
        return CodecID::AV1;
    }
    if matches!(format, AVC_SAMPLE_ENTRY | AVC_INBAND_PARAMETERS_SAMPLE_ENTRY) {
        return CodecID::H264;
    }
    if matches!(format, HEVC_SAMPLE_ENTRY | HEVC_INBAND_PARAMETERS_SAMPLE_ENTRY) {
        return CodecID::H265;
    }
    if format == VP8_SAMPLE_ENTRY {
        return CodecID::VP8;
    }
    if format == VP9_SAMPLE_ENTRY {
        return CodecID::VP9;
    }
    if format == MP3_SAMPLE_ENTRY {
        return CodecID::MP3;
    }
    if format == OPUS_SAMPLE_ENTRY {
        return CodecID::Opus;
    }
    if format == FLAC_SAMPLE_ENTRY {
        return CodecID::FLAC;
    }
    CodecID::Unknown
}

fn codec_id_from_object_type_indication(object_type_indication: u8) -> CodecID {
    match object_type_indication {
        h264::OBJECT_TYPE_INDICATION => CodecID::H264,
        h265::OBJECT_TYPE_INDICATION => CodecID::H265,
        aac::MPEG4_AUDIO_OBJECT_TYPE_INDICATION
        | aac::MPEG2_MAIN_OBJECT_TYPE_INDICATION
        | aac::MPEG2_LOW_COMPLEXITY_OBJECT_TYPE_INDICATION
        | aac::MPEG2_SCALEABLE_SAMPLING_RATE_OBJECT_TYPE_INDICATION => CodecID::AAC,
        mpeg4_audio::MPEG2_BACKWARDS_COMPATIBLE_AUDIO_OBJECT_TYPE_INDICATION
        | mpeg4_audio::MPEG1_AUDIO_OBJECT_TYPE_INDICATION => CodecID::MP3,
        _ => CodecID::Unknown,
    }
}

fn handler_type_from_four_cc(handler: FourCC) -> HandlerType {
    if handler == VIDEO_HANDLER {
        return HandlerType::Video;
    }
    if handler == AUDIO_HANDLER {
        return HandlerType::Audio;
    }
    if matches!(handler, TEXT_HANDLER | SUBTITLE_HANDLER | METADATA_HANDLER) {
        return HandlerType::Text;
    }
    HandlerType::Unknown
}

fn synthesize_missing_aac_configurations(track: &mut TrackEntry) {
    let timescale = track.timescale;
    let track_id = track.track_id;
    for entry in &mut track.sample_entries {
        if entry.format != MPEG4_AUDIO_SAMPLE_ENTRY || !entry.codec_initialization_data.is_empty() {
            continue;
        }
        // mp4a also carries MPEG-1/2 audio, which has no DecoderSpecificInfo. Preserve the codec identified by esds.
        if !matches!(entry.codec_id, CodecID::Unknown | CodecID::AAC) {
            continue;
        }
        let Some(audio) = entry.audio.filter(|audio| audio.sample_rate != 0) else {
            continue;
        };
        let channel_count = audio.channel_count;
        if channel_count == 0 || channel_count > u16::from(u8::MAX) {
            continue;
        }

        // Each frame encodes 1024 frames at the core sample rate, but AAC-HE can double that before output. Check the
        // time base to see whether it appears to match that core sample rate, and set the SBR rate to the doubled
        // rate.
        let mut core_sample_rate = audio.sample_rate;
        let mut spectral_band_replication_sample_rate: Option<u32> = None;
        if u64::from(timescale).wrapping_mul(2) == u64::from(audio.sample_rate) {
            core_sample_rate = timescale;
            spectral_band_replication_sample_rate = Some(audio.sample_rate);
        }

        let record = aac::create_configuration_record(
            aac::LOW_COMPLEXITY_AUDIO_OBJECT_TYPE,
            core_sample_rate,
            channel_count as u8,
            spectral_band_replication_sample_rate,
            &aac::GeneralAudioSpecificConfig::default(),
        );
        let record = match record {
            Ok(record) => record,
            Err(error) => {
                if ISOBMFF_DEBUG {
                    dbgln!(
                        "Could not describe track {}'s AAC stream: {}",
                        track_id,
                        error.description()
                    );
                }
                continue;
            }
        };

        entry.codec_initialization_data = record;
        entry.codec_id = CodecID::AAC;
        if let Some(parameters) = aac::parse_configuration_record(
            &entry.codec_initialization_data,
            aac::MPEG4_AUDIO_OBJECT_TYPE_INDICATION,
        ) {
            entry.parsed_codec = Some(ParsedCodec::from_aac(parameters));
        }
    }
}

fn read_descriptor_size(streamer: &mut Streamer<'_>) -> DecoderErrorOr<u32> {
    let mut size: u32 = 0;
    for _ in 0..4 {
        let byte = streamer.read_u8()?;
        size = (size << 7) | u32::from(byte & 0x7F);
        if (byte & 0x80) == 0 {
            break;
        }
    }
    Ok(size)
}

fn validate_sample_table_entries(
    streamer: &Streamer<'_>,
    header: &BoxHeader,
    count: u32,
    bits_per_entry: u8,
) -> DecoderErrorOr<()> {
    let required_bytes = u64::from(count).wrapping_mul(u64::from(bits_per_entry)).wrapping_add(7) / 8;
    if required_bytes > header.end_position().unwrap().saturating_sub(streamer.position()) as u64 {
        return Err(DecoderError::corrupted(
            "Sample table is smaller than the entries it declares",
        ));
    }
    Ok(())
}

fn read_sample_table_entries<T>(
    streamer: &mut Streamer<'_>,
    header: &BoxHeader,
    table: &mut Option<Vec<T>>,
    count: u32,
    bits_per_entry: u8,
    mut read_entry: impl FnMut(&mut Streamer<'_>) -> DecoderErrorOr<T>,
) -> DecoderErrorOr<()> {
    if table.is_some() {
        return Err(DecoderError::corrupted("Duplicate sample table"));
    }
    validate_sample_table_entries(streamer, header, count, bits_per_entry)?;
    let table = table.insert(Vec::new());
    decoder_try_alloc!(table.try_reserve_exact(count as usize));
    for _ in 0..count {
        table.push(read_entry(streamer)?);
    }
    Ok(())
}

pub struct Reader;

impl Reader {
    pub fn supports_codec(codec_id: CodecID) -> bool {
        matches!(
            codec_id,
            CodecID::AV1
                | CodecID::H264
                | CodecID::H265
                | CodecID::VP8
                | CodecID::VP9
                | CodecID::MP3
                | CodecID::AAC
                | CodecID::Opus
                | CodecID::FLAC
        )
    }

    pub fn read_box_header(streamer: &mut Streamer<'_>) -> DecoderErrorOr<BoxHeader> {
        let mut header = BoxHeader {
            position: streamer.position(),
            ..BoxHeader::default()
        };

        let size = streamer.read_u32()?;
        header.r#type = streamer.read_four_cc()?;

        let mut total_size: Option<usize> = None;
        if size == 1 {
            total_size = Some(streamer.read_u64()? as usize);
        } else if size != 0 {
            total_size = Some(size as usize);
        }

        if header.r#type == EXTENDED_TYPE_BOX {
            streamer.skip(16)?;
        }

        header.content_position = streamer.position();
        if let Some(total_size) = total_size {
            let header_size = header.content_position.wrapping_sub(header.position);
            if total_size < header_size {
                return Err(DecoderError::format(
                    DecoderErrorCategory::Corrupted,
                    format_args!("{} box is smaller than its own header", header.r#type),
                ));
            }
            if header.position.checked_add(total_size).is_none() {
                return Err(DecoderError::format(
                    DecoderErrorCategory::Corrupted,
                    format_args!("{} box size overflows its end position", header.r#type),
                ));
            }
            header.content_size = Some(total_size.wrapping_sub(header_size));
        }

        if ISOBMFF_TRACE_DEBUG {
            dbgln!(
                "Read {} box at {} with {:?} content bytes",
                header.r#type,
                header.position,
                header.content_size
            );
        }
        Ok(header)
    }

    pub fn read_full_box_header(streamer: &mut Streamer<'_>) -> DecoderErrorOr<FullBoxHeader> {
        let version_and_flags = streamer.read_u32()?;
        Ok(FullBoxHeader {
            version: (version_and_flags >> 24) as u8,
            flags: version_and_flags & 0xFFFFFF,
        })
    }

    // Invokes the consumer for each child box, seeking past the child afterwards so that consumers only need to
    // read the fields they care about.
    pub fn parse_child_boxes(
        streamer: &mut Streamer<'_>,
        parent: &BoxHeader,
        is_top_level: IsTopLevel,
        mut child_consumer: impl FnMut(&mut Streamer<'_>, &BoxHeader) -> DecoderErrorOr<ControlFlow<()>>,
    ) -> DecoderErrorOr<()> {
        let parent_end = parent.end_position();
        if parent_end.is_none() && is_top_level == IsTopLevel::No {
            return Err(DecoderError::corrupted(
                "Boxes may only extend to the end of the file at the top level",
            ));
        }
        if let Some(parent_end) = parent_end
            && streamer.position() > parent_end
        {
            return Err(DecoderError::format(
                DecoderErrorCategory::Corrupted,
                format_args!("Read past the end of the {} box", parent.r#type),
            ));
        }

        while parent_end.is_none_or(|parent_end| streamer.position() < parent_end) {
            // A box header takes at least a 32-bit size and a four-character type, so fewer bytes than that at the end
            // of the parent can't start another box. Skip them, leaving the streamer at the parent's end: QuickTime
            // files may end a sample entry's child boxes with a 32-bit zero as a terminator.
            const MINIMUM_BOX_HEADER_SIZE: usize = size_of::<u32>() + size_of::<FourCC>();
            if let Some(parent_end) = parent_end
                && parent_end.wrapping_sub(streamer.position()) < MINIMUM_BOX_HEADER_SIZE
            {
                streamer.seek_to_position(parent_end)?;
                break;
            }

            let child = match Self::read_box_header(streamer) {
                Ok(child) => child,
                Err(error) => {
                    if parent_end.is_none() && error.category() == DecoderErrorCategory::EndOfStream {
                        break;
                    }
                    return Err(error);
                }
            };

            let Some(child_end) = child.end_position() else {
                return Err(DecoderError::format(
                    DecoderErrorCategory::Corrupted,
                    format_args!(
                        "{} box may only extend to the end of the file at the top level, not within a {} box",
                        child.r#type, parent.r#type
                    ),
                ));
            };
            if let Some(parent_end) = parent_end
                && child_end > parent_end
            {
                return Err(DecoderError::format(
                    DecoderErrorCategory::Corrupted,
                    format_args!(
                        "{} box extends past the end of its parent {} box",
                        child.r#type, parent.r#type
                    ),
                ));
            }

            let decision = child_consumer(streamer, &child)?;
            if streamer.position() > child_end {
                return Err(DecoderError::format(
                    DecoderErrorCategory::Corrupted,
                    format_args!("Read past the end of the {} box", child.r#type),
                ));
            }
            streamer.seek_to_position(child_end)?;
            if decision == ControlFlow::Break(()) {
                break;
            }
        }

        Ok(())
    }

    pub fn parse_file_type_box(streamer: &mut Streamer<'_>, header: &BoxHeader) -> DecoderErrorOr<FileType> {
        let Some(end) = header.end_position() else {
            return Err(DecoderError::corrupted("File Type box must declare a size"));
        };
        const FIXED_FIELDS_SIZE: usize = 2 * size_of::<u32>();
        let content_size = header.content_size.unwrap();
        if content_size < FIXED_FIELDS_SIZE
            || !content_size
                .wrapping_sub(FIXED_FIELDS_SIZE)
                .is_multiple_of(size_of::<u32>())
        {
            return Err(DecoderError::corrupted("File Type box has an invalid size"));
        }

        let mut file_type = FileType {
            major_brand: streamer.read_four_cc()?,
            ..FileType::default()
        };
        file_type.minor_version = streamer.read_u32()?;
        while streamer.position().wrapping_add(size_of::<u32>()) <= end {
            let brand = streamer.read_four_cc()?;
            decoder_try_alloc!(file_type.compatible_brands.try_reserve(1));
            file_type.compatible_brands.push(brand);
        }

        if ISOBMFF_DEBUG {
            dbgln!("Read {} box with major brand {}", header.r#type, file_type.major_brand);
        }
        Ok(file_type)
    }

    pub fn parse_movie_box(streamer: &mut Streamer<'_>, header: &BoxHeader) -> DecoderErrorOr<Movie> {
        let mut movie = Movie::default();
        let mut track_extends_defaults: HashMap<u32, TrackFragmentSampleDefaults> = HashMap::new();
        let mut fragment_duration: Option<u64> = None;

        Self::parse_child_boxes(streamer, header, IsTopLevel::Yes, |streamer, child| {
            if child.r#type == MOVIE_HEADER_BOX {
                let full_box = Self::read_full_box_header(streamer)?;
                if full_box.version == 0 {
                    // creation_time and modification_time
                    streamer.skip(8)?;
                    movie.timescale = streamer.read_u32()?;
                    let duration = streamer.read_u32()?;
                    if duration != u32::MAX {
                        movie.duration = Some(u64::from(duration));
                    }
                } else if full_box.version == 1 {
                    // creation_time and modification_time
                    streamer.skip(16)?;
                    movie.timescale = streamer.read_u32()?;
                    let duration = streamer.read_u64()?;
                    if duration != u64::MAX {
                        movie.duration = Some(duration);
                    }
                } else {
                    return Err(DecoderError::corrupted("Movie Header box has an unsupported version"));
                }
                if movie.timescale == 0 {
                    return Err(DecoderError::corrupted("Movie Header box has a zero timescale"));
                }
            } else if child.r#type == TRACK_BOX {
                let track = Self::parse_track_box(streamer, child)?;
                let track_id = track.track_id;
                if !movie.tracks.set(track_id, track) {
                    return Err(DecoderError::format(
                        DecoderErrorCategory::Corrupted,
                        format_args!("Found a duplicate track ID {track_id}"),
                    ));
                }
            } else if child.r#type == MOVIE_EXTENDS_BOX {
                movie.has_movie_extends_box = true;
                Self::parse_child_boxes(streamer, child, IsTopLevel::No, |streamer, extends_child| {
                    if extends_child.r#type == MOVIE_EXTENDS_HEADER_BOX {
                        let full_box = Self::read_full_box_header(streamer)?;
                        if full_box.version == 0 {
                            fragment_duration = Some(u64::from(streamer.read_u32()?));
                        } else if full_box.version == 1 {
                            fragment_duration = Some(streamer.read_u64()?);
                        } else {
                            return Err(DecoderError::corrupted(
                                "Movie Extends Header box has an unsupported version",
                            ));
                        }
                    } else if extends_child.r#type == TRACK_EXTENDS_BOX {
                        Self::read_full_box_header(streamer)?;
                        let track_id = streamer.read_u32()?;
                        let defaults = TrackFragmentSampleDefaults {
                            sample_description_index: streamer.read_u32()?,
                            sample_duration: streamer.read_u32()?,
                            sample_size: streamer.read_u32()?,
                            sample_flags: streamer.read_u32()?,
                        };
                        decoder_try_alloc!(track_extends_defaults.try_reserve(1));
                        track_extends_defaults.insert(track_id, defaults);
                    }
                    Ok(ControlFlow::Continue(()))
                })?;
            }
            Ok(ControlFlow::Continue(()))
        })?;

        for (track_id, track) in movie.tracks.iter_mut() {
            let defaults = track_extends_defaults.get(&track_id);
            if let Some(defaults) = defaults {
                Arc::get_mut(track)
                    .expect("a track entry being parsed to be unshared")
                    .fragment_defaults = *defaults;
            }
            if !track.sample_entries.is_empty() && track.default_sample_entry().is_none() {
                return Err(DecoderError::format(
                    DecoderErrorCategory::Corrupted,
                    format_args!("Track {track_id} has an invalid default sample description index"),
                ));
            }
        }

        // Fragmented files may carry their duration in the Movie Extends Header instead.
        if movie.duration.unwrap_or(0) == 0 {
            movie.duration = fragment_duration;
        }

        Ok(movie)
    }

    fn parse_track_box(streamer: &mut Streamer<'_>, header: &BoxHeader) -> DecoderErrorOr<Arc<TrackEntry>> {
        let mut track = TrackEntry::default();
        let mut found_track_header = false;

        Self::parse_child_boxes(streamer, header, IsTopLevel::No, |streamer, child| {
            if child.r#type == TRACK_HEADER_BOX {
                let full_box = Self::read_full_box_header(streamer)?;
                track.is_enabled = (full_box.flags & 1) != 0;
                if full_box.version == 0 {
                    // creation_time and modification_time
                    streamer.skip(8)?;
                } else if full_box.version == 1 {
                    // creation_time and modification_time
                    streamer.skip(16)?;
                } else {
                    return Err(DecoderError::corrupted("Track Header box has an unsupported version"));
                }
                track.track_id = streamer.read_u32()?;
                found_track_header = true;
            } else if child.r#type == EDIT_BOX {
                Self::parse_child_boxes(streamer, child, IsTopLevel::No, |streamer, edit_child| {
                    if edit_child.r#type == EDIT_LIST_BOX {
                        Self::parse_edit_list_box(streamer, edit_child, &mut track)?;
                    }
                    Ok(ControlFlow::Continue(()))
                })?;
            } else if child.r#type == MEDIA_BOX {
                Self::parse_media_box(streamer, child, &mut track)?;
            }
            Ok(ControlFlow::Continue(()))
        })?;

        if !found_track_header {
            return Err(DecoderError::corrupted("Track box contains no Track Header box"));
        }

        synthesize_missing_aac_configurations(&mut track);

        if ISOBMFF_DEBUG {
            dbgln!(
                "Read track {} with codec {:?}",
                track.track_id,
                track
                    .sample_entries
                    .first()
                    .map_or(CodecID::Unknown, |entry| entry.codec_id)
            );
        }
        Ok(Arc::new(track))
    }

    fn parse_edit_list_box(
        streamer: &mut Streamer<'_>,
        header: &BoxHeader,
        track: &mut TrackEntry,
    ) -> DecoderErrorOr<()> {
        let full_box = Self::read_full_box_header(streamer)?;
        if full_box.version > 1 {
            return Err(DecoderError::corrupted("Edit List box has an unsupported version"));
        }

        let entry_count = streamer.read_u32()?;
        let entry_size: usize = if full_box.version == 0 { 12 } else { 20 };
        let end = header.end_position().unwrap();
        if streamer.position() > end
            || entry_count as usize > end.wrapping_sub(streamer.position()).checked_div(entry_size).unwrap()
        {
            return Err(DecoderError::corrupted(
                "Edit List box is smaller than the entries it declares",
            ));
        }

        for index in 0..entry_count {
            let segment_duration = if full_box.version == 0 {
                u64::from(streamer.read_u32()?)
            } else {
                streamer.read_u64()?
            };
            let media_time: i64 = if full_box.version == 0 {
                i64::from(streamer.read_i32()?)
            } else {
                streamer.read_i64()?
            };
            let media_rate_integer = streamer.read_i16()?;
            let media_rate_fraction = streamer.read_i16()?;
            if media_rate_integer != 1 || media_rate_fraction != 0 {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::NotImplemented,
                    "Edit list media rates other than one are not supported",
                ));
            }

            // INTEROP: Chromium uses only the first edit to remove the composition time offset, ignoring
            //          subsequent edits and treating an initial empty edit as a zero offset.
            if index == 0 && media_time >= 0 {
                track.composition_to_presentation_offset = media_time.wrapping_neg();
                // An edit of duration zero can extend through all following fragments.
                if entry_count == 1 && segment_duration != 0 {
                    track.edit_duration_in_movie_units = Some(segment_duration);
                }
            }
        }
        Ok(())
    }

    fn parse_media_box(streamer: &mut Streamer<'_>, header: &BoxHeader, track: &mut TrackEntry) -> DecoderErrorOr<()> {
        Self::parse_child_boxes(streamer, header, IsTopLevel::No, |streamer, child| {
            if child.r#type == MEDIA_HEADER_BOX {
                let full_box = Self::read_full_box_header(streamer)?;
                if full_box.version == 0 {
                    // creation_time and modification_time
                    streamer.skip(8)?;
                    track.timescale = streamer.read_u32()?;
                    let duration = streamer.read_u32()?;
                    if duration != u32::MAX {
                        track.duration = Some(u64::from(duration));
                    }
                } else if full_box.version == 1 {
                    // creation_time and modification_time
                    streamer.skip(16)?;
                    track.timescale = streamer.read_u32()?;
                    let duration = streamer.read_u64()?;
                    if duration != u64::MAX {
                        track.duration = Some(duration);
                    }
                } else {
                    return Err(DecoderError::corrupted("Media Header box has an unsupported version"));
                }
                if track.timescale == 0 {
                    return Err(DecoderError::corrupted("Media Header box has a zero timescale"));
                }

                // The language uses three packed five-bit characters, each offset from 0x60.
                let packed_language = streamer.read_u16()?;
                let mut language = String::new();
                let mut language_is_valid = true;
                for index in 0..3u32 {
                    let character = 0x60u8
                        .wrapping_add(((packed_language >> (2u32.wrapping_sub(index).wrapping_mul(5))) & 0x1F) as u8);
                    language_is_valid &= character.is_ascii_lowercase();
                    language.push(char::from(character));
                }
                if language_is_valid {
                    track.language = language;
                }
            } else if child.r#type == HANDLER_BOX {
                Self::read_full_box_header(streamer)?;
                // pre_defined
                streamer.skip(4)?;
                track.handler_type = handler_type_from_four_cc(streamer.read_four_cc()?);
                // reserved
                streamer.skip(12)?;
                let child_end = child.end_position().unwrap();
                if streamer.position() > child_end {
                    return Err(DecoderError::corrupted("Handler box is smaller than its own header"));
                }
                track.handler_name =
                    streamer.read_null_terminated_string(child_end.wrapping_sub(streamer.position()))?;
            } else if child.r#type == MEDIA_INFORMATION_BOX {
                Self::parse_child_boxes(streamer, child, IsTopLevel::No, |streamer, information_child| {
                    if information_child.r#type == DATA_INFORMATION_BOX {
                        Self::parse_data_information_box(streamer, information_child)?;
                    } else if information_child.r#type == SAMPLE_TABLE_BOX {
                        Self::parse_sample_table_box(streamer, information_child, track)?;
                    }
                    Ok(ControlFlow::Continue(()))
                })?;
            }
            Ok(ControlFlow::Continue(()))
        })
    }

    fn parse_data_information_box(streamer: &mut Streamer<'_>, header: &BoxHeader) -> DecoderErrorOr<()> {
        Self::parse_child_boxes(streamer, header, IsTopLevel::No, |streamer, child| {
            if child.r#type != DATA_REFERENCE_BOX {
                return Ok(ControlFlow::Continue(()));
            }

            Self::read_full_box_header(streamer)?;
            let entry_count = streamer.read_u32()?;
            let child_end = child.end_position().unwrap();
            for _ in 0..entry_count {
                if streamer.position() >= child_end {
                    return Err(DecoderError::corrupted(
                        "Data Reference box is too small for the number of entries it declares",
                    ));
                }
                let entry = Self::read_box_header(streamer)?;
                let Some(entry_end) = entry.end_position() else {
                    return Err(DecoderError::corrupted("Data reference entry must declare a size"));
                };
                if entry_end > child_end {
                    return Err(DecoderError::corrupted(
                        "Data reference entry extends past the end of the Data Reference box",
                    ));
                }
                let entry_full_box = Self::read_full_box_header(streamer)?;
                if (entry_full_box.flags & DATA_REFERENCE_IS_SELF_CONTAINED) == 0 {
                    return Err(DecoderError::corrupted("Track refers to media data in another file"));
                }
                streamer.seek_to_position(entry_end)?;
            }
            Ok(ControlFlow::Continue(()))
        })
    }

    fn parse_audio_roll_group(
        streamer: &mut Streamer<'_>,
        header: &BoxHeader,
        tables: &mut SampleTables,
    ) -> DecoderErrorOr<()> {
        let full_box = Self::read_full_box_header(streamer)?;
        if full_box.version > 1 || streamer.read_four_cc()? != FourCC::from_characters(b"roll") {
            return Ok(());
        }
        let header_size = if full_box.version == 1 { 16 } else { 12 };
        if header.content_size.unwrap() < header_size {
            return Err(DecoderError::corrupted("Roll group box is smaller than its header"));
        }
        if header.r#type == SAMPLE_TO_GROUP_BOX {
            if full_box.version == 1 {
                streamer.skip(4)?; // grouping_type_parameter
            }
            let count = streamer.read_u32()?;
            return read_sample_table_entries(streamer, header, &mut tables.roll_groups, count, 64, |streamer| {
                Ok(SampleToGroupEntry {
                    sample_count: streamer.read_u32()?,
                    group_description_index: streamer.read_u32()?,
                })
            });
        }

        let default_length = if full_box.version == 1 { streamer.read_u32()? } else { 2 };
        if default_length != 0 && default_length != 2 {
            return Err(DecoderError::corrupted("Invalid roll recovery description length"));
        }
        let count = streamer.read_u32()?;
        let bits_per_entry = if default_length == 0 { 48 } else { 16 };
        read_sample_table_entries(
            streamer,
            header,
            &mut tables.roll_distances,
            count,
            bits_per_entry,
            |streamer| {
                if default_length == 0 && streamer.read_u32()? != 2 {
                    return Err(DecoderError::corrupted("Invalid roll recovery description length"));
                }
                streamer.read_i16()
            },
        )
    }

    fn parse_sample_table_box(
        streamer: &mut Streamer<'_>,
        header: &BoxHeader,
        track: &mut TrackEntry,
    ) -> DecoderErrorOr<()> {
        Self::parse_child_boxes(streamer, header, IsTopLevel::No, |streamer, child| {
            if child.r#type == SAMPLE_DESCRIPTION_BOX {
                track.sample_entries = Self::parse_sample_description_box(streamer, child, track.handler_type)?;
                return Ok(ControlFlow::Continue(()));
            }
            if !matches!(
                child.r#type,
                TIME_TO_SAMPLE_BOX
                    | COMPOSITION_OFFSET_BOX
                    | SAMPLE_TO_CHUNK_BOX
                    | SAMPLE_SIZE_BOX
                    | COMPACT_SAMPLE_SIZE_BOX
                    | CHUNK_OFFSET_BOX
                    | CHUNK_LARGE_OFFSET_BOX
                    | SYNC_SAMPLE_BOX
                    | SAMPLE_GROUP_DESCRIPTION_BOX
                    | SAMPLE_TO_GROUP_BOX
            ) {
                return Ok(ControlFlow::Continue(()));
            }

            let is_size_table = matches!(child.r#type, SAMPLE_SIZE_BOX | COMPACT_SAMPLE_SIZE_BOX);
            if child.content_size.unwrap() < (if is_size_table { 12 } else { 8 }) {
                return Err(DecoderError::corrupted("Sample table is smaller than its header"));
            }
            let tables = Arc::get_mut(&mut track.sample_tables)
                .expect("the sample tables of a track being parsed to be unshared");
            if matches!(child.r#type, SAMPLE_GROUP_DESCRIPTION_BOX | SAMPLE_TO_GROUP_BOX) {
                if track.handler_type == HandlerType::Audio {
                    Self::parse_audio_roll_group(streamer, child, tables)?;
                }
                return Ok(ControlFlow::Continue(()));
            }
            let full_box = Self::read_full_box_header(streamer)?;
            if full_box.version > (if child.r#type == COMPOSITION_OFFSET_BOX { 1 } else { 0 }) {
                return Err(DecoderError::corrupted("Unsupported sample table version"));
            }

            if is_size_table {
                if tables.sample_sizes.is_some() {
                    return Err(DecoderError::corrupted("Duplicate sample table"));
                }
                let mut sizes = SampleSizes::default();
                let size_field = streamer.read_u32()?;
                let mut bits_per_entry: u8 = 32;
                if child.r#type == SAMPLE_SIZE_BOX {
                    sizes.default_size = size_field;
                } else {
                    bits_per_entry = (size_field & 0xff) as u8;
                    if !matches!(bits_per_entry, 4 | 8 | 16) {
                        return Err(DecoderError::corrupted("Invalid compact sample size width"));
                    }
                }
                sizes.sample_count = streamer.read_u32()?;
                if sizes.default_size == 0 {
                    validate_sample_table_entries(streamer, child, sizes.sample_count, bits_per_entry)?;
                    decoder_try_alloc!(sizes.sizes.try_reserve_exact(sizes.sample_count as usize));
                    let mut packed_sizes: u8 = 0;
                    for index in 0..sizes.sample_count {
                        let size: u32 = if bits_per_entry == 32 {
                            streamer.read_u32()?
                        } else if bits_per_entry == 16 {
                            u32::from(streamer.read_u16()?)
                        } else if bits_per_entry == 8 {
                            u32::from(streamer.read_u8()?)
                        } else {
                            if index.is_multiple_of(2) {
                                packed_sizes = streamer.read_u8()?;
                            }
                            u32::from(
                                (if index.is_multiple_of(2) {
                                    packed_sizes >> 4
                                } else {
                                    packed_sizes
                                }) & 0xf,
                            )
                        };
                        sizes.sizes.push(size);
                    }
                }
                tables.sample_sizes = Some(sizes);
                return Ok(ControlFlow::Continue(()));
            }

            let count = streamer.read_u32()?;
            if child.r#type == TIME_TO_SAMPLE_BOX {
                read_sample_table_entries(streamer, child, &mut tables.time_to_sample, count, 64, |streamer| {
                    Ok(TimeToSampleEntry {
                        sample_count: streamer.read_u32()?,
                        sample_delta: streamer.read_u32()?,
                    })
                })?;
            } else if child.r#type == COMPOSITION_OFFSET_BOX {
                read_sample_table_entries(
                    streamer,
                    child,
                    &mut tables.composition_offsets,
                    count,
                    64,
                    |streamer| {
                        let sample_count = streamer.read_u32()?;
                        // AD-HOC: ISO/IEC 14496-12 makes version 0 offsets unsigned, but muxers write negative offsets
                        //         into version 0 boxes too, which would put those samples over two billion ticks late.
                        //         So, read the offsets of either version as signed.
                        let offset = i64::from(streamer.read_i32()?);
                        Ok(CompositionOffsetEntry {
                            sample_count,
                            sample_offset: offset,
                        })
                    },
                )?;
            } else if child.r#type == SAMPLE_TO_CHUNK_BOX {
                read_sample_table_entries(streamer, child, &mut tables.sample_to_chunk, count, 96, |streamer| {
                    Ok(SampleToChunkEntry {
                        first_chunk: streamer.read_u32()?,
                        samples_per_chunk: streamer.read_u32()?,
                        sample_description_index: streamer.read_u32()?,
                    })
                })?;
            } else if matches!(child.r#type, CHUNK_OFFSET_BOX | CHUNK_LARGE_OFFSET_BOX) {
                let large = child.r#type == CHUNK_LARGE_OFFSET_BOX;
                read_sample_table_entries(
                    streamer,
                    child,
                    &mut tables.chunk_offsets,
                    count,
                    if large { 64 } else { 32 },
                    |streamer| {
                        if large {
                            streamer.read_u64()
                        } else {
                            Ok(u64::from(streamer.read_u32()?))
                        }
                    },
                )?;
            } else {
                read_sample_table_entries(streamer, child, &mut tables.sync_samples, count, 32, |streamer| {
                    streamer.read_u32()
                })?;
            }
            if matches!(
                child.r#type,
                TIME_TO_SAMPLE_BOX | SAMPLE_TO_CHUNK_BOX | CHUNK_OFFSET_BOX | CHUNK_LARGE_OFFSET_BOX
            ) {
                track.sample_table_entry_count = track.sample_table_entry_count.wrapping_add(u64::from(count));
            }
            Ok(ControlFlow::Continue(()))
        })
    }

    fn parse_sample_description_box(
        streamer: &mut Streamer<'_>,
        header: &BoxHeader,
        handler_type: HandlerType,
    ) -> DecoderErrorOr<Vec<SampleEntry>> {
        Self::read_full_box_header(streamer)?;
        let entry_count = streamer.read_u32()?;
        let end = header.end_position().unwrap();
        if streamer.position() > end {
            return Err(DecoderError::corrupted(
                "Sample Description box is smaller than its header",
            ));
        }
        let remaining_size = end.wrapping_sub(streamer.position());
        const MINIMUM_SAMPLE_ENTRY_SIZE: usize = size_of::<u32>() + size_of::<FourCC>();
        if entry_count as usize > remaining_size / MINIMUM_SAMPLE_ENTRY_SIZE {
            return Err(DecoderError::corrupted(
                "Sample Description box is too small for the number of entries it declares",
            ));
        }
        let mut entries: Vec<SampleEntry> = Vec::new();
        decoder_try_alloc!(entries.try_reserve_exact(entry_count as usize));
        for _ in 0..entry_count {
            let entry_header = Self::read_box_header(streamer)?;
            let entry_end = entry_header.end_position();
            let Some(entry_end) = entry_end.filter(|entry_end| *entry_end <= end) else {
                return Err(DecoderError::corrupted(
                    "Sample entry extends past the end of the Sample Description box",
                ));
            };
            let entry = Self::parse_sample_entry(streamer, &entry_header, handler_type)?;
            decoder_try_alloc!(entries.try_reserve(1));
            entries.push(entry);
            streamer.seek_to_position(entry_end)?;
        }
        Ok(entries)
    }

    fn parse_sample_entry(
        streamer: &mut Streamer<'_>,
        header: &BoxHeader,
        handler_type: HandlerType,
    ) -> DecoderErrorOr<SampleEntry> {
        let mut entry = SampleEntry {
            format: header.r#type,
            codec_id: codec_id_from_sample_entry_format(header.r#type),
            ..SampleEntry::default()
        };

        // reserved
        streamer.skip(6)?;
        // data_reference_index
        streamer.skip(2)?;

        if handler_type == HandlerType::Video {
            // pre_defined, reserved, pre_defined
            streamer.skip(2 + 2 + 12)?;
            let mut video = VideoSampleData {
                width: streamer.read_u16()?,
                ..VideoSampleData::default()
            };
            video.height = streamer.read_u16()?;
            // horizresolution, vertresolution, reserved, frame_count, compressorname, depth, pre_defined
            streamer.skip(4 + 4 + 4 + 2 + 32 + 2 + 2)?;
            entry.video = Some(video);
        } else if handler_type == HandlerType::Audio {
            let version = streamer.read_u16()?;
            // reserved
            streamer.skip(6)?;
            let mut audio = AudioSampleData {
                channel_count: streamer.read_u16()?,
                ..AudioSampleData::default()
            };
            audio.bits_per_sample = streamer.read_u16()?;
            // pre_defined, reserved
            streamer.skip(2 + 2)?;
            audio.sample_rate = streamer.read_fixed_point_16_16()? as u32;
            if version == 0 {
                entry.audio = Some(audio);
            } else if version == 1 {
                streamer.skip(16)?;
                entry.audio = Some(audio);
            } else if version == 2 {
                let sample_entry_fields_size = streamer.read_u32()?;
                let sample_rate = f64::from_bits(streamer.read_u64()?);
                let channel_count = streamer.read_u32()?;
                streamer.skip(4)?;
                let bits_per_sample = streamer.read_u32()?;
                streamer.skip(12)?;

                if !sample_rate.is_finite() || sample_rate < 0.0 || sample_rate > f64::from(u32::MAX) {
                    return Err(DecoderError::corrupted("Audio sample rate is invalid"));
                }
                if channel_count > u32::from(u16::MAX) || bits_per_sample > u32::from(u16::MAX) {
                    return Err(DecoderError::corrupted("Audio sample format is invalid"));
                }
                audio.sample_rate = sample_rate as u32;
                audio.channel_count = channel_count as u16;
                audio.bits_per_sample = bits_per_sample as u16;

                const MINIMUM_VERSION_2_SAMPLE_ENTRY_SIZE: u32 = 72;
                if sample_entry_fields_size < MINIMUM_VERSION_2_SAMPLE_ENTRY_SIZE {
                    return Err(DecoderError::corrupted(
                        "Version 2 audio sample entry fields are too small",
                    ));
                }
                let Some(child_boxes_position) = header.position.checked_add(sample_entry_fields_size as usize) else {
                    return Err(DecoderError::corrupted(
                        "Version 2 audio sample entry fields are too large",
                    ));
                };
                if child_boxes_position > header.end_position().unwrap() {
                    return Err(DecoderError::corrupted(
                        "Version 2 audio sample entry fields extend past the end of the box",
                    ));
                }
                streamer.seek_to_position(child_boxes_position)?;
                entry.audio = Some(audio);
            } else {
                return Err(DecoderError::corrupted("Audio sample entry has an unsupported version"));
            }
        } else {
            // We cannot parse further for formats we don't understand, as the child boxes may be preceded by fields we
            // don't know how to parse (yet).
            return Ok(entry);
        }

        fn read_configuration(streamer: &mut Streamer<'_>, size: usize) -> DecoderErrorOr<Box<[u8]>> {
            if size > MAX_CODEC_CONFIGURATION_SIZE {
                return Err(DecoderError::corrupted("Codec configuration box is too large"));
            }
            streamer.read_bytes(size)
        }

        fn require_sample_entry_codec(entry: &SampleEntry, codec_ids: &[CodecID]) -> DecoderErrorOr<()> {
            if codec_ids.contains(&entry.codec_id) {
                return Ok(());
            }
            Err(DecoderError::corrupted(
                "Codec configuration box does not match its sample entry's format",
            ))
        }

        fn adopt_parameters(parsed_codec: &mut Option<ParsedCodec>, parameters: Option<ParsedCodec>) {
            if let Some(parameters) = parameters {
                *parsed_codec = Some(parameters);
            }
        }

        let mut color_from_colour_information_box: Option<CodingIndependentCodePoints> = None;
        Self::parse_child_boxes(streamer, header, IsTopLevel::No, |streamer, child| {
            let content_size = child.content_size.unwrap();
            if child.r#type == AVC_CONFIGURATION_BOX {
                require_sample_entry_codec(&entry, &[CodecID::H264])?;
                entry.codec_initialization_data = read_configuration(streamer, content_size)?;
                adopt_parameters(
                    &mut entry.parsed_codec,
                    h264::parse_configuration_record(&entry.codec_initialization_data).map(ParsedCodec::from_h264),
                );
            } else if child.r#type == HEVC_CONFIGURATION_BOX {
                require_sample_entry_codec(&entry, &[CodecID::H265])?;
                entry.codec_initialization_data = read_configuration(streamer, content_size)?;
                adopt_parameters(
                    &mut entry.parsed_codec,
                    h265::parse_configuration_record(&entry.codec_initialization_data).map(ParsedCodec::from_h265),
                );
            } else if child.r#type == AV1_CONFIGURATION_BOX {
                require_sample_entry_codec(&entry, &[CodecID::AV1])?;
                entry.codec_initialization_data = read_configuration(streamer, content_size)?;
                adopt_parameters(
                    &mut entry.parsed_codec,
                    av1::parse_configuration_record(&entry.codec_initialization_data).map(ParsedCodec::from_av1),
                );
            } else if child.r#type == VP_CONFIGURATION_BOX {
                require_sample_entry_codec(&entry, &[CodecID::VP8, CodecID::VP9])?;
                const FULL_BOX_HEADER_SIZE: usize = 4;
                if content_size < FULL_BOX_HEADER_SIZE {
                    return Err(DecoderError::corrupted("VP codec configuration box is too small"));
                }
                let full_box = Self::read_full_box_header(streamer)?;
                if entry.codec_id == CodecID::VP9 && full_box.version == 1 {
                    let record = read_configuration(streamer, content_size.wrapping_sub(FULL_BOX_HEADER_SIZE))?;
                    adopt_parameters(
                        &mut entry.parsed_codec,
                        vp9::parse_configuration_record(&record).map(ParsedCodec::from_vp9),
                    );
                }
            } else if child.r#type == OPUS_CONFIGURATION_BOX {
                require_sample_entry_codec(&entry, &[CodecID::Opus])?;
                let configuration = read_configuration(streamer, content_size)?;
                entry.codec_initialization_data =
                    opus::codec_initialization_data_from_isobmff_configuration(&configuration)?;
            } else if child.r#type == FLAC_CONFIGURATION_BOX {
                require_sample_entry_codec(&entry, &[CodecID::FLAC])?;
                let configuration = read_configuration(streamer, content_size)?;
                entry.codec_initialization_data =
                    flac::codec_initialization_data_from_isobmff_configuration(&configuration)?;
            } else if child.r#type == ELEMENTARY_STREAM_DESCRIPTOR_BOX {
                if codec_id_from_sample_entry_format(entry.format) != CodecID::Unknown {
                    return Err(DecoderError::corrupted(
                        "Codec configuration box does not match its sample entry's format",
                    ));
                }
                let mut object_type_indication: u8 = 0;
                entry.codec_initialization_data = Self::parse_elementary_stream_descriptor_box(
                    streamer,
                    child,
                    &mut entry.codec_id,
                    &mut object_type_indication,
                )?;
                if entry.codec_id == CodecID::AAC {
                    adopt_parameters(
                        &mut entry.parsed_codec,
                        aac::parse_configuration_record(&entry.codec_initialization_data, object_type_indication)
                            .map(ParsedCodec::from_aac),
                    );
                }
            } else if child.r#type == MASTERING_DISPLAY_COLOUR_VOLUME_BOX
                && let Some(video) = &mut entry.video
            {
                // The box holds the fields of the H.265 mastering display colour volume SEI message, whose primaries
                // are in the order green, blue, red, with chromaticities in units of 0.00002 and luminances of 0.0001
                // cd/m².
                const MASTERING_DISPLAY_COLOUR_VOLUME_BOX_SIZE: usize = 24;
                if content_size < MASTERING_DISPLAY_COLOUR_VOLUME_BOX_SIZE {
                    return Ok(ControlFlow::Continue(()));
                }
                let read_chromaticity = |streamer: &mut Streamer<'_>| -> DecoderErrorOr<Chromaticity> {
                    let x = streamer.read_u16()?;
                    let y = streamer.read_u16()?;
                    Ok(Chromaticity {
                        x: f32::from(x) * 0.00002f32,
                        y: f32::from(y) * 0.00002f32,
                    })
                };
                let volume = MasteringDisplayColorVolume {
                    green: read_chromaticity(streamer)?,
                    blue: read_chromaticity(streamer)?,
                    red: read_chromaticity(streamer)?,
                    white_point: read_chromaticity(streamer)?,
                    maximum_luminance: streamer.read_u32()? as f32 * 0.0001f32,
                    minimum_luminance: streamer.read_u32()? as f32 * 0.0001f32,
                };
                video.mastering_display_color_volume = Some(volume);
            } else if child.r#type == CONTENT_LIGHT_LEVEL_BOX
                && let Some(video) = &mut entry.video
            {
                const CONTENT_LIGHT_LEVEL_BOX_SIZE: usize = 4;
                if content_size < CONTENT_LIGHT_LEVEL_BOX_SIZE {
                    return Ok(ControlFlow::Continue(()));
                }
                video.content_light_level_information = Some(ContentLightLevelInformation {
                    maximum_content_light_level: streamer.read_u16()?,
                    maximum_frame_average_light_level: streamer.read_u16()?,
                });
            } else if child.r#type == COLOUR_INFORMATION_BOX
                && entry.video.is_some()
                && streamer.read_four_cc()? == NCLX_COLOUR_TYPE
            {
                let colour_primaries = streamer.read_u16()?;
                let transfer_characteristics = streamer.read_u16()?;
                let matrix_coefficients = streamer.read_u16()?;
                let is_full_range = (streamer.read_u8()? & 0x80) != 0;
                color_from_colour_information_box = Some(CodingIndependentCodePoints::new(
                    color_primaries_from_code_point(colour_primaries.into()),
                    transfer_characteristics_from_code_point(transfer_characteristics.into()),
                    matrix_coefficients_from_code_point(matrix_coefficients.into()),
                    if is_full_range {
                        VideoFullRangeFlag::Full
                    } else {
                        VideoFullRangeFlag::Studio
                    },
                ));
            }
            Ok(ControlFlow::Continue(()))
        })?;

        if let Some(video) = &mut entry.video {
            let color_from_configuration_record = entry.parsed_codec.as_ref().and_then(ParsedCodec::color_information);
            if color_from_configuration_record.is_some() || color_from_colour_information_box.is_some() {
                let mut cicp = color_from_configuration_record.unwrap_or_default();
                cicp.adopt_specified_values(color_from_colour_information_box.unwrap_or_default());
                video.cicp = Some(cicp);
            }
        }

        Ok(entry)
    }

    fn parse_elementary_stream_descriptor_box(
        streamer: &mut Streamer<'_>,
        header: &BoxHeader,
        codec_id: &mut CodecID,
        object_type_indication: &mut u8,
    ) -> DecoderErrorOr<Box<[u8]>> {
        Self::read_full_box_header(streamer)?;

        if streamer.read_u8()? != ELEMENTARY_STREAM_DESCRIPTOR_TAG {
            return Err(DecoderError::corrupted(
                "Elementary stream descriptor box contains no ES_Descriptor",
            ));
        }
        read_descriptor_size(streamer)?;
        // ES_ID
        streamer.skip(2)?;
        let flags = streamer.read_u8()?;
        if (flags & 0x80) != 0 {
            // dependsOn_ES_ID
            streamer.skip(2)?;
        }
        let end = header.end_position().unwrap();
        if (flags & 0x40) != 0 {
            // URLlength
            let url_length = streamer.read_u8()?;
            if streamer.position().wrapping_add(usize::from(url_length)) > end {
                return Err(DecoderError::corrupted(
                    "ES_Descriptor's URL extends past the end of its box",
                ));
            }
            // URLstring
            streamer.skip(usize::from(url_length))?;
        }
        if (flags & 0x20) != 0 {
            // OCR_ES_Id
            streamer.skip(2)?;
        }

        if streamer.read_u8()? != DECODER_CONFIGURATION_DESCRIPTOR_TAG {
            return Err(DecoderError::corrupted(
                "ES_Descriptor contains no DecoderConfigDescriptor",
            ));
        }
        read_descriptor_size(streamer)?;
        *object_type_indication = streamer.read_u8()?;
        *codec_id = codec_id_from_object_type_indication(*object_type_indication);
        // streamType, upStream and reserved, bufferSizeDB, maxBitrate, avgBitrate
        streamer.skip(1 + 3 + 4 + 4)?;

        if streamer.position() >= end || streamer.read_u8()? != DECODER_SPECIFIC_INFO_TAG {
            return Ok(Box::default());
        }
        let size = read_descriptor_size(streamer)? as usize;
        if streamer.position() > end || size > end.wrapping_sub(streamer.position()) {
            return Err(DecoderError::corrupted(
                "DecoderSpecificInfo extends past the end of its box",
            ));
        }
        if size > MAX_CODEC_CONFIGURATION_SIZE {
            return Err(DecoderError::corrupted("DecoderSpecificInfo is too large"));
        }
        streamer.read_bytes(size)
    }

    // Resolves every sample described by the fragment's Track Run Boxes into a position within the stream and a
    // timestamp, using the contexts sourced from the Movie Box that the fragment belongs to.
    pub fn parse_movie_fragment_box(
        streamer: &mut Streamer<'_>,
        header: &BoxHeader,
        contexts: &TrackFragmentContexts,
    ) -> DecoderErrorOr<MovieFragment> {
        let mut fragment = MovieFragment::default();
        let mut addressing = MovieFragmentAddressing {
            movie_fragment_position: header.position,
            ..MovieFragmentAddressing::default()
        };
        let mut found_movie_fragment_header = false;

        Self::parse_child_boxes(streamer, header, IsTopLevel::Yes, |streamer, child| {
            if child.r#type == MOVIE_FRAGMENT_HEADER_BOX {
                if found_movie_fragment_header {
                    return Err(DecoderError::corrupted(
                        "Movie Fragment box contains multiple Movie Fragment Header boxes",
                    ));
                }
                let full_box = Self::read_full_box_header(streamer)?;
                if full_box.version == 0 {
                    fragment.sequence_number = streamer.read_u32()?;
                } else {
                    return Err(DecoderError::corrupted(
                        "Movie Fragment Header box has an unsupported version",
                    ));
                }
                found_movie_fragment_header = true;
            } else if child.r#type == TRACK_FRAGMENT_BOX {
                if !found_movie_fragment_header {
                    return Err(DecoderError::corrupted(
                        "Track Fragment box appeared before the Movie Fragment Header box",
                    ));
                }
                Self::parse_track_fragment_box(streamer, child, &mut addressing, contexts, &mut fragment)?;
            }
            Ok(ControlFlow::Continue(()))
        })?;

        if !found_movie_fragment_header {
            return Err(DecoderError::corrupted(
                "Movie Fragment box contains no Movie Fragment Header box",
            ));
        }

        fragment.track_fragment_count = addressing.track_fragment_count;
        // https://w3c.github.io/mse-byte-stream-format-isobmff/#iso-media-segments
        // A Movie Fragment Box uses movie-fragment relative addressing when the first Track Fragment Run (trun) box
        // in each Track Fragment Box has the data-offset-present flag set and either of the following conditions
        // are met:
        //   - Every Track Fragment Box in a Movie Fragment Box has the default-base-is-moof flag set.
        //   - The Movie Fragment Box contains a single Track Fragment Box and that box does not have the
        //     base-data-offset-present flag set.
        fragment.uses_movie_fragment_relative_addressing = addressing.all_first_track_runs_have_data_offsets
            && (addressing.all_track_fragments_default_base_is_movie_fragment
                || (addressing.track_fragment_count == 1 && !addressing.any_track_fragment_has_base_data_offset));

        if ISOBMFF_DEBUG {
            dbgln!(
                "Read movie fragment {} with {} samples across {} track fragments",
                fragment.sequence_number,
                fragment.total_sample_count(),
                fragment.track_fragment_count
            );
        }
        Ok(fragment)
    }

    fn parse_track_fragment_box(
        streamer: &mut Streamer<'_>,
        header: &BoxHeader,
        addressing: &mut MovieFragmentAddressing,
        contexts: &TrackFragmentContexts,
        fragment: &mut MovieFragment,
    ) -> DecoderErrorOr<()> {
        let is_first_track_fragment = addressing.track_fragment_count == 0;
        addressing.track_fragment_count = addressing.track_fragment_count.wrapping_add(1);

        let mut track_id: u32 = 0;
        let mut context = TrackFragmentContext::default();
        let mut defaults = TrackFragmentSampleDefaults::default();
        let mut base_data_position: usize = addressing.movie_fragment_position;
        let mut next_track_run_position: usize = base_data_position;
        let mut next_sample_decode_time: i64 = 0;
        let mut found_track_fragment_header = false;
        let mut found_decode_time = false;
        let mut is_first_track_run = true;

        Self::parse_child_boxes(streamer, header, IsTopLevel::No, |streamer, child| {
            if child.r#type == TRACK_FRAGMENT_HEADER_BOX {
                if found_track_fragment_header {
                    return Err(DecoderError::corrupted(
                        "Track Fragment box contains multiple Track Fragment Header boxes",
                    ));
                }
                let full_box = Self::read_full_box_header(streamer)?;
                if full_box.version == 0 {
                    track_id = streamer.read_u32()?;
                } else {
                    return Err(DecoderError::corrupted(
                        "Track Fragment Header box has an unsupported version",
                    ));
                }

                let Some(maybe_context) = contexts.get(&track_id) else {
                    return Err(DecoderError::format(
                        DecoderErrorCategory::Corrupted,
                        format_args!("Track fragment refers to unknown track ID {track_id}"),
                    ));
                };
                context = *maybe_context;
                defaults = context.sample_defaults;
                next_sample_decode_time = context.next_decode_time;
                // A track may have multiple traf boxes in one moof. Without tfdt, continue its preceding run.
                for run in fragment.track_runs.iter().rev() {
                    if run.track_id == track_id {
                        next_sample_decode_time = run.end_decode_time();
                        break;
                    }
                }

                let has_base_data_offset = (full_box.flags & TRACK_FRAGMENT_BASE_DATA_OFFSET_PRESENT) != 0;
                let default_base_is_movie_fragment =
                    !has_base_data_offset && (full_box.flags & TRACK_FRAGMENT_DEFAULT_BASE_IS_MOVIE_FRAGMENT) != 0;
                addressing.all_track_fragments_default_base_is_movie_fragment &= default_base_is_movie_fragment;

                if has_base_data_offset {
                    addressing.any_track_fragment_has_base_data_offset = true;
                    base_data_position = streamer.read_u64()? as usize;
                } else if default_base_is_movie_fragment || is_first_track_fragment {
                    base_data_position = addressing.movie_fragment_position;
                } else {
                    base_data_position = addressing.previous_track_fragment_data_end;
                }
                next_track_run_position = base_data_position;

                if (full_box.flags & TRACK_FRAGMENT_SAMPLE_DESCRIPTION_INDEX_PRESENT) != 0 {
                    defaults.sample_description_index = streamer.read_u32()?;
                }
                if (full_box.flags & TRACK_FRAGMENT_DEFAULT_SAMPLE_DURATION_PRESENT) != 0 {
                    defaults.sample_duration = streamer.read_u32()?;
                }
                if (full_box.flags & TRACK_FRAGMENT_DEFAULT_SAMPLE_SIZE_PRESENT) != 0 {
                    defaults.sample_size = streamer.read_u32()?;
                }
                if (full_box.flags & TRACK_FRAGMENT_DEFAULT_SAMPLE_FLAGS_PRESENT) != 0 {
                    defaults.sample_flags = streamer.read_u32()?;
                }
                if defaults.sample_description_index == 0
                    || defaults.sample_description_index as usize > context.sample_description_count
                {
                    return Err(DecoderError::corrupted(
                        "Track fragment has an invalid sample description index",
                    ));
                }

                found_track_fragment_header = true;
            } else if child.r#type == TRACK_FRAGMENT_DECODE_TIME_BOX {
                if !found_track_fragment_header {
                    return Err(DecoderError::corrupted(
                        "Track Fragment Decode Time box appeared before the Track Fragment Header box",
                    ));
                }
                if found_decode_time {
                    return Err(DecoderError::corrupted(
                        "Track Fragment box contains multiple Track Fragment Decode Time boxes",
                    ));
                }
                if !is_first_track_run {
                    return Err(DecoderError::corrupted(
                        "Track Fragment Decode Time box appeared after a Track Run box",
                    ));
                }
                let full_box = Self::read_full_box_header(streamer)?;
                let base_media_decode_time: i64 = if full_box.version == 0 {
                    i64::from(streamer.read_u32()?)
                } else if full_box.version == 1 {
                    // AD-HOC: This field is supposed to be unsigned, but FFmpeg's MP4 encoder (movenc.c) writes it as
                    //         signed.
                    streamer.read_u64()? as i64
                } else {
                    return Err(DecoderError::corrupted(
                        "Track Fragment Decode Time box has an unsupported version",
                    ));
                };
                next_sample_decode_time = base_media_decode_time;
                found_decode_time = true;
            } else if child.r#type == TRACK_RUN_BOX {
                if !found_track_fragment_header {
                    return Err(DecoderError::corrupted(
                        "Track Run box appeared before the Track Fragment Header box",
                    ));
                }

                let full_box = Self::read_full_box_header(streamer)?;
                if full_box.version > 1 {
                    return Err(DecoderError::corrupted("Track Run box has an unsupported version"));
                }
                if (full_box.flags & TRACK_RUN_FIRST_SAMPLE_FLAGS_PRESENT) != 0
                    && (full_box.flags & TRACK_RUN_SAMPLE_FLAGS_PRESENT) != 0
                {
                    return Err(DecoderError::corrupted("Track Run box has conflicting sample flags"));
                }
                let sample_count = streamer.read_u32()?;

                let has_data_offset = (full_box.flags & TRACK_RUN_DATA_OFFSET_PRESENT) != 0;
                if is_first_track_run {
                    addressing.all_first_track_runs_have_data_offsets &= has_data_offset;
                    is_first_track_run = false;
                }

                let mut track_run_position = next_track_run_position;
                if has_data_offset {
                    let data_offset = streamer.read_i32()?;
                    if data_offset < 0 {
                        let magnitude = i64::from(data_offset).wrapping_neg() as u64;
                        if magnitude > base_data_position as u64 {
                            return Err(DecoderError::corrupted(
                                "Track run data offset points before the start of the stream",
                            ));
                        }
                        track_run_position = base_data_position.wrapping_sub(magnitude as usize);
                    } else {
                        let Some(position) = base_data_position.checked_add(data_offset as u32 as usize) else {
                            return Err(DecoderError::corrupted("Track run data offset is too large"));
                        };
                        track_run_position = position;
                    }
                }

                let mut first_sample_flags: Option<u32> = None;
                if (full_box.flags & TRACK_RUN_FIRST_SAMPLE_FLAGS_PRESENT) != 0 {
                    first_sample_flags = Some(streamer.read_u32()?);
                }

                let track_run_end = child.end_position().unwrap();
                if streamer.position() > track_run_end {
                    return Err(DecoderError::corrupted("Track Run box is smaller than its own header"));
                }

                let has_sample_durations = (full_box.flags & TRACK_RUN_SAMPLE_DURATION_PRESENT) != 0;
                let has_sample_sizes = (full_box.flags & TRACK_RUN_SAMPLE_SIZE_PRESENT) != 0;
                let has_sample_flags = (full_box.flags & TRACK_RUN_SAMPLE_FLAGS_PRESENT) != 0;
                let has_composition_time_offsets =
                    (full_box.flags & TRACK_RUN_SAMPLE_COMPOSITION_TIME_OFFSETS_PRESENT) != 0;

                let mut bytes_per_sample: usize = 0;
                for is_present in [
                    has_sample_durations,
                    has_sample_sizes,
                    has_sample_flags,
                    has_composition_time_offsets,
                ] {
                    if is_present {
                        bytes_per_sample = bytes_per_sample.wrapping_add(size_of::<u32>());
                    }
                }
                if u64::from(sample_count).wrapping_mul(bytes_per_sample as u64)
                    > track_run_end.wrapping_sub(streamer.position()) as u64
                {
                    return Err(DecoderError::corrupted(
                        "Track Run box is too small for the number of samples it declares",
                    ));
                }

                let mut run = TrackRun {
                    track_id,
                    timescale: context.timescale,
                    composition_to_presentation_offset: context.composition_to_presentation_offset,
                    defaults,
                    sample_count,
                    data_position: track_run_position,
                    first_decode_time: next_sample_decode_time,
                    first_sample_flags,
                    ..TrackRun::default()
                };

                if has_sample_durations {
                    decoder_try_alloc!(run.sample_durations.try_reserve_exact(sample_count as usize));
                }
                if has_sample_sizes {
                    decoder_try_alloc!(run.sample_sizes.try_reserve_exact(sample_count as usize));
                }
                if has_sample_flags {
                    decoder_try_alloc!(run.sample_flags.try_reserve_exact(sample_count as usize));
                }
                if has_composition_time_offsets {
                    decoder_try_alloc!(
                        run.sample_composition_time_offsets
                            .try_reserve_exact(sample_count as usize)
                    );
                }

                let mut total_data_size: u64 = 0;
                let mut total_duration: u64 = 0;
                if bytes_per_sample == 0 {
                    if sample_count > 0 && defaults.sample_size == 0 {
                        return Err(DecoderError::corrupted(
                            "Track Run box declares samples that are all empty",
                        ));
                    }
                    // Every sample takes its fields from the defaults, so the run is described without reading any.
                    total_data_size = u64::from(sample_count).wrapping_mul(u64::from(defaults.sample_size));
                    total_duration = u64::from(sample_count).wrapping_mul(u64::from(defaults.sample_duration));
                } else {
                    for _ in 0..sample_count {
                        let mut duration = defaults.sample_duration;
                        if has_sample_durations {
                            duration = streamer.read_u32()?;
                            run.sample_durations.push(duration);
                        }
                        let mut size = defaults.sample_size;
                        if has_sample_sizes {
                            size = streamer.read_u32()?;
                            run.sample_sizes.push(size);
                        }
                        if has_sample_flags {
                            run.sample_flags.push(streamer.read_u32()?);
                        }
                        // AD-HOC: As in the Composition Offset box, read version 0 offsets as signed.
                        if has_composition_time_offsets {
                            run.sample_composition_time_offsets
                                .push(i64::from(streamer.read_i32()?));
                        }
                        total_data_size = total_data_size.wrapping_add(u64::from(size));
                        total_duration = total_duration.wrapping_add(u64::from(duration));
                    }
                }

                if total_data_size > (usize::MAX.wrapping_sub(track_run_position)) as u64 {
                    return Err(DecoderError::corrupted("Sample data position is too large"));
                }
                run.total_data_size = total_data_size as usize;

                next_track_run_position = run.data_end();
                next_sample_decode_time =
                    next_sample_decode_time.saturating_add(ak::math::clamp_to::<i64, _>(total_duration));
                decoder_try_alloc!(fragment.track_runs.try_reserve(1));
                fragment.track_runs.push(run);
            }
            Ok(ControlFlow::Continue(()))
        })?;

        if !found_track_fragment_header {
            return Err(DecoderError::corrupted(
                "Track Fragment box contains no Track Fragment Header box",
            ));
        }

        addressing.previous_track_fragment_data_end = next_track_run_position;
        fragment.all_track_fragments_have_decode_times &= found_decode_time;
        Ok(())
    }
}
