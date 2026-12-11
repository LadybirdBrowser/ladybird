/*
 * Copyright (c) 2021, Hunter Salyer <thefalsehonesty@gmail.com>
 * Copyright (c) 2022-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Checked.h>
#include <AK/Debug.h>
#include <AK/Function.h>
#include <AK/GenericShorthands.h>
#include <AK/IntegralMath.h>
#include <AK/Math.h>
#include <AK/Optional.h>
#include <AK/SaturatingMath.h>
#include <AK/Time.h>
#include <AK/Utf8View.h>
#include <LibMedia/Containers/Matroska/ElementIDs.h>
#include <LibMedia/Containers/Matroska/Utilities.h>
#include <LibMedia/MediaStream.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibMediaCodecs/Codecs/AAC.h>
#include <LibMediaCodecs/Codecs/AV1.h>
#include <LibMediaCodecs/Codecs/H264.h>
#include <LibMediaCodecs/Codecs/H265.h>
#include <LibMediaCodecs/Codecs/HDR10Plus.h>
#include <LibMediaCodecs/Limits.h>

#include "Reader.h"

namespace Media::Matroska {

static constexpr size_t MAX_SEEK_HEADS_TO_PARSE = 8;

DecoderErrorOr<Reader> Reader::from_stream(NonnullRefPtr<MediaStreamCursor> const& stream_cursor)
{
    Reader reader;
    Streamer streamer { stream_cursor };
    TRY(reader.parse_initial_data(streamer));
    return reader;
}

// Returns the position of the first element that is read from this master element.
DecoderErrorOr<size_t> Reader::parse_master_element(Streamer& streamer, StringView element_name, Function<DecoderErrorOr<ElementIterationDecision>(u64)> element_consumer)
{
    auto element_data_size = TRY(streamer.read_element_size());
    dbgln_if(MATROSKA_DEBUG, "{} has {} octets of data.", element_name, element_data_size);

    bool first_element = true;
    auto first_element_position = streamer.position();
    Optional<u64> element_data_end;
    if (element_data_size.has_value())
        element_data_end = first_element_position + element_data_size.value();

    while (true) {
        if (element_data_end.has_value()) {
            if (streamer.position() > element_data_end.value())
                return DecoderError::format(DecoderErrorCategory::Corrupted, "Read past the end of the {}", element_name);
            if (streamer.position() == element_data_end.value())
                break;
        }
        dbgln_if(MATROSKA_TRACE_DEBUG, "====== Reading  element ======");
        auto element_position = streamer.position();
        auto element_id = TRY(streamer.read_element_id());
        dbgln_if(MATROSKA_TRACE_DEBUG, "{:s} element ID is {:#010x}", element_name, element_id);

        if (element_id == EBML_CRC32_ELEMENT_ID) {
            // The CRC-32 Element contains a 32-bit Cyclic Redundancy Check value of all the
            // Element Data of the Parent Element as stored except for the CRC-32 Element itself.
            // When the CRC-32 Element is present, the CRC-32 Element MUST be the first ordered
            // EBML Element within its Parent Element for easier reading.
            if (!first_element)
                return DecoderError::corrupted("CRC32 element must be the first child"sv);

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
            TRY(streamer.read_unknown_element());
            continue;
        }
        if (element_id == EBML_VOID_ELEMENT_ID) {
            // Used to void data or to avoid unexpected behaviors when using damaged data.
            // The content is discarded. Also used to reserve space in a subelement for later use.
            TRY(streamer.read_unknown_element());
            continue;
        }

        auto result = element_consumer(element_id);
        if (result.is_error())
            return DecoderError::format(result.error().category(), "{} -> {}", element_name, result.error().description());
        if (result.value() == ElementIterationDecision::BreakHere)
            break;
        if (result.value() == ElementIterationDecision::BreakAtEnd && element_data_end.has_value()) {
            TRY(streamer.seek_to_position(element_data_end.value()));
            break;
        }
        if (result.value() == ElementIterationDecision::EndOfElement) {
            TRY(streamer.seek_to_position(element_position));
            break;
        }

        dbgln_if(MATROSKA_TRACE_DEBUG, "Read {} octets of the {} so far.", streamer.position() - first_element_position, element_name);
        first_element = false;
    }

    return first_element_position;
}

DecoderErrorOr<EBMLHeader> Reader::parse_ebml_header(Streamer& streamer, ElementIterationDecision complete_decision)
{
    EBMLHeader header;
    TRY(Reader::parse_master_element(streamer, "Header"sv, [&](u64 element_id) -> DecoderErrorOr<ElementIterationDecision> {
        switch (element_id) {
        case DOCTYPE_ELEMENT_ID:
            header.doc_type = TRY(streamer.read_string());
            dbgln_if(MATROSKA_DEBUG, "Read DocType attribute: {}", header.doc_type);
            break;
        case DOCTYPE_VERSION_ELEMENT_ID:
            header.doc_type_version = TRY(streamer.read_u64());
            if (header.doc_type_version == 0)
                return DecoderError::corrupted("DocTypeVersion was 0"sv);
            dbgln_if(MATROSKA_DEBUG, "Read DocTypeVersion attribute: {}", header.doc_type_version);
            break;
        default:
            TRY(streamer.read_unknown_element());
        }

        if (!header.doc_type.is_empty() && header.doc_type_version != 0)
            return complete_decision;

        return ElementIterationDecision::Continue;
    }));

    return header;
}

bool Reader::is_matroska_or_webm(NonnullRefPtr<MediaStreamCursor> const& stream_cursor)
{
    auto header = [&] -> DecoderErrorOr<EBMLHeader> {
        Streamer streamer { stream_cursor };
        auto first_element_id = TRY(streamer.read_element_id());
        if (first_element_id != EBML_MASTER_ELEMENT_ID)
            return DecoderError::corrupted("First element was not an EBML header"sv);
        return parse_ebml_header(streamer, ElementIterationDecision::BreakHere);
    }();
    if (header.is_error())
        return false;
    auto doc_type = header.release_value().doc_type;
    if (doc_type == "matroska")
        return true;
    if (doc_type == "webm")
        return true;
    return false;
}

DecoderErrorOr<void> Reader::parse_initial_data(Streamer& streamer)
{
    auto first_element_id = TRY(streamer.read_element_id());
    dbgln_if(MATROSKA_TRACE_DEBUG, "First element ID is {:#010x}\n", first_element_id);
    if (first_element_id != EBML_MASTER_ELEMENT_ID)
        return DecoderError::corrupted("First element was not an EBML header"sv);

    m_header = TRY(parse_ebml_header(streamer, ElementIterationDecision::BreakAtEnd));
    dbgln_if(MATROSKA_DEBUG, "Parsed EBML header");

    auto root_element_id = TRY(streamer.read_element_id());
    if (root_element_id != SEGMENT_ELEMENT_ID)
        return DecoderError::corrupted("Second element was not a segment element"sv);

    m_segment_contents_size = TRY(streamer.read_element_size());
    m_segment_contents_position = streamer.position();
    dbgln_if(MATROSKA_TRACE_DEBUG, "Segment is at {} with size {}", m_segment_contents_position, m_segment_contents_size);

    TRY(parse_segment_information(streamer));
    TRY(parse_tracks(streamer));

    auto first_cluster_position = TRY(find_first_top_level_element_with_id(streamer, "Cluster"sv, CLUSTER_ELEMENT_ID));
    if (!first_cluster_position.has_value())
        return DecoderError::corrupted("No clusters are present in the segment"sv);
    m_first_cluster_position = first_cluster_position.release_value();

    TRY(parse_cues(streamer));

    return {};
}

DecoderErrorOr<void> Reader::parse_seek_head(Streamer& streamer, HashTable<size_t>& parsed_seek_heads)
{
    TRY(Reader::parse_master_element(streamer, "SeekHead"sv, [&](u64 seek_head_child_id) -> DecoderErrorOr<ElementIterationDecision> {
        if (seek_head_child_id == SEEK_ELEMENT_ID) {
            Optional<u64> seek_id;
            Optional<u64> seek_position;
            TRY(Reader::parse_master_element(streamer, "Seek"sv, [&](u64 seek_entry_child_id) -> DecoderErrorOr<ElementIterationDecision> {
                switch (seek_entry_child_id) {
                case SEEK_ID_ELEMENT_ID:
                    seek_id = TRY(streamer.read_u64());
                    dbgln_if(MATROSKA_TRACE_DEBUG, "Read Seek Element ID value {:#010x}", seek_id.value());
                    break;
                case SEEK_POSITION_ELEMENT_ID:
                    seek_position = TRY(streamer.read_u64());
                    dbgln_if(MATROSKA_TRACE_DEBUG, "Read Seek Position value {}", seek_position.value());
                    break;
                default:
                    TRY(streamer.read_unknown_element());
                }

                return ElementIterationDecision::Continue;
            }));

            if (!seek_id.has_value())
                return DecoderError::corrupted("Seek entry is missing the element ID"sv);
            if (!seek_position.has_value())
                return DecoderError::corrupted("Seek entry is missing the seeking position"sv);
            if (seek_id.value() > NumericLimits<u32>::max())
                return DecoderError::corrupted("Seek entry's element ID is too large"sv);

            auto element_position = m_segment_contents_position + seek_position.value();
            dbgln_if(MATROSKA_TRACE_DEBUG, "Seek entry found with ID {:#010x} and position {} offset from Segment contents at {}", seek_id.value(), seek_position.value(), m_segment_contents_position);

            if (seek_id.value() == SEEK_HEAD_ELEMENT_ID) {
                auto position_after_seek_entry = streamer.position();
                TRY(parse_seek_head_at_position(streamer, element_position, parsed_seek_heads));
                TRY(streamer.seek_to_position(position_after_seek_entry));
                return ElementIterationDecision::Continue;
            }

            auto insertion_result = DECODER_TRY_ALLOC(m_seek_entries.try_set(static_cast<u32>(seek_id.value()), element_position, AK::HashSetExistingEntryBehavior::Keep));
            if (insertion_result == AK::HashSetResult::KeptExistingEntry)
                dbgln_if(MATROSKA_DEBUG, "Duplicate seek entry with ID {:#010x} at position {}", seek_id.value(), seek_position.value());
        } else {
            dbgln_if(MATROSKA_TRACE_DEBUG, "Unknown SeekHead child element ID {:#010x}", seek_head_child_id);
        }

        return ElementIterationDecision::Continue;
    }));
    return {};
}

DecoderErrorOr<void> Reader::parse_seek_head_at_position(Streamer& streamer, size_t seek_head_position, HashTable<size_t>& parsed_seek_heads)
{
    if (parsed_seek_heads.contains(seek_head_position))
        return {};

    if (parsed_seek_heads.size() >= MAX_SEEK_HEADS_TO_PARSE) {
        dbgln_if(MATROSKA_DEBUG, "SeekHead chain is longer than {}, ignoring SeekHead at position {}", MAX_SEEK_HEADS_TO_PARSE, seek_head_position);
        return {};
    }

    DECODER_TRY_ALLOC(parsed_seek_heads.try_set(seek_head_position));

    auto seek_result = streamer.seek_to_position(seek_head_position);
    if (seek_result.is_error())
        return {};

    auto element_id = streamer.read_element_id();
    if (element_id.is_error())
        return {};
    if (element_id.value() != SEEK_HEAD_ELEMENT_ID)
        return {};

    auto parse_result = parse_seek_head(streamer, parsed_seek_heads);
    if (parse_result.is_error()) {
        if (parse_result.error().category() == DecoderErrorCategory::Memory)
            return parse_result.release_error();
        return {};
    }

    return {};
}

DecoderErrorOr<Optional<size_t>> Reader::find_first_top_level_element_with_id(Streamer& streamer, StringView element_name, u32 element_id)
{
    dbgln_if(MATROSKA_DEBUG, "====== Finding element {} with ID {:#010x} ======", element_name, element_id);

    if (m_seek_entries.contains(element_id)) {
        dbgln_if(MATROSKA_TRACE_DEBUG, "Cache hit!");
        return m_seek_entries.get(element_id).release_value();
    }

    if (m_last_top_level_element_position != 0)
        TRY(streamer.seek_to_position(m_last_top_level_element_position));
    else
        TRY(streamer.seek_to_position(m_segment_contents_position));

    Optional<size_t> position;
    Optional<size_t> segment_contents_end;
    if (m_segment_contents_size.has_value())
        segment_contents_end = m_segment_contents_position + m_segment_contents_size.value();

    while (!segment_contents_end.has_value() || streamer.position() < segment_contents_end.value()) {
        auto found_element_position = streamer.position();
        auto found_element_id_or_error = streamer.read_element_id();
        if (found_element_id_or_error.is_error()) {
            if (found_element_id_or_error.error().category() != DecoderErrorCategory::EndOfStream)
                return found_element_id_or_error.release_error();
            break;
        }
        auto found_element_id = found_element_id_or_error.release_value();
        dbgln_if(MATROSKA_TRACE_DEBUG, "Found element ID {:#010x} with position {}.", found_element_id, found_element_position);

        if (found_element_id == SEEK_HEAD_ELEMENT_ID) {
            dbgln_if(MATROSKA_TRACE_DEBUG, "Found SeekHead, parsing it into the lookup table.");
            HashTable<size_t> parsed_seek_heads;
            DECODER_TRY_ALLOC(parsed_seek_heads.try_set(found_element_position));
            TRY(parse_seek_head(streamer, parsed_seek_heads));
            m_last_top_level_element_position = 0;
            if (m_seek_entries.contains(element_id)) {
                dbgln_if(MATROSKA_TRACE_DEBUG, "SeekHead hit!");
                position = m_seek_entries.get(element_id).release_value();
                break;
            }
            continue;
        }

        if (first_is_one_of(found_element_id, EBML_MASTER_ELEMENT_ID, SEGMENT_ELEMENT_ID)) {
            m_segment_contents_size = found_element_position - m_segment_contents_position;
            m_last_top_level_element_position = found_element_position;
            TRY(streamer.seek_to_position(found_element_position));
            return position;
        }

        auto found_element_size = TRY(streamer.read_element_size());

        DECODER_TRY_ALLOC(m_seek_entries.try_set(found_element_id, found_element_position, AK::HashSetExistingEntryBehavior::Keep));

        if (found_element_id == element_id) {
            position = found_element_position;
            break;
        }

        if (!found_element_size.has_value())
            break;

        if (!segment_contents_end.has_value() && found_element_id == CLUSTER_ELEMENT_ID)
            break;

        TRY(streamer.seek_to_position(AK::saturating_add(streamer.position(), found_element_size.value())));
        m_last_top_level_element_position = streamer.position();

        dbgln_if(MATROSKA_TRACE_DEBUG, "Skipped to position {}.", m_last_top_level_element_position);
    }

    return position;
}

DecoderErrorOr<SegmentInformation> Reader::parse_segment_information_element(Streamer& streamer)
{
    SegmentInformation segment_information;
    TRY(Reader::parse_master_element(streamer, "Segment Information"sv, [&](u64 element_id) -> DecoderErrorOr<ElementIterationDecision> {
        switch (element_id) {
        case TIMESTAMP_SCALE_ID:
            segment_information.set_timestamp_scale(TRY(streamer.read_u64()));
            dbgln_if(MATROSKA_DEBUG, "Read TimestampScale attribute: {}", segment_information.timestamp_scale());
            break;
        case MUXING_APP_ID:
            segment_information.set_muxing_app(TRY(streamer.read_string()));
            dbgln_if(MATROSKA_DEBUG, "Read MuxingApp attribute: {}", segment_information.muxing_app());
            break;
        case WRITING_APP_ID:
            segment_information.set_writing_app(TRY(streamer.read_string()));
            dbgln_if(MATROSKA_DEBUG, "Read WritingApp attribute: {}", segment_information.writing_app());
            break;
        case DURATION_ID:
            segment_information.set_duration_unscaled(TRY(streamer.read_float()));
            dbgln_if(MATROSKA_DEBUG, "Read Duration attribute: {}", segment_information.duration_unscaled().value());
            break;
        default:
            TRY(streamer.read_unknown_element());
        }

        return ElementIterationDecision::Continue;
    }));

    if (segment_information.timestamp_scale() == 0)
        return DecoderError::corrupted("TimestampScale was 0"sv);

    return segment_information;
}

DecoderErrorOr<void> Reader::parse_segment_information(Streamer& streamer)
{
    auto position = TRY(find_first_top_level_element_with_id(streamer, "Segment Information"sv, SEGMENT_INFORMATION_ELEMENT_ID));
    if (!position.has_value())
        return DecoderError::corrupted("No Segment Information element found"sv);
    TRY(streamer.seek_to_position(position.release_value()));
    if (TRY(streamer.read_element_id()) != SEGMENT_INFORMATION_ELEMENT_ID)
        return DecoderError::corrupted("Unexpected Matroska element when seeking to the Segment element"sv);
    m_segment_information = TRY(parse_segment_information_element(streamer));
    return {};
}

static DecoderErrorOr<Optional<MasteringDisplayColorVolume>> parse_mastering_metadata(Streamer& streamer)
{
    MasteringDisplayColorVolume volume {};
    // A field the element leaves out stays NaN, so the volume is only kept when every field is present.
    auto chromaticity_values = to_array<float*>({ &volume.red.x, &volume.red.y, &volume.green.x, &volume.green.y, &volume.blue.x, &volume.blue.y, &volume.white_point.x, &volume.white_point.y });
    auto luminance_values = to_array<float*>({ &volume.maximum_luminance, &volume.minimum_luminance });
    for (auto* value : chromaticity_values)
        *value = AK::NaN<float>;
    for (auto* value : luminance_values)
        *value = AK::NaN<float>;
    auto is_usable = true;

    TRY(Reader::parse_master_element(streamer, "MasteringMetadata"sv, [&](u64 element_id) -> DecoderErrorOr<ElementIterationDecision> {
        auto read_value = [&](float& value) -> DecoderErrorOr<void> {
            auto value_position = streamer.position();
            auto value_or_error = streamer.read_float();
            if (value_or_error.is_error()) {
                if (value_or_error.error().category() != DecoderErrorCategory::Invalid)
                    return value_or_error.release_error();
                TRY(streamer.seek_to_position(value_position));
                TRY(streamer.read_unknown_element());
                is_usable = false;
                return {};
            }
            value = static_cast<float>(value_or_error.release_value());
            return {};
        };
        switch (element_id) {
        case PRIMARY_R_CHROMATICITY_X_ID:
            TRY(read_value(volume.red.x));
            break;
        case PRIMARY_R_CHROMATICITY_Y_ID:
            TRY(read_value(volume.red.y));
            break;
        case PRIMARY_G_CHROMATICITY_X_ID:
            TRY(read_value(volume.green.x));
            break;
        case PRIMARY_G_CHROMATICITY_Y_ID:
            TRY(read_value(volume.green.y));
            break;
        case PRIMARY_B_CHROMATICITY_X_ID:
            TRY(read_value(volume.blue.x));
            break;
        case PRIMARY_B_CHROMATICITY_Y_ID:
            TRY(read_value(volume.blue.y));
            break;
        case WHITE_POINT_CHROMATICITY_X_ID:
            TRY(read_value(volume.white_point.x));
            break;
        case WHITE_POINT_CHROMATICITY_Y_ID:
            TRY(read_value(volume.white_point.y));
            break;
        case LUMINANCE_MAX_ID:
            TRY(read_value(volume.maximum_luminance));
            break;
        case LUMINANCE_MIN_ID:
            TRY(read_value(volume.minimum_luminance));
            break;
        default:
            TRY(streamer.read_unknown_element());
        }

        return ElementIterationDecision::Continue;
    }));

    dbgln_if(MATROSKA_TRACE_DEBUG, "Read Colour's MasteringMetadata with luminance {} to {}", volume.minimum_luminance, volume.maximum_luminance);
    if (!is_usable)
        return OptionalNone {};
    // https://www.rfc-editor.org/rfc/rfc9559#section-5.1.4.1.28.31: chromaticities range from 0 to 1, and luminances are
    // at least 0.
    for (auto const* value : chromaticity_values) {
        if (!isfinite(*value) || *value < 0 || *value > 1)
            return OptionalNone {};
    }
    for (auto const* value : luminance_values) {
        if (!isfinite(*value) || *value < 0)
            return OptionalNone {};
    }
    return volume;
}

static DecoderErrorOr<Optional<u16>> read_light_level_or_skip_if_malformed(Streamer& streamer)
{
    auto value_position = streamer.position();
    auto value_or_error = streamer.read_u64();
    if (!value_or_error.is_error())
        return AK::clamp_to<u16>(value_or_error.release_value());
    if (value_or_error.error().category() != DecoderErrorCategory::Corrupted)
        return value_or_error.release_error();
    TRY(streamer.seek_to_position(value_position));
    TRY(streamer.read_unknown_element());
    return OptionalNone {};
}

static DecoderErrorOr<TrackEntry::ColorFormat> parse_video_color_information(Streamer& streamer)
{
    TrackEntry::ColorFormat color_format {};
    auto content_light_level_information = [&] -> ContentLightLevelInformation& {
        return color_format.content_light_level_information.ensure([] { return ContentLightLevelInformation {}; });
    };

    TRY(Reader::parse_master_element(streamer, "Colour"sv, [&](u64 element_id) -> DecoderErrorOr<ElementIterationDecision> {
        switch (element_id) {
        case PRIMARIES_ID:
            color_format.color_primaries = color_primaries_from_code_point(TRY(streamer.read_u64()));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read Colour's Primaries attribute: {}", color_primaries_to_string(color_format.color_primaries));
            break;
        case TRANSFER_CHARACTERISTICS_ID:
            color_format.transfer_characteristics = transfer_characteristics_from_code_point(TRY(streamer.read_u64()));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read Colour's TransferCharacteristics attribute: {}", transfer_characteristics_to_string(color_format.transfer_characteristics));
            break;
        case MATRIX_COEFFICIENTS_ID:
            color_format.matrix_coefficients = matrix_coefficients_from_code_point(TRY(streamer.read_u64()));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read Colour's MatrixCoefficients attribute: {}", matrix_coefficients_to_string(color_format.matrix_coefficients));
            break;
        case RANGE_ID:
            color_format.range = static_cast<TrackEntry::ColorRange>(TRY(streamer.read_u64()));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read Colour's Range attribute: {}", to_underlying(color_format.range));
            break;
        case BITS_PER_CHANNEL_ID:
            color_format.bits_per_channel = TRY(streamer.read_u64());
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read Colour's BitsPerChannel attribute: {}", color_format.bits_per_channel);
            break;
        case MAX_CLL_ID:
            if (auto level = TRY(read_light_level_or_skip_if_malformed(streamer)); level.has_value()) {
                content_light_level_information().maximum_content_light_level = level.value();
                dbgln_if(MATROSKA_TRACE_DEBUG, "Read Colour's MaxCLL attribute: {}", level.value());
            }
            break;
        case MAX_FALL_ID:
            if (auto level = TRY(read_light_level_or_skip_if_malformed(streamer)); level.has_value()) {
                content_light_level_information().maximum_frame_average_light_level = level.value();
                dbgln_if(MATROSKA_TRACE_DEBUG, "Read Colour's MaxFALL attribute: {}", level.value());
            }
            break;
        case MASTERING_METADATA_ID:
            color_format.mastering_display_color_volume = TRY(parse_mastering_metadata(streamer));
            break;
        default:
            TRY(streamer.read_unknown_element());
        }

        return ElementIterationDecision::Continue;
    }));

    return color_format;
}

static DecoderErrorOr<TrackEntry::VideoTrack> parse_video_track_information(Streamer& streamer)
{
    TrackEntry::VideoTrack video_track {};

    TRY(Reader::parse_master_element(streamer, "VideoTrack"sv, [&](u64 element_id) -> DecoderErrorOr<ElementIterationDecision> {
        switch (element_id) {
        case PIXEL_WIDTH_ID:
            video_track.pixel_width = TRY(streamer.read_u64());
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read VideoTrack's PixelWidth attribute: {}", video_track.pixel_width);
            break;
        case PIXEL_HEIGHT_ID:
            video_track.pixel_height = TRY(streamer.read_u64());
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read VideoTrack's PixelHeight attribute: {}", video_track.pixel_height);
            break;
        case COLOR_ENTRY_ID:
            video_track.color_format = TRY(parse_video_color_information(streamer));
            break;
        case ALPHA_MODE_ID:
            // https://www.rfc-editor.org/rfc/rfc9559#section-5.1.4.1.28.4
            // 1: The BlockAdditional element with BlockAddID of "1" contains alpha channel data.
            video_track.says_block_additions_hold_alpha = TRY(streamer.read_u64()) == 1;
            break;
        default:
            TRY(streamer.read_unknown_element());
        }

        return ElementIterationDecision::Continue;
    }));

    return video_track;
}

static DecoderErrorOr<TrackEntry::AudioTrack> parse_audio_track_information(Streamer& streamer)
{
    TrackEntry::AudioTrack audio_track {};

    TRY(Reader::parse_master_element(streamer, "AudioTrack"sv, [&](u64 element_id) -> DecoderErrorOr<ElementIterationDecision> {
        switch (element_id) {
        case CHANNELS_ID:
            audio_track.channels = TRY(streamer.read_u64());
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read AudioTrack's Channels attribute: {}", audio_track.channels);
            break;
        case SAMPLING_FREQUENCY_ID:
            audio_track.sampling_frequency = TRY(streamer.read_float());
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read AudioTrack's SamplingFrequency attribute: {}", audio_track.sampling_frequency);
            break;
        case OUTPUT_SAMPLING_FREQUENCY_ID:
            audio_track.output_sampling_frequency = TRY(streamer.read_float());
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read AudioTrack's OutputSamplingFrequency attribute: {}", *audio_track.output_sampling_frequency);
            break;
        case BIT_DEPTH_ID:
            audio_track.bit_depth = TRY(streamer.read_u64());
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read AudioTrack's BitDepth attribute: {}", audio_track.bit_depth);
            break;
        default:
            TRY(streamer.read_unknown_element());
        }

        return ElementIterationDecision::Continue;
    }));

    return audio_track;
}

static Optional<ParsedCodec> parse_codec_private_data(CodecID codec_id, ReadonlyBytes codec_private_data)
{
    auto parsed_codec_from = [](auto parameters) -> Optional<ParsedCodec> {
        if (!parameters.has_value())
            return {};
        return ParsedCodec { *parameters };
    };

    switch (codec_id) {
    case CodecID::AAC:
        return parsed_codec_from(Codecs::AAC::parse_configuration_record(codec_private_data, Codecs::AAC::MPEG4_AUDIO_OBJECT_TYPE_INDICATION));
    case CodecID::AV1:
        return parsed_codec_from(Codecs::AV1::parse_configuration_record(codec_private_data));
    case CodecID::H264:
        return parsed_codec_from(Codecs::H264::parse_configuration_record(codec_private_data));
    case CodecID::H265:
        return parsed_codec_from(Codecs::H265::parse_configuration_record(codec_private_data));
    case CodecID::VP9:
        // According to the WebM Project, VP9's CodecPrivate data uses tagged values, so all fields are optional.
        // This isn't used by FFmpeg, so we likely won't find any use out of parsing it either.
        // See: https://www.webmproject.org/docs/container/#vp9-codec-feature-metadata-codecprivate
    default:
        return {};
    }
}

DecoderErrorOr<NonnullRefPtr<TrackEntry>> Reader::parse_track_entry(Streamer& streamer)
{
    auto track_entry = DECODER_TRY_ALLOC(try_make_ref_counted<TrackEntry>());
    TRY(Reader::parse_master_element(streamer, "Track"sv, [&](u64 element_id) -> DecoderErrorOr<ElementIterationDecision> {
        switch (element_id) {
        case TRACK_NUMBER_ID:
            track_entry->set_track_number(TRY(streamer.read_u64()));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read TrackNumber attribute: {}", track_entry->track_number());
            break;
        case TRACK_UID_ID:
            track_entry->set_track_uid(TRY(streamer.read_u64()));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read TrackUID attribute: {}", track_entry->track_uid());
            break;
        case TRACK_TYPE_ID:
            track_entry->set_track_type(TrackEntry::track_type_from_element_value(TRY(streamer.read_u64())));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read TrackType attribute: {}", to_underlying(track_entry->track_type()));
            break;
        case TRACK_FLAG_DEFAULT_ID:
            track_entry->set_flag_default(TRY(streamer.read_u64()) != 0);
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read Track's FlagDefault attribute: {}", track_entry->flag_default());
            break;
        case TRACK_NAME_ID:
            track_entry->set_name(TRY(streamer.read_string()));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read Track's Name attribute: {}", track_entry->name());
            break;
        case TRACK_LANGUAGE_ID:
            track_entry->set_language(TRY(streamer.read_string()));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read Track's Language attribute: {}", track_entry->language());
            break;
        case TRACK_LANGUAGE_BCP_47_ID:
            track_entry->set_language_bcp_47(TRY(streamer.read_string()));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read Track's LanguageBCP47 attribute: {}", track_entry->language());
            break;
        case TRACK_CODEC_ID:
            track_entry->set_codec_id(TRY(streamer.read_string()));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read Track's CodecID attribute: {}", track_entry->codec_id());
            break;
        case TRACK_CODEC_PRIVATE_ID: {
            auto codec_private_size = TRY(streamer.read_variable_size_integer());
            if (codec_private_size > MAX_CODEC_CONFIGURATION_SIZE)
                return DecoderError::corrupted("Track's CodecPrivate element is too large"sv);
            auto codec_private_data = TRY(streamer.read_raw_octets(codec_private_size));
            track_entry->set_codec_private_data(move(codec_private_data));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read Track's CodecPrivateData element");
            break;
        }
        case TRACK_CODEC_DELAY_ID:
            track_entry->set_codec_delay(TRY(streamer.read_u64()));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read Track's CodecDelay attribute: {}", track_entry->codec_delay());
            break;
        case TRACK_SEEK_PRE_ROLL_ID:
            track_entry->set_seek_pre_roll(TRY(streamer.read_u64()));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read Track's SeekPreRoll attribute: {}", track_entry->seek_pre_roll());
            break;
        case TRACK_TIMESTAMP_SCALE_ID:
            track_entry->set_timestamp_scale(TRY(streamer.read_float()));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read Track's TrackTimestampScale attribute: {}", track_entry->timestamp_scale());
            break;
        case TRACK_OFFSET_ID:
            track_entry->set_timestamp_offset(TRY(streamer.read_i64()));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read Track's TrackOffset attribute: {}", track_entry->timestamp_offset());
            break;
        case TRACK_DEFAULT_DURATION_ID:
            track_entry->set_default_duration(TRY(streamer.read_u64()));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read Track's DefaultDuration attribute: {}", track_entry->default_duration());
            break;
        case TRACK_VIDEO_ID:
            track_entry->set_video_track(TRY(parse_video_track_information(streamer)));
            break;
        case TRACK_AUDIO_ID:
            track_entry->set_audio_track(TRY(parse_audio_track_information(streamer)));
            break;
        default:
            TRY(streamer.read_unknown_element());
        }

        return ElementIterationDecision::Continue;
    }));

    if (track_entry->track_type() == TrackEntry::TrackType::Complex) {
        // A mix of different other TrackType. The codec needs to define how the Matroska Player
        // should interpret such data.
        auto codec_track_type = track_type_from_codec_id(codec_id_from_matroska_track_entry(*track_entry));
        switch (codec_track_type) {
        case TrackType::Video:
            track_entry->set_track_type(TrackEntry::TrackType::Video);
            break;
        case TrackType::Audio:
            track_entry->set_track_type(TrackEntry::TrackType::Audio);
            break;
        case TrackType::Subtitles:
            track_entry->set_track_type(TrackEntry::TrackType::Subtitle);
            break;
        case TrackType::Unknown:
            break;
        }
    }

    if (auto parsed_codec = parse_codec_private_data(codec_id_from_matroska_track_entry(*track_entry), track_entry->codec_private_data()); parsed_codec.has_value())
        track_entry->set_parsed_codec(*parsed_codec);

    return track_entry;
}

DecoderErrorOr<void> Reader::parse_tracks(Streamer& streamer)
{
    auto position = TRY(find_first_top_level_element_with_id(streamer, "Tracks"sv, TRACK_ELEMENT_ID));
    if (!position.has_value())
        return DecoderError::corrupted("No Tracks element found"sv);
    TRY(streamer.seek_to_position(position.release_value()));

    if (TRY(streamer.read_element_id()) != TRACK_ELEMENT_ID)
        return DecoderError::corrupted("Unexpected Matroska element when seeking to the Tracks element"sv);

    TRY(Reader::parse_master_element(streamer, "Tracks"sv, [&](u64 element_id) -> DecoderErrorOr<ElementIterationDecision> {
        if (element_id == TRACK_ENTRY_ID) {
            auto track_entry = TRY(parse_track_entry(streamer));
            dbgln_if(MATROSKA_DEBUG, "Parsed track {}", track_entry->track_number());
            DECODER_TRY_ALLOC(m_tracks.try_set(track_entry->track_number(), track_entry));
        } else {
            TRY(streamer.read_unknown_element());
        }

        return ElementIterationDecision::Continue;
    }));

    fix_track_quirks();

    return {};
}

void Reader::fix_track_quirks()
{
    fix_ffmpeg_webm_quirk();
    synthesize_missing_aac_configurations();
}

void Reader::synthesize_missing_aac_configurations()
{
    for (auto& [track_number, track] : m_tracks) {
        if (codec_id_from_matroska_track_entry(track) != CodecID::AAC || !track->codec_private_data().is_empty())
            continue;
        auto audio_track = track->audio_track();
        if (!audio_track.has_value())
            continue;

        auto codec_id = track->codec_id();
        auto codec_id_view = codec_id.bytes_as_string_view();
        auto identifier = aac_codec_identifier(codec_id_view);
        if (!identifier.has_value())
            continue;

        Optional<u32> spectral_band_replication_sample_rate;
        if (identifier->spectral_band_replication)
            spectral_band_replication_sample_rate = AK::clamp_to<u32>(audio_track->output_sampling_frequency.value_or(audio_track->sampling_frequency * 2));

        auto configuration_record = Codecs::AAC::create_configuration_record(
            identifier->audio_object_type,
            AK::clamp_to<u32>(audio_track->sampling_frequency),
            AK::clamp_to<u8>(audio_track->channels),
            spectral_band_replication_sample_rate);
        if (configuration_record.is_error()) {
            dbgln_if(MATROSKA_DEBUG, "Could not describe track {}'s AAC stream: {}", track_number, configuration_record.error().description());
            continue;
        }
        track->set_codec_private_data(configuration_record.release_value());
    }
}

void Reader::fix_ffmpeg_webm_quirk()
{
    // In libavformat versions <= 59.30.100, blocks were not allowed to have negative timestamps. This means that
    // all blocks were shifted forward until any negative timestamps became zero.
    //
    // Additionally, the pre-skip value for Opus tracks was incorrectly scaled based on the audio sample rate when
    // it was written to the CodecDelay element.
    //
    // In order to get the correct timestamps, we must shift all tracks' timestamps back by the maximum of all the
    // tracks' codec-inherent delays, corrected based on the sample rate in the case of Opus.
    auto muxing_app = m_segment_information.muxing_app();
    auto libavformatPrefix = "Lavf"sv;

    if (muxing_app.starts_with(libavformatPrefix)) {
        auto versionString = muxing_app.substring_view(libavformatPrefix.length());
        auto split = versionString.split_view('.');

        if (split.size() < 3)
            return;

        auto is_affected_version = [&] {
            constexpr u32 final_major_version = 59;
            constexpr u32 final_minor_version = 30;
            constexpr u32 final_micro_version = 100;

            auto major_version = split[0].to_number<u32>();
            if (!major_version.has_value() || major_version.value() > final_major_version)
                return false;
            if (major_version.value() < final_major_version)
                return true;

            auto minor_version = split[1].to_number<u32>();
            if (!minor_version.has_value() || minor_version.value() > final_minor_version)
                return false;
            if (minor_version.value() < final_minor_version)
                return true;

            auto micro_version = split[2].to_number<u32>();
            return micro_version.has_value() && micro_version.value() <= final_micro_version;
        }();
        if (!is_affected_version)
            return;

        u64 max_codec_delay = 0;
        for (auto& [id, track] : m_tracks) {
            auto delay = track->codec_delay();

            if (codec_id_from_matroska_track_entry(track) == CodecID::Opus && track->audio_track().has_value()) {
                auto sampling_frequency = AK::clamp_to<u64>(track->audio_track()->sampling_frequency);
                if (sampling_frequency == 0)
                    return;
                delay = delay * 48'000 / sampling_frequency;
            }

            max_codec_delay = max(max_codec_delay, delay);
        }

        auto timestamp_scale = m_segment_information.timestamp_scale();
        max_codec_delay = ((max_codec_delay + (timestamp_scale / 2)) / timestamp_scale) * timestamp_scale;

        for (auto& [id, track] : m_tracks) {
            if (track->codec_delay() != 0)
                continue;
            track->set_codec_delay(max_codec_delay);
        }

        auto duration = m_segment_information.duration_unscaled();

        if (duration.has_value()) {
            auto max_codec_delay_in_duration_units = static_cast<double>(max_codec_delay) / static_cast<double>(m_segment_information.timestamp_scale());
            m_segment_information.set_duration_unscaled(duration.value() - max_codec_delay_in_duration_units);
        }
    }
}

DecoderErrorOr<void> Reader::for_each_track(TrackEntryCallback callback)
{
    for (auto const& track_entry : m_tracks) {
        auto decision = TRY(callback(track_entry.value));
        if (decision == IterationDecision::Break)
            break;
    }
    return {};
}

DecoderErrorOr<void> Reader::for_each_track_of_type(TrackEntry::TrackType type, TrackEntryCallback callback)
{
    return for_each_track([&](TrackEntry const& track_entry) -> DecoderErrorOr<IterationDecision> {
        if (track_entry.track_type() != type)
            return IterationDecision::Continue;
        return callback(track_entry);
    });
}

DecoderErrorOr<NonnullRefPtr<TrackEntry const>> Reader::track_for_track_number(u64 track_number) const
{
    auto optional_track_entry = m_tracks.get(track_number);
    if (!optional_track_entry.has_value())
        return DecoderError::format(DecoderErrorCategory::Invalid, "No track found with number {}", track_number);
    return *optional_track_entry.release_value();
}

DecoderErrorOr<size_t> Reader::track_count() const
{
    return m_tracks.size();
}

DecoderErrorOr<Cluster> Reader::parse_cluster_element(Streamer& streamer, u64 timestamp_scale)
{
    Optional<u64> timestamp;

    auto first_element_position = TRY(Reader::parse_master_element(streamer, "Cluster"sv, [&](u64 element_id) -> DecoderErrorOr<ElementIterationDecision> {
        switch (element_id) {
        case TIMESTAMP_ID:
            timestamp = TRY(streamer.read_u64());
            return ElementIterationDecision::BreakHere;
        default:
            TRY(streamer.read_unknown_element());
        }

        return ElementIterationDecision::Continue;
    }));

    if (!timestamp.has_value())
        return DecoderError::corrupted("Cluster was missing a timestamp"sv);
    if (first_element_position == 0)
        return DecoderError::corrupted("Cluster had no children"sv);

    dbgln_if(MATROSKA_TRACE_DEBUG, "Seeking back to position {}", first_element_position);
    TRY(streamer.seek_to_position(first_element_position));

    Cluster cluster;
    cluster.set_timestamp(AK::Duration::from_nanoseconds(AK::clamp_to<i64>(timestamp.release_value() * timestamp_scale)));
    return cluster;
}

static AK::Duration block_timestamp_to_duration(AK::Duration cluster_timestamp, u64 segment_timestamp_scale, TrackBlockContext const& context, i16 timestamp_offset)
{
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
    auto timestamp_offset_in_cluster_offset = saturating_mul(static_cast<i64>(timestamp_offset), AK::clamp_to<i64>(segment_timestamp_scale));
    if (context.timestamp_scale != 1)
        timestamp_offset_in_cluster_offset = AK::clamp_to<i64>(static_cast<double>(timestamp_offset_in_cluster_offset) * context.timestamp_scale);
    timestamp_offset_in_cluster_offset = saturating_sub(timestamp_offset_in_cluster_offset, AK::clamp_to<i64>(context.codec_delay));
    // This is only mentioned in the elements specification under TrackOffset.
    // https://www.matroska.org/technical/elements.html
    timestamp_offset_in_cluster_offset = saturating_add(timestamp_offset_in_cluster_offset, context.timestamp_offset);
    return cluster_timestamp + AK::Duration::from_nanoseconds(timestamp_offset_in_cluster_offset);
}

static void set_block_duration_to_default(Block& block, TrackBlockContext const& context)
{
    if (context.default_duration != 0)
        block.set_duration(AK::Duration::from_nanoseconds(AK::clamp_to<i64>(context.default_duration)));
}

static DecoderErrorOr<void> parse_packet_duration(Streamer& streamer, Block& block, TrackBlockContext& context)
{
    if (block.lacing() != Block::Lacing::None)
        return {};
    if (!context.packet_duration_parser.parses_durations())
        return {};

    block.set_duration(TRY(context.packet_duration_parser.parse_duration(streamer.cursor(), block.data_size())));
    return {};
}

DecoderErrorOr<Block> Reader::parse_simple_block(Streamer& streamer, AK::Duration cluster_timestamp, u64 segment_timestamp_scale, TrackBlockContexts& contexts)
{
    Block block;

    auto content_size = TRY(streamer.read_variable_size_integer());
    Checked<size_t> checked_content_end = streamer.position();
    checked_content_end += content_size;
    if (checked_content_end.has_overflow())
        return DecoderError::corrupted("SimpleBlock extends past the representable size"sv);
    auto content_end = checked_content_end.value();

    block.set_track_number(TRY(streamer.read_variable_size_integer()));

    auto timestamp_offset = TRY(streamer.read_i16());

    auto flags = TRY(streamer.read_octet());
    block.set_only_keyframes((flags & (1u << 7u)) != 0);
    block.set_invisible((flags & (1u << 3u)) != 0);
    block.set_lacing(static_cast<Block::Lacing>((flags & 0b110u) >> 1u));
    block.set_discardable((flags & 1u) != 0);

    auto data_position = streamer.position();
    if (content_end < data_position)
        return DecoderError::corrupted("SimpleBlock is smaller than its header"sv);
    auto data_size = content_end - data_position;
    block.set_data(data_position, data_size);

    TRY(streamer.read_and_discard_octets(data_size));

    auto maybe_context = contexts.find(block.track_number());
    if (maybe_context != contexts.end()) {
        auto& context = maybe_context->value;
        block.set_timestamp(block_timestamp_to_duration(cluster_timestamp, segment_timestamp_scale, context, timestamp_offset));

        if (context.packet_duration_parser.parses_durations()) {
            TRY(streamer.seek_to_position(data_position));
            TRY(parse_packet_duration(streamer, block, context));
            TRY(streamer.seek_to_position(content_end));
        }

        set_block_duration_to_default(block, context);
    }

    return block;
}

// https://www.matroska.org/technical/codec_specs.html#block-addition-mappings
// An ITU-T T.35 message, which is how WebM carries HDR10+ for VP9.
static constexpr u64 ITU_T_T35_BLOCK_ADD_ID = 4;
// https://www.matroska.org/technical/codec_specs.html#codec-blockadditions
// A BlockAddID of 1 means the data in the BlockAdditional element are tied to the codec.
static constexpr u64 CODEC_DEFINED_BLOCK_ADD_ID = 1;

static DecoderErrorOr<void> parse_block_additions(Streamer& streamer, Block& block)
{
    TRY(Reader::parse_master_element(streamer, "BlockAdditions"sv, [&](u64 element_id) -> DecoderErrorOr<ElementIterationDecision> {
        if (element_id != BLOCK_MORE_ID) {
            TRY(streamer.read_unknown_element());
            return ElementIterationDecision::Continue;
        }

        // https://www.matroska.org/technical/elements.html
        // BlockAddID: default 1
        u64 block_add_id = CODEC_DEFINED_BLOCK_ADD_ID;
        Optional<FixedArray<u8>> block_additional;
        Optional<Block::DataExtent> block_additional_extent;
        TRY(Reader::parse_master_element(streamer, "BlockMore"sv, [&](u64 block_more_element_id) -> DecoderErrorOr<ElementIterationDecision> {
            switch (block_more_element_id) {
            case BLOCK_ADD_ID_ID:
                block_add_id = TRY(streamer.read_u64());
                break;
            case BLOCK_ADDITIONAL_ID: {
                auto size = TRY(streamer.read_variable_size_integer());
                block_additional_extent = Block::DataExtent { streamer.position(), size };
                // An addition too large to be HDR10+ is skipped rather than read, whatever its BlockAddID.
                if (size > Codecs::HDR10_PLUS_MAXIMUM_T35_MESSAGE_SIZE) {
                    block_additional.clear();
                    Checked<size_t> end = streamer.position();
                    end += size;
                    if (end.has_overflow())
                        return DecoderError::corrupted("BlockAdditional extends past the representable size"sv);
                    TRY(streamer.seek_to_position(end.value()));
                    break;
                }
                block_additional = TRY(streamer.read_raw_octets(size));
                break;
            }
            default:
                TRY(streamer.read_unknown_element());
                break;
            }
            return ElementIterationDecision::Continue;
        }));

        if (block_add_id == CODEC_DEFINED_BLOCK_ADD_ID && block_additional_extent.has_value())
            block.set_alpha_extent(block_additional_extent);
        if (block_add_id == ITU_T_T35_BLOCK_ADD_ID && block_additional.has_value()) {
            if (auto luminance = Codecs::hdr10_plus_maximum_scene_luminance(block_additional->span()); luminance.has_value())
                block.set_maximum_scene_luminance(luminance);
        }
        return ElementIterationDecision::Continue;
    }));
    return {};
}

static DecoderErrorOr<void> parse_or_skip_block_additions(Streamer& streamer, Block& block)
{
    auto additions_position = streamer.position();
    auto result = parse_block_additions(streamer, block);
    if (!result.is_error() || first_is_one_of(result.error().category(), DecoderErrorCategory::EndOfStream, DecoderErrorCategory::Aborted))
        return result;

    // Malformed additions are skipped as an unrecognized element would be, rather than failing the block they accompany.
    block.set_maximum_scene_luminance({});
    block.set_alpha_extent({});
    TRY(streamer.seek_to_position(additions_position));
    return streamer.read_unknown_element();
}

DecoderErrorOr<Optional<FixedArray<u8>>> Reader::read_alpha_of_block(Streamer& streamer, Block const& block)
{
    auto extent = block.alpha_extent();
    if (!extent.has_value() || extent.value().size == 0)
        return OptionalNone {};
    TRY(streamer.seek_to_position(extent.value().position));
    return TRY(streamer.read_raw_octets(extent.value().size));
}

DecoderErrorOr<Block> Reader::parse_block_group(Streamer& streamer, AK::Duration cluster_timestamp, u64 segment_timestamp_scale, TrackBlockContexts& contexts)
{
    Block block;
    i16 timestamp_offset = 0;
    Optional<u64> raw_block_duration;

    auto parsed_a_block = false;
    auto has_reference_block = false;
    TRY(Reader::parse_master_element(streamer, "BlockGroup"sv, [&](u64 element_id) -> DecoderErrorOr<ElementIterationDecision> {
        switch (element_id) {
        case BLOCK_ID: {
            if (parsed_a_block)
                return DecoderError::with_description(DecoderErrorCategory::Corrupted, "Block group contained multiple blocks"sv);

            auto content_size = TRY(streamer.read_variable_size_integer());
            Checked<size_t> checked_content_end = streamer.position();
            checked_content_end += content_size;
            if (checked_content_end.has_overflow())
                return DecoderError::corrupted("Block extends past the representable size"sv);
            auto content_end = checked_content_end.value();

            block.set_track_number(TRY(streamer.read_variable_size_integer()));
            timestamp_offset = TRY(streamer.read_i16());

            auto flags = TRY(streamer.read_octet());
            block.set_invisible((flags & (1u << 3)) != 0);
            block.set_lacing(static_cast<Block::Lacing>((flags & 0b110) >> 1u));

            auto data_position = streamer.position();
            if (content_end < data_position)
                return DecoderError::corrupted("Block is smaller than its header"sv);
            auto data_size = content_end - data_position;
            block.set_data(data_position, data_size);

            TRY(streamer.read_and_discard_octets(data_size));
            parsed_a_block = true;
            break;
        }
        case BLOCK_DURATION_ID: {
            raw_block_duration = TRY(streamer.read_u64());
            break;
        }
        case REFERENCE_BLOCK_ID: {
            has_reference_block = true;
            TRY(streamer.read_unknown_element());
            break;
        }
        case BLOCK_ADDITIONS_ID: {
            TRY(parse_or_skip_block_additions(streamer, block));
            break;
        }
        default:
            TRY(streamer.read_unknown_element());
            break;
        }

        return ElementIterationDecision::Continue;
    }));

    // https://www.matroska.org/technical/elements.html
    // If the BlockGroup doesn't have a ReferenceBlock element, then the Block it contains can be decoded without using
    // any other Block data.
    block.set_only_keyframes(!has_reference_block);

    auto maybe_context = contexts.find(block.track_number());
    if (maybe_context != contexts.end()) {
        auto& context = maybe_context->value;
        block.set_timestamp(block_timestamp_to_duration(cluster_timestamp, segment_timestamp_scale, context, timestamp_offset));

        // A stated duration takes precedence, but the parser must still see every packet.
        if (context.packet_duration_parser.parses_durations()) {
            auto position_after_block_group = streamer.position();
            TRY(streamer.seek_to_position(block.data_position()));
            TRY(parse_packet_duration(streamer, block, context));
            TRY(streamer.seek_to_position(position_after_block_group));
        }

        if (raw_block_duration.has_value()) {
            auto duration_nanoseconds = saturating_mul(AK::clamp_to<i64>(*raw_block_duration), AK::clamp_to<i64>(segment_timestamp_scale));
            if (context.timestamp_scale != 1)
                duration_nanoseconds = AK::clamp_to<i64>(static_cast<double>(duration_nanoseconds) * context.timestamp_scale);
            block.set_duration(AK::Duration::from_nanoseconds(duration_nanoseconds));
        } else {
            set_block_duration_to_default(block, context);
        }
    }

    return block;
}

DecoderErrorOr<SampleIterator> Reader::create_sample_iterator(NonnullRefPtr<MediaStreamCursor> const& cursor, Optional<u64> track_number) const
{
    return create_sample_iterator_at_byte_position(cursor, 0, track_number);
}

DecoderErrorOr<SampleIterator> Reader::create_sample_iterator_at_byte_position(NonnullRefPtr<MediaStreamCursor> const& cursor, size_t position, Optional<u64> track_number) const
{
    Optional<size_t> cluster_position;

    if (m_first_cluster_position >= position) {
        cluster_position = m_first_cluster_position;
    } else {
        for (auto const& [track_number_with_cues, cue_points] : m_cues) {
            if (track_number.has_value() && track_number != track_number_with_cues)
                continue;
            for (auto const& cue_point : cue_points) {
                auto cue_cluster_position = m_segment_contents_position + cue_point.position.cluster_position();
                if (cue_cluster_position < position)
                    continue;
                if (!cluster_position.has_value() || cue_cluster_position < cluster_position.value())
                    cluster_position = cue_cluster_position;
            }
        }
    }

    if (!cluster_position.has_value())
        return DecoderError::format(DecoderErrorCategory::EndOfStream, "Could not find a Cluster element after {}", position);

    dbgln_if(MATROSKA_DEBUG, "Creating sample iterator starting at {} relative to segment at {}", cluster_position, m_segment_contents_position);
    TrackBlockContexts track_contexts;
    if (track_number.has_value()) {
        auto track = TRY(track_for_track_number(track_number.value()));
        track_contexts.set(track_number.value(), TrackBlockContext::from_track_entry(*track));
    } else {
        for (auto const& [number, track_entry] : m_tracks)
            track_contexts.set(number, TrackBlockContext::from_track_entry(*track_entry));
    }
    return SampleIterator(cursor, track_number, move(track_contexts), m_segment_information.timestamp_scale(), m_segment_contents_position, cluster_position.value());
}

static DecoderErrorOr<CueTrackPosition> parse_cue_track_position(Streamer& streamer)
{
    CueTrackPosition track_position;

    bool had_cluster_position = false;

    TRY(Reader::parse_master_element(streamer, "CueTrackPositions"sv, [&](u64 element_id) -> DecoderErrorOr<ElementIterationDecision> {
        switch (element_id) {
        case CUE_TRACK_ID:
            track_position.set_track_number(TRY(streamer.read_u64()));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read CueTrackPositions track number {}", track_position.track_number());
            break;
        case CUE_CLUSTER_POSITION_ID:
            track_position.set_cluster_position(TRY(streamer.read_u64()));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read CueTrackPositions cluster position {}", track_position.cluster_position());
            had_cluster_position = true;
            break;
        case CUE_RELATIVE_POSITION_ID:
            track_position.set_block_offset(TRY(streamer.read_u64()));
            dbgln_if(MATROSKA_TRACE_DEBUG, "Read CueTrackPositions relative position {}", track_position.block_offset());
            break;
        case CUE_CODEC_STATE_ID:
            // Mandatory in spec, but not present in files? 0 means use TrackEntry's codec state.
            // FIXME: Do something with this value.
            dbgln_if(MATROSKA_DEBUG, "Found CodecState, skipping");
            TRY(streamer.read_unknown_element());
            break;
        case CUE_REFERENCE_ID:
            return DecoderError::not_implemented();
        default:
            TRY(streamer.read_unknown_element());
            break;
        }

        return ElementIterationDecision::Continue;
    }));

    if (track_position.track_number() == 0)
        return DecoderError::corrupted("Track number was not present or 0"sv);

    if (!had_cluster_position)
        return DecoderError::corrupted("Cluster was missing the cluster position"sv);

    return track_position;
}

static DecoderErrorOr<CuePoint> parse_cue_point(Streamer& streamer, u64 timestamp_scale, OrderedHashMap<u64, NonnullRefPtr<TrackEntry>> const& tracks)
{
    CuePoint cue_point;
    bool had_track_positions = false;

    TRY(Reader::parse_master_element(streamer, "CuePoint"sv, [&](u64 element_id) -> DecoderErrorOr<ElementIterationDecision> {
        switch (element_id) {
        case CUE_TIME_ID: {
            // On https://www.matroska.org/technical/elements.html, spec says of the CueTime element:
            // > Absolute timestamp of the seek point, expressed in Matroska Ticks -- ie in nanoseconds; see timestamp-ticks.
            // Matroska Ticks are specified in https://www.matroska.org/technical/notes.html:
            // > For such elements, the timestamp value is stored directly in nanoseconds.
            // However, my test files appear to use Segment Ticks, which uses the segment's timestamp scale, and Mozilla's nestegg parser agrees:
            // https://github.com/mozilla/nestegg/tree/ec6adfbbf979678e3058cc4695257366f39e290b/src/nestegg.c#L1941
            // https://github.com/mozilla/nestegg/tree/ec6adfbbf979678e3058cc4695257366f39e290b/src/nestegg.c#L2411-L2416
            // https://github.com/mozilla/nestegg/tree/ec6adfbbf979678e3058cc4695257366f39e290b/src/nestegg.c#L1383-L1392
            // Other fields that specify Matroska Ticks may also use Segment Ticks instead, who knows :^(
            auto timestamp = AK::Duration::from_nanoseconds(static_cast<i64>(TRY(streamer.read_u64()) * timestamp_scale));
            cue_point.set_timestamp(timestamp);
            dbgln_if(MATROSKA_DEBUG, "Read CuePoint timestamp {}ms", cue_point.timestamp().to_milliseconds());
            break;
        }
        case CUE_TRACK_POSITIONS_ID: {
            auto track_position = TRY(parse_cue_track_position(streamer));
            had_track_positions = true;
            if (!tracks.contains(track_position.track_number()))
                break;
            DECODER_TRY_ALLOC(cue_point.track_positions().try_set(track_position.track_number(), track_position));
            break;
        }
        default:
            TRY(streamer.read_unknown_element());
            break;
        }

        return ElementIterationDecision::Continue;
    }));

    if (cue_point.timestamp().is_negative())
        return DecoderError::corrupted("CuePoint was missing a timestamp"sv);

    if (!had_track_positions)
        return DecoderError::corrupted("CuePoint was missing track positions"sv);

    return cue_point;
}

DecoderErrorOr<void> Reader::parse_cues(Streamer& streamer)
{
    VERIFY(m_cues.is_empty());

    auto position = TRY(find_first_top_level_element_with_id(streamer, "Cues"sv, CUES_ID));
    if (!position.has_value())
        return {};
    TRY(streamer.seek_to_position(position.release_value()));
    if (TRY(streamer.read_element_id()) != CUES_ID) {
        dbgln("Unexpected Matroska element when seeking to the Cues element, skipping parsing.");
        return {};
    }

    TRY(Reader::parse_master_element(streamer, "Cues"sv, [&](u64 element_id) -> DecoderErrorOr<ElementIterationDecision> {
        switch (element_id) {
        case CUE_POINT_ID: {
            auto cue_point = TRY(parse_cue_point(streamer, m_segment_information.timestamp_scale(), m_tracks));

            // FIXME: Verify that these are already in order of timestamp. If they are not, return a corrupted error for now,
            //        but if it turns out that Matroska files with out-of-order cue points are valid, sort them instead.

            for (auto const& [track_id, track_position] : cue_point.track_positions()) {
                auto& cue_points_for_track = m_cues.ensure(track_id);
                cue_points_for_track.append({ cue_point.timestamp(), track_position });
            }
            break;
        }
        default:
            return DecoderError::format(DecoderErrorCategory::Corrupted, "Unknown Cues child ID {:#010x}", element_id);
        }

        return ElementIterationDecision::Continue;
    }));

    return {};
}

size_t Reader::find_cue_point_index_at_or_before(Vector<TrackCuePoint> const& cue_points, Optional<AK::Duration> total_duration, AK::Duration target)
{
    VERIFY(!cue_points.is_empty());

    // Take a guess at where in the cues the target will be and correct from there.
    size_t index = 0;
    if (total_duration.has_value() && total_duration->to_nanoseconds() > 0)
        index = clamp(((target.to_nanoseconds() * cue_points.size()) / total_duration->to_nanoseconds()), 0, cue_points.size() - 1);
    dbgln_if(MATROSKA_DEBUG, "Finding Matroska cue points for timestamp {}ms starting from cue at {}ms", target.to_milliseconds(), cue_points[index].timestamp.to_milliseconds());

    if (cue_points[index].timestamp > target) {
        while (index > 0 && cue_points[index].timestamp > target) {
            --index;
            dbgln_if(MATROSKA_DEBUG, "Checking previous cue point {}ms", cue_points[index].timestamp.to_milliseconds());
        }
        if (cue_points[index].timestamp > target)
            return 0;
        return index;
    }

    while (index + 1 < cue_points.size()) {
        auto const& next_cue_point = cue_points[index + 1];
        dbgln_if(MATROSKA_DEBUG, "Checking future cue point {}ms", next_cue_point.timestamp.to_milliseconds());
        if (next_cue_point.timestamp > target)
            break;
        ++index;
    }
    return index;
}

DecoderErrorOr<void> Reader::seek_to_cue_for_timestamp(SampleIterator& iterator, AK::Duration const& timestamp, Vector<TrackCuePoint> const& cue_points, CuePointTarget target) const
{
    auto index = find_cue_point_index_at_or_before(cue_points, m_segment_information.duration(), timestamp);
    TRY(iterator.seek_to_cue_point(cue_points[index], target));
    return {};
}

static DecoderErrorOr<Optional<SampleIterator>> search_clusters_for_keyframe_before_timestamp(SampleIterator iterator, AK::Duration const& timestamp)
{
#if MATROSKA_DEBUG
    size_t inter_frames_count;
#endif
    Optional<SampleIterator> last_keyframe;

    while (true) {
        SampleIterator rewind_iterator = iterator;
        auto block_result = iterator.next_block();
        if (block_result.is_error()) {
            if (block_result.error().category() == DecoderErrorCategory::EndOfStream)
                break;
            return block_result.release_error();
        }

        auto block = block_result.release_value();
        if (block.timestamp().value() > timestamp)
            break;

        if (block.only_keyframes()) {
            last_keyframe = move(rewind_iterator);
#if MATROSKA_DEBUG
            inter_frames_count = 0;
#endif
        }

#if MATROSKA_DEBUG
        inter_frames_count++;
#endif
    }

#if MATROSKA_DEBUG
    dbgln("Seeked to a keyframe with {} inter frames to skip", inter_frames_count);
#endif
    return last_keyframe;
}

DecoderErrorOr<SampleIterator> Reader::seek_to_random_access_point(SampleIterator iterator, AK::Duration timestamp) const
{
    VERIFY(iterator.m_track_number.has_value());
    auto track_number = iterator.m_track_number.value();
    auto seek_pre_roll = iterator.m_track_block_contexts.get(track_number)->seek_pre_roll;
    timestamp -= AK::Duration::from_nanoseconds(AK::clamp_to<i64>(seek_pre_roll));

    auto cue_points = cue_points_for_track(track_number);
    auto seek_target = CuePointTarget::Block;

    // If no cues are present for the track, use the first track's cues.
    if (!cue_points.has_value() && !m_cues.is_empty()) {
        auto first_track_number = m_tracks.begin()->key;
        cue_points = m_cues.get(first_track_number);
        seek_target = CuePointTarget::Cluster;
    }

    if (cue_points.has_value()) {
        TRY(seek_to_cue_for_timestamp(iterator, timestamp, cue_points.value(), seek_target));
        VERIFY(iterator.last_timestamp().has_value());
    }

    if (iterator.last_timestamp().has_value() && timestamp >= iterator.last_timestamp().value()) {
        auto keyframe = TRY(search_clusters_for_keyframe_before_timestamp(iterator, timestamp));
        if (keyframe.has_value())
            return keyframe.release_value();
    }

    // If the timestamp is before the iterator's current position, or no keyframe lies between that position and the
    // timestamp, then the keyframe is behind us, so we need to start from the beginning of the Segment.
    if (timestamp > AK::Duration::zero())
        warnln("Seeking track {} to {}s required restarting the sample iterator from the start, streaming may be broken for this file.", timestamp, iterator.m_track_number);
    iterator = TRY(create_sample_iterator(iterator.m_stream_cursor, iterator.m_track_number));
    auto keyframe = TRY(search_clusters_for_keyframe_before_timestamp(iterator, timestamp));
    // The first block is the random access point even if it isn't marked as a keyframe.
    return keyframe.value_or(move(iterator));
}

Optional<Vector<TrackCuePoint> const&> Reader::cue_points_for_track(u64 track_number) const
{
    return m_cues.get(track_number);
}

AK::Duration Reader::earliest_possible_position(NonnullRefPtr<MediaStreamCursor> const& cursor) const
{
    HashTable<u64> tracks_without_blocks;
    for (auto const& [track_number, track] : m_tracks) {
        if (first_is_one_of(track->track_type(), TrackEntry::TrackType::Video, TrackEntry::TrackType::Audio))
            tracks_without_blocks.set(track_number);
    }

    auto iterator_or_error = create_sample_iterator(cursor);
    if (iterator_or_error.is_error())
        return AK::Duration::zero();
    auto iterator = iterator_or_error.release_value();

    Optional<AK::Duration> earliest;
    while (!tracks_without_blocks.is_empty()) {
        auto block_or_error = iterator.next_block();
        if (block_or_error.is_error())
            break;

        auto const& block = block_or_error.value();
        if (!block.timestamp().has_value() || !tracks_without_blocks.remove(block.track_number()))
            continue;
        earliest = min(earliest.value_or(AK::Duration::max()), block.timestamp().value());
    }

    return max(earliest.value_or(AK::Duration::zero()), AK::Duration::zero());
}

Vector<BufferedRangesScan> Reader::buffered_time_ranges_by_track(NonnullRefPtr<MediaStreamCursor> const& cursor, Vector<MediaStream::ByteRange> const& byte_ranges) const
{
    auto create_iterator = [&](size_t position) -> Optional<SampleIterator> {
        auto iterator = create_sample_iterator_at_byte_position(cursor, position);
        if (iterator.is_error())
            return {};
        return iterator.release_value();
    };

    size_t cached_range_index = 0;
    size_t byte_range_index = 0;
    while (byte_range_index < byte_ranges.size()) {
        auto cached_range = m_buffered_ranges.get(cached_range_index);
        auto const& byte_range = byte_ranges[byte_range_index];
        VERIFY(byte_range.start < byte_range.end);

        auto previous_byte_range = byte_ranges.get(byte_range_index - 1);
        if (previous_byte_range.has_value())
            VERIFY(previous_byte_range->end < byte_range.start);

        // If the current byte range precedes the current cached range, insert a new one for that byte range.
        // Restart the loop with the same cached range.
        if (!cached_range.has_value() || byte_range.start < cached_range->start) {
            auto new_cached_range = BufferedRange {
                .start = byte_range.start,
                .end = byte_range.end,
                .iterator = create_iterator(byte_range.start),
                .track_intervals = {},
            };
            m_buffered_ranges.insert(cached_range_index, move(new_cached_range));
            cached_range_index++;
            byte_range_index++;
            continue;
        }

        VERIFY(cached_range.has_value());

        // If the current range's start matches, just update the end and advance. If it shrunk, clear the scan.
        if (byte_range.start == cached_range->start) {
            if (byte_range.end >= cached_range->end) {
                cached_range->end = byte_range.end;
            } else {
                *cached_range = {
                    .start = byte_range.start,
                    .end = byte_range.end,
                    .iterator = create_iterator(byte_range.start),
                    .track_intervals = {},
                };
            }
            cached_range_index++;
            byte_range_index++;
            continue;
        }

        auto previous_cached_range = m_buffered_ranges.get(cached_range_index - 1);
        if (previous_cached_range.has_value()) {
            VERIFY(previous_cached_range->start < cached_range->start);

            // If the current cached range is entirely encompassed by the previous one, then remove that range. We'll
            // need to rescan its contents.
            if (previous_cached_range->end >= cached_range->end) {
                m_buffered_ranges.remove(cached_range_index);
                continue;
            }
        }

        // The range has shifted forward. We'll need to re-read from the new start position.
        auto new_iterator = create_iterator(byte_range.start);

        // If the cached range's last read is still contained in the new byte range, we can keep using its end time.
        // Just grab the first frame at the new byte range's start and update the cached range's start from it.
        auto& cached_iterator = cached_range->iterator;
        if (cached_iterator.has_value() && new_iterator.has_value()) {
            auto last_cached_position = cached_iterator->position();
            if (byte_range.start <= last_cached_position && last_cached_position <= byte_range.end) {
                auto first_block = new_iterator->next_block();

                if (!first_block.is_error() && first_block.value().timestamp().has_value()) {
                    cached_range->start = byte_range.start;
                    cached_range->end = byte_range.end;
                    // The evicted front may have carried any track's earliest blocks; the first
                    // block remaining is the earliest coverage still claimable for every track.
                    auto new_time_start = first_block.value().timestamp().value();
                    for (auto& [track_number, interval] : cached_range->track_intervals)
                        interval.start = max(interval.start, new_time_start);
                    cached_range_index++;
                    byte_range_index++;
                    continue;
                }
            }
        }

        // Otherwise, we have to reset everything for this range.
        *cached_range = {
            .start = byte_range.start,
            .end = byte_range.end,
            .iterator = move(new_iterator),
            .track_intervals = {},
        };
        cached_range_index++;
        byte_range_index++;
    }

    // Remove any leftover ranges. We should be left with only the exact ranges provided to us.
    m_buffered_ranges.remove(cached_range_index, m_buffered_ranges.size() - cached_range_index);

    // All previously known buffered ranges are now matched up or discarded. Iterate the blocks to update each
    // track's interval end times.
    VERIFY(m_buffered_ranges.size() == byte_ranges.size());

    for (size_t i = 0; i < byte_ranges.size(); i++) {
        auto& cached_range = m_buffered_ranges[i];
        auto const& byte_range = byte_ranges[i];
        VERIFY(cached_range.start == byte_range.start);
        VERIFY(cached_range.end == byte_range.end);

        if (cached_range.iterator.has_value() && cached_range.iterator->position() < cached_range.end) {
            auto& iterator = cached_range.iterator;

            while (iterator->position() < byte_range.end) {
                auto iterator_before_block = iterator.value();
                auto block_or_error = iterator->next_block();
                if (block_or_error.is_error())
                    break;
                if (iterator->position() > byte_range.end) {
                    iterator = move(iterator_before_block);
                    break;
                }
                auto block = block_or_error.release_value();
                if (block.timestamp().has_value()) {
                    auto block_end = block.timestamp().value() + block.duration().value_or(AK::Duration::zero());
                    auto& interval = cached_range.track_intervals.ensure(block.track_number(), [&] {
                        return TimeRanges::Range { block.timestamp().value(), block_end };
                    });
                    interval.end = max(interval.end, block_end);
                }
            }
        }
    }

    // Produce a scan for each video and audio track in the file, even those without any samples.
    Vector<BufferedRangesScan> scans;
    for (auto const& [track_number, track] : m_tracks) {
        if (track->track_type() != TrackEntry::TrackType::Video && track->track_type() != TrackEntry::TrackType::Audio)
            continue;

        BufferedRangesScan scan;
        scan.track_identifier = track_number;
        for (auto const& cached_range : m_buffered_ranges) {
            auto interval = cached_range.track_intervals.get(track_number);
            if (!interval.has_value())
                continue;
            // Data from the first cluster onward is playable from the start of the timeline.
            auto start = max(AK::Duration::zero(), interval.value().start);
            if (cached_range.start <= m_first_cluster_position)
                start = AK::Duration::zero();
            scan.time_ranges.add_range(start, interval.value().end);
        }
        scan.last_byte_range_has_samples = !m_buffered_ranges.is_empty() && m_buffered_ranges.last().track_intervals.contains(track_number);
        scans.append(move(scan));
    }
    return scans;
}

}
