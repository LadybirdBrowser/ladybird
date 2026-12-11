/*
 * Copyright (c) 2023-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/GenericShorthands.h>
#include <AK/Math.h>
#include <AK/ScopeGuard.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/Timer.h>
#include <LibMedia/Containers/Matroska/ElementIDs.h>
#include <LibMedia/Containers/Matroska/MatroskaDemuxer.h>
#include <LibMedia/IncrementallyPopulatedStream.h>
#include <LibMedia/ReadonlyBytesCursor.h>
#include <LibMediaCodecs/Codecs/HDR10Plus.h>
#include <LibMediaCodecs/Limits.h>
#include <LibTest/TestCase.h>

#include <LibMedia/Containers/Matroska/Reader.h>

#include "TestMediaCommon.h"

namespace {

Media::Matroska::Streamer streamer_from_bytes(ReadonlyBytes bytes)
{
    return Media::Matroska::Streamer(make_ref_counted<Media::ReadonlyBytesCursor>(bytes));
}

void append_ebml_id(ByteBuffer& data, u32 id)
{
    bool saw_non_zero_byte = false;
    for (int shift = 24; shift >= 0; shift -= 8) {
        auto byte = static_cast<u8>(id >> shift);
        if (byte != 0)
            saw_non_zero_byte = true;
        if (saw_non_zero_byte)
            data.append(byte);
    }
}

void append_big_endian_uint(ByteBuffer& data, u64 value, size_t value_byte_width)
{
    VERIFY(value_byte_width <= sizeof(value));
    for (auto shift = static_cast<int>((value_byte_width - 1) * 8); shift >= 0; shift -= 8)
        data.append(static_cast<u8>(value >> shift));
}

void patch_big_endian_uint(ByteBuffer& data, size_t offset, u64 value, size_t value_byte_width)
{
    VERIFY(offset + value_byte_width <= data.size());
    for (size_t i = 0; i < value_byte_width; ++i)
        data[offset + i] = static_cast<u8>(value >> ((value_byte_width - i - 1) * 8));
}

void append_ebml_size(ByteBuffer& data, u64 element_data_size, size_t vint_byte_width = 1)
{
    VERIFY(vint_byte_width >= 1);
    VERIFY(vint_byte_width <= 8);
    VERIFY(element_data_size < (1ull << (vint_byte_width * 7)));

    auto size_payload_offset = data.size();
    append_big_endian_uint(data, element_data_size, vint_byte_width);
    data[size_payload_offset] |= 1u << (8 - vint_byte_width);
}

void patch_ebml_size(ByteBuffer& data, size_t offset, u64 element_data_size, size_t vint_byte_width)
{
    VERIFY(vint_byte_width >= 1);
    VERIFY(vint_byte_width <= 8);
    VERIFY(offset + vint_byte_width <= data.size());
    VERIFY(element_data_size < (1ull << (vint_byte_width * 7)));

    patch_big_endian_uint(data, offset, element_data_size, vint_byte_width);
    data[offset] |= 1u << (8 - vint_byte_width);
}

struct EBMLMaster {
    size_t size_offset { 0 };
    size_t payload_start { 0 };
};

EBMLMaster begin_ebml_master(ByteBuffer& data, u32 id)
{
    append_ebml_id(data, id);
    auto size_offset = data.size();
    append_ebml_size(data, 0, 8);
    return { size_offset, data.size() };
}

void finish_ebml_master(ByteBuffer& data, EBMLMaster master)
{
    patch_ebml_size(data, master.size_offset, data.size() - master.payload_start, 8);
}

size_t append_ebml_uint(ByteBuffer& data, u32 id, u64 value, size_t value_byte_width = 0)
{
    append_ebml_id(data, id);
    if (value_byte_width == 0) {
        value_byte_width = 1;
        while (value_byte_width < sizeof(value) && value >= (1ull << (value_byte_width * 8)))
            ++value_byte_width;
    }
    append_ebml_size(data, value_byte_width);
    auto payload_position = data.size();
    append_big_endian_uint(data, value, value_byte_width);
    return payload_position;
}

void append_ebml_float(ByteBuffer& data, u32 id, double value)
{
    append_ebml_id(data, id);
    append_ebml_size(data, sizeof(value));
    append_big_endian_uint(data, bit_cast<u64>(value), sizeof(value));
}

void append_ebml_string(ByteBuffer& data, u32 id, StringView value)
{
    append_ebml_id(data, id);
    append_ebml_size(data, value.length());
    data.append(value.bytes());
}

void append_empty_ebml_master(ByteBuffer& data, u32 id)
{
    auto master = begin_ebml_master(data, id);
    finish_ebml_master(data, master);
}

size_t append_seek_head(ByteBuffer& data, u32 target_id)
{
    auto seek_head = begin_ebml_master(data, Media::Matroska::SEEK_HEAD_ELEMENT_ID);
    auto seek = begin_ebml_master(data, Media::Matroska::SEEK_ELEMENT_ID);
    append_ebml_uint(data, Media::Matroska::SEEK_ID_ELEMENT_ID, target_id, 4);
    auto seek_position_payload_offset = append_ebml_uint(data, Media::Matroska::SEEK_POSITION_ELEMENT_ID, 0, 8);
    finish_ebml_master(data, seek);
    finish_ebml_master(data, seek_head);
    return seek_position_payload_offset;
}

void append_ebml_binary(ByteBuffer& data, u32 id, ReadonlyBytes value)
{
    append_ebml_id(data, id);
    append_ebml_size(data, value.size());
    MUST(data.try_append(value));
}

// An AV1 configuration record whose sequence header describes BT.2020 with the SMPTE 2084 transfer function.
constexpr Array<u8, 21> BT2020_PQ_AV1_CONFIGURATION_RECORD {
    0x81, 0x08, 0x0c, 0x00,
    0x0a, 0x0f, 0x00, 0x00, 0x00, 0x43, 0xfc, 0x1d, 0xfc, 0x10, 0xdd, 0xc2, 0x79, 0x90, 0x91, 0x00, 0x90
};

enum class WithColorElement : u8 {
    No,
    Yes,
    WithOnlyHighDynamicRangeMetadata,
    WithInfiniteMasteringLuminance,
    WithTwoByteMasteringLuminance,
    WithOnlyMasteringLuminances,
    WithOutOfRangeMasteringChromaticity,
    WithNineByteMaximumContentLightLevel,
    WithCodePointsWiderThanAByte,
};

ByteBuffer make_matroska_with_av1_track(WithColorElement with_color_element, Function<void(ByteBuffer&)> const& append_cluster_contents = {}, u64 timestamp_scale = 1'000'000, Optional<double> duration = {})
{
    ByteBuffer data;
    auto ebml_header = begin_ebml_master(data, Media::Matroska::EBML_MASTER_ELEMENT_ID);
    append_ebml_string(data, Media::Matroska::DOCTYPE_ELEMENT_ID, "webm"sv);
    append_ebml_uint(data, Media::Matroska::DOCTYPE_VERSION_ELEMENT_ID, 4);
    finish_ebml_master(data, ebml_header);

    auto segment = begin_ebml_master(data, Media::Matroska::SEGMENT_ELEMENT_ID);
    auto info = begin_ebml_master(data, Media::Matroska::SEGMENT_INFORMATION_ELEMENT_ID);
    append_ebml_uint(data, Media::Matroska::TIMESTAMP_SCALE_ID, timestamp_scale);
    if (duration.has_value())
        append_ebml_float(data, Media::Matroska::DURATION_ID, duration.value());
    finish_ebml_master(data, info);

    auto tracks = begin_ebml_master(data, Media::Matroska::TRACK_ELEMENT_ID);
    auto track_entry = begin_ebml_master(data, Media::Matroska::TRACK_ENTRY_ID);
    append_ebml_uint(data, Media::Matroska::TRACK_NUMBER_ID, 1);
    append_ebml_uint(data, Media::Matroska::TRACK_UID_ID, 1);
    append_ebml_uint(data, Media::Matroska::TRACK_TYPE_ID, 1);
    append_ebml_string(data, Media::Matroska::TRACK_CODEC_ID, "V_AV1"sv);
    append_ebml_binary(data, Media::Matroska::TRACK_CODEC_PRIVATE_ID, BT2020_PQ_AV1_CONFIGURATION_RECORD);
    auto video = begin_ebml_master(data, Media::Matroska::TRACK_VIDEO_ID);
    append_ebml_uint(data, Media::Matroska::PIXEL_WIDTH_ID, 1920);
    append_ebml_uint(data, Media::Matroska::PIXEL_HEIGHT_ID, 1080);
    if (with_color_element == WithColorElement::Yes || with_color_element == WithColorElement::WithCodePointsWiderThanAByte) {
        u64 code_point = 1;
        if (with_color_element == WithColorElement::WithCodePointsWiderThanAByte)
            code_point = 257;
        auto color = begin_ebml_master(data, Media::Matroska::COLOR_ENTRY_ID);
        append_ebml_uint(data, Media::Matroska::PRIMARIES_ID, code_point);
        append_ebml_uint(data, Media::Matroska::TRANSFER_CHARACTERISTICS_ID, code_point);
        append_ebml_uint(data, Media::Matroska::MATRIX_COEFFICIENTS_ID, code_point);
        finish_ebml_master(data, color);
    } else if (with_color_element != WithColorElement::No) {
        auto color = begin_ebml_master(data, Media::Matroska::COLOR_ENTRY_ID);
        if (with_color_element == WithColorElement::WithNineByteMaximumContentLightLevel)
            append_ebml_binary(data, Media::Matroska::MAX_CLL_ID, Array<u8, 9> { 0, 0, 0, 0, 0, 0, 0, 0x03, 0xed });
        else
            append_ebml_uint(data, Media::Matroska::MAX_CLL_ID, 1005);
        append_ebml_uint(data, Media::Matroska::MAX_FALL_ID, 315);
        auto mastering_metadata = begin_ebml_master(data, Media::Matroska::MASTERING_METADATA_ID);
        if (with_color_element != WithColorElement::WithOnlyMasteringLuminances) {
            append_ebml_float(data, Media::Matroska::PRIMARY_R_CHROMATICITY_X_ID, with_color_element == WithColorElement::WithOutOfRangeMasteringChromaticity ? 1.25 : 0.708);
            append_ebml_float(data, Media::Matroska::PRIMARY_R_CHROMATICITY_Y_ID, 0.292);
            append_ebml_float(data, Media::Matroska::PRIMARY_G_CHROMATICITY_X_ID, 0.170);
            append_ebml_float(data, Media::Matroska::PRIMARY_G_CHROMATICITY_Y_ID, 0.797);
            append_ebml_float(data, Media::Matroska::PRIMARY_B_CHROMATICITY_X_ID, 0.131);
            append_ebml_float(data, Media::Matroska::PRIMARY_B_CHROMATICITY_Y_ID, 0.046);
            append_ebml_float(data, Media::Matroska::WHITE_POINT_CHROMATICITY_X_ID, 0.3127);
            append_ebml_float(data, Media::Matroska::WHITE_POINT_CHROMATICITY_Y_ID, 0.3290);
        }
        if (with_color_element == WithColorElement::WithTwoByteMasteringLuminance)
            append_ebml_binary(data, Media::Matroska::LUMINANCE_MAX_ID, Array<u8, 2> { 0x03, 0xe8 });
        else
            append_ebml_float(data, Media::Matroska::LUMINANCE_MAX_ID, with_color_element == WithColorElement::WithInfiniteMasteringLuminance ? AK::Infinity<double> : 1000);
        append_ebml_float(data, Media::Matroska::LUMINANCE_MIN_ID, 0.005);
        finish_ebml_master(data, mastering_metadata);
        finish_ebml_master(data, color);
    }
    finish_ebml_master(data, video);
    finish_ebml_master(data, track_entry);
    finish_ebml_master(data, tracks);

    auto cluster = begin_ebml_master(data, Media::Matroska::CLUSTER_ELEMENT_ID);
    append_ebml_uint(data, Media::Matroska::TIMESTAMP_ID, 0);
    if (append_cluster_contents)
        append_cluster_contents(data);
    finish_ebml_master(data, cluster);
    finish_ebml_master(data, segment);
    return data;
}

struct LinkedSeekHeadsTestFile {
    ByteBuffer data;
    size_t cluster_end { 0 };
    size_t cues_position { 0 };
};

LinkedSeekHeadsTestFile make_matroska_with_linked_seek_heads(size_t seek_head_count = 3)
{
    VERIFY(seek_head_count > 0);

    ByteBuffer data;
    auto ebml_header = begin_ebml_master(data, Media::Matroska::EBML_MASTER_ELEMENT_ID);
    append_ebml_string(data, Media::Matroska::DOCTYPE_ELEMENT_ID, "webm"sv);
    append_ebml_uint(data, Media::Matroska::DOCTYPE_VERSION_ELEMENT_ID, 4);
    finish_ebml_master(data, ebml_header);

    auto segment = begin_ebml_master(data, Media::Matroska::SEGMENT_ELEMENT_ID);
    auto segment_contents_position = data.size();

    Vector<size_t> seek_head_positions;
    Vector<size_t> seek_head_position_patch_offsets;

    MUST(seek_head_positions.try_append(data.size()));
    MUST(seek_head_position_patch_offsets.try_append(append_seek_head(data, seek_head_count == 1 ? Media::Matroska::CUES_ID : Media::Matroska::SEEK_HEAD_ELEMENT_ID)));

    auto info = begin_ebml_master(data, Media::Matroska::SEGMENT_INFORMATION_ELEMENT_ID);
    append_ebml_uint(data, Media::Matroska::TIMESTAMP_SCALE_ID, 1000000);
    finish_ebml_master(data, info);

    auto tracks = begin_ebml_master(data, Media::Matroska::TRACK_ELEMENT_ID);
    auto track_entry = begin_ebml_master(data, Media::Matroska::TRACK_ENTRY_ID);
    append_ebml_uint(data, Media::Matroska::TRACK_NUMBER_ID, 1);
    append_ebml_uint(data, Media::Matroska::TRACK_UID_ID, 1);
    append_ebml_uint(data, Media::Matroska::TRACK_TYPE_ID, 1);
    append_ebml_string(data, Media::Matroska::TRACK_CODEC_ID, "V_VP9"sv);
    auto video = begin_ebml_master(data, Media::Matroska::TRACK_VIDEO_ID);
    append_ebml_uint(data, Media::Matroska::PIXEL_WIDTH_ID, 1);
    append_ebml_uint(data, Media::Matroska::PIXEL_HEIGHT_ID, 1);
    finish_ebml_master(data, video);
    finish_ebml_master(data, track_entry);
    finish_ebml_master(data, tracks);

    append_empty_ebml_master(data, Media::Matroska::CLUSTER_ELEMENT_ID);
    auto cluster_end = data.size();

    data.append(Media::Matroska::EBML_VOID_ELEMENT_ID);
    data.append(0x8e);
    for (size_t i = 0; i < 14; ++i)
        data.append(0);

    auto cues_position = data.size();
    auto cues = begin_ebml_master(data, Media::Matroska::CUES_ID);
    auto cue_point = begin_ebml_master(data, Media::Matroska::CUE_POINT_ID);
    append_ebml_uint(data, Media::Matroska::CUE_TIME_ID, 0);
    auto cue_track_positions = begin_ebml_master(data, Media::Matroska::CUE_TRACK_POSITIONS_ID);
    append_ebml_uint(data, Media::Matroska::CUE_TRACK_ID, 1);
    append_ebml_uint(data, Media::Matroska::CUE_CLUSTER_POSITION_ID, 0);
    finish_ebml_master(data, cue_track_positions);
    finish_ebml_master(data, cue_point);
    finish_ebml_master(data, cues);

    for (size_t i = 1; i < seek_head_count; ++i) {
        MUST(seek_head_positions.try_append(data.size()));
        auto target_id = i + 1 == seek_head_count ? Media::Matroska::CUES_ID : Media::Matroska::SEEK_HEAD_ELEMENT_ID;
        MUST(seek_head_position_patch_offsets.try_append(append_seek_head(data, target_id)));
    }

    for (size_t i = 0; i < seek_head_count; ++i) {
        auto target_position = i + 1 == seek_head_count ? cues_position : seek_head_positions[i + 1];
        patch_big_endian_uint(data, seek_head_position_patch_offsets[i], target_position - segment_contents_position, 8);
    }

    finish_ebml_master(data, segment);

    return { move(data), cluster_end, cues_position };
}

enum class SegmentSize : u8 {
    Undeclared,
    LongerThanTheStream,
};

enum class ClusterSize : u8 {
    Known,
    Unknown,
};

ByteBuffer make_matroska_without_cues(SegmentSize segment_size, ClusterSize cluster_size)
{
    ByteBuffer data;
    auto ebml_header = begin_ebml_master(data, Media::Matroska::EBML_MASTER_ELEMENT_ID);
    append_ebml_string(data, Media::Matroska::DOCTYPE_ELEMENT_ID, "webm"sv);
    append_ebml_uint(data, Media::Matroska::DOCTYPE_VERSION_ELEMENT_ID, 4);
    finish_ebml_master(data, ebml_header);

    append_ebml_id(data, Media::Matroska::SEGMENT_ELEMENT_ID);
    auto segment_size_offset = data.size();
    append_ebml_size(data, 0, 8);
    auto segment_contents_position = data.size();

    auto info = begin_ebml_master(data, Media::Matroska::SEGMENT_INFORMATION_ELEMENT_ID);
    append_ebml_uint(data, Media::Matroska::TIMESTAMP_SCALE_ID, 1000000);
    finish_ebml_master(data, info);

    auto tracks = begin_ebml_master(data, Media::Matroska::TRACK_ELEMENT_ID);
    auto track_entry = begin_ebml_master(data, Media::Matroska::TRACK_ENTRY_ID);
    append_ebml_uint(data, Media::Matroska::TRACK_NUMBER_ID, 1);
    append_ebml_uint(data, Media::Matroska::TRACK_UID_ID, 1);
    append_ebml_uint(data, Media::Matroska::TRACK_TYPE_ID, 1);
    append_ebml_string(data, Media::Matroska::TRACK_CODEC_ID, "V_VP9"sv);
    auto video = begin_ebml_master(data, Media::Matroska::TRACK_VIDEO_ID);
    append_ebml_uint(data, Media::Matroska::PIXEL_WIDTH_ID, 1);
    append_ebml_uint(data, Media::Matroska::PIXEL_HEIGHT_ID, 1);
    finish_ebml_master(data, video);
    finish_ebml_master(data, track_entry);
    finish_ebml_master(data, tracks);

    if (cluster_size == ClusterSize::Unknown) {
        append_ebml_id(data, Media::Matroska::CLUSTER_ELEMENT_ID);
        data.append(0xff);
        append_ebml_uint(data, Media::Matroska::TIMESTAMP_ID, 0);
    } else {
        auto cluster = begin_ebml_master(data, Media::Matroska::CLUSTER_ELEMENT_ID);
        append_ebml_uint(data, Media::Matroska::TIMESTAMP_ID, 0);
        finish_ebml_master(data, cluster);
    }

    switch (segment_size) {
    case SegmentSize::Undeclared:
        patch_big_endian_uint(data, segment_size_offset, 0x01ffffffffffffff, 8);
        break;
    case SegmentSize::LongerThanTheStream:
        patch_ebml_size(data, segment_size_offset, data.size() - segment_contents_position + 1, 8);
        break;
    }

    return data;
}

ByteBuffer make_matroska_with_cue_points_for_tracks(Vector<Vector<u64>> const& track_numbers_of_cue_points)
{
    ByteBuffer data;
    auto ebml_header = begin_ebml_master(data, Media::Matroska::EBML_MASTER_ELEMENT_ID);
    append_ebml_string(data, Media::Matroska::DOCTYPE_ELEMENT_ID, "webm"sv);
    append_ebml_uint(data, Media::Matroska::DOCTYPE_VERSION_ELEMENT_ID, 4);
    finish_ebml_master(data, ebml_header);

    auto segment = begin_ebml_master(data, Media::Matroska::SEGMENT_ELEMENT_ID);
    auto segment_contents_position = data.size();

    auto info = begin_ebml_master(data, Media::Matroska::SEGMENT_INFORMATION_ELEMENT_ID);
    append_ebml_uint(data, Media::Matroska::TIMESTAMP_SCALE_ID, 1000000);
    finish_ebml_master(data, info);

    auto tracks = begin_ebml_master(data, Media::Matroska::TRACK_ELEMENT_ID);
    auto track_entry = begin_ebml_master(data, Media::Matroska::TRACK_ENTRY_ID);
    append_ebml_uint(data, Media::Matroska::TRACK_NUMBER_ID, 1);
    append_ebml_uint(data, Media::Matroska::TRACK_UID_ID, 1);
    append_ebml_uint(data, Media::Matroska::TRACK_TYPE_ID, 1);
    append_ebml_string(data, Media::Matroska::TRACK_CODEC_ID, "V_VP9"sv);
    auto video = begin_ebml_master(data, Media::Matroska::TRACK_VIDEO_ID);
    append_ebml_uint(data, Media::Matroska::PIXEL_WIDTH_ID, 1);
    append_ebml_uint(data, Media::Matroska::PIXEL_HEIGHT_ID, 1);
    finish_ebml_master(data, video);
    finish_ebml_master(data, track_entry);
    finish_ebml_master(data, tracks);

    auto cluster_position = data.size() - segment_contents_position;
    auto cluster = begin_ebml_master(data, Media::Matroska::CLUSTER_ELEMENT_ID);
    append_ebml_uint(data, Media::Matroska::TIMESTAMP_ID, 0);
    finish_ebml_master(data, cluster);

    auto cues = begin_ebml_master(data, Media::Matroska::CUES_ID);
    for (size_t i = 0; i < track_numbers_of_cue_points.size(); i++) {
        auto cue_point = begin_ebml_master(data, Media::Matroska::CUE_POINT_ID);
        append_ebml_uint(data, Media::Matroska::CUE_TIME_ID, i);
        for (auto track_number : track_numbers_of_cue_points[i]) {
            auto cue_track_positions = begin_ebml_master(data, Media::Matroska::CUE_TRACK_POSITIONS_ID);
            append_ebml_uint(data, Media::Matroska::CUE_TRACK_ID, track_number);
            append_ebml_uint(data, Media::Matroska::CUE_CLUSTER_POSITION_ID, cluster_position);
            finish_ebml_master(data, cue_track_positions);
        }
        finish_ebml_master(data, cue_point);
    }
    finish_ebml_master(data, cues);

    finish_ebml_master(data, segment);
    return data;
}

ByteBuffer make_track_entry_with_element_of_size(u32 id, size_t payload_size)
{
    ByteBuffer data;
    auto track_entry = begin_ebml_master(data, Media::Matroska::TRACK_ENTRY_ID);
    append_ebml_uint(data, Media::Matroska::TRACK_NUMBER_ID, 1);
    append_ebml_id(data, id);
    append_ebml_size(data, payload_size, 4);
    auto payload_offset = data.size();
    MUST(data.try_resize(payload_offset + payload_size));
    data.bytes().slice(payload_offset).fill('a');
    finish_ebml_master(data, track_entry);
    return data;
}

Media::DecoderErrorOr<NonnullRefPtr<Media::Matroska::TrackEntry>> parse_track_entry(ByteBuffer const& data)
{
    // Parsing starts after the element ID.
    auto streamer = streamer_from_bytes(data.bytes().slice(1));
    return Media::Matroska::Reader::parse_track_entry(streamer);
}

}

TEST_CASE(reader_reads_segment_with_no_declared_size_and_no_cues)
{
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(make_matroska_without_cues(SegmentSize::Undeclared, ClusterSize::Known));

    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    EXPECT_EQ(MUST(reader.track_count()), 1u);
    EXPECT(!reader.cue_points_for_track(1).has_value());
}

TEST_CASE(reader_reads_cluster_with_no_declared_size)
{
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(make_matroska_without_cues(SegmentSize::Undeclared, ClusterSize::Unknown));

    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    EXPECT_EQ(MUST(reader.track_count()), 1u);
    EXPECT(!reader.cue_points_for_track(1).has_value());
}

TEST_CASE(reader_reads_segment_that_ends_before_its_declared_size)
{
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(make_matroska_without_cues(SegmentSize::LongerThanTheStream, ClusterSize::Known));

    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    EXPECT_EQ(MUST(reader.track_count()), 1u);
    EXPECT(!reader.cue_points_for_track(1).has_value());
}

TEST_CASE(reader_follows_linked_seek_heads)
{
    auto file = make_matroska_with_linked_seek_heads();
    auto stream = Media::IncrementallyPopulatedStream::create_empty();
    stream->add_chunk_at(0, file.data.span().slice(0, file.cluster_end));
    stream->add_chunk_at(file.cues_position, file.data.span().slice(file.cues_position));
    stream->close();

    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    auto cue_points = reader.cue_points_for_track(1);
    EXPECT(cue_points.has_value());
    EXPECT_EQ(cue_points->size(), 1u);
    EXPECT_EQ(cue_points->first().timestamp, AK::Duration::zero());
}

TEST_CASE(reader_limits_linked_seek_head_traversal)
{
    auto file = make_matroska_with_linked_seek_heads(9);
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(file.data);

    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    auto cue_points = reader.cue_points_for_track(1);
    EXPECT(cue_points.has_value());
    EXPECT_EQ(cue_points->size(), 1u);
}

TEST_CASE(reader_ignores_cue_positions_for_undeclared_tracks)
{
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(make_matroska_with_cue_points_for_tracks({ { 1, 2 }, { 3 }, { 1 } }));

    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    auto cue_points = reader.cue_points_for_track(1);
    EXPECT(cue_points.has_value());
    EXPECT_EQ(cue_points->size(), 2u);
    EXPECT(!reader.cue_points_for_track(2).has_value());
    EXPECT(!reader.cue_points_for_track(3).has_value());
}

TEST_CASE(reader_rejects_a_zero_timestamp_scale)
{
    ByteBuffer data;
    auto ebml_header = begin_ebml_master(data, Media::Matroska::EBML_MASTER_ELEMENT_ID);
    append_ebml_string(data, Media::Matroska::DOCTYPE_ELEMENT_ID, "webm"sv);
    append_ebml_uint(data, Media::Matroska::DOCTYPE_VERSION_ELEMENT_ID, 4);
    finish_ebml_master(data, ebml_header);

    auto segment = begin_ebml_master(data, Media::Matroska::SEGMENT_ELEMENT_ID);
    auto info = begin_ebml_master(data, Media::Matroska::SEGMENT_INFORMATION_ELEMENT_ID);
    append_ebml_uint(data, Media::Matroska::TIMESTAMP_SCALE_ID, 0);
    append_ebml_string(data, Media::Matroska::MUXING_APP_ID, "Lavf58.0.0"sv);
    finish_ebml_master(data, info);
    append_empty_ebml_master(data, Media::Matroska::TRACK_ELEMENT_ID);
    auto cluster = begin_ebml_master(data, Media::Matroska::CLUSTER_ELEMENT_ID);
    append_ebml_uint(data, Media::Matroska::TIMESTAMP_ID, 0);
    finish_ebml_master(data, cluster);
    finish_ebml_master(data, segment);

    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(data);
    auto reader_or_error = Media::Matroska::Reader::from_stream(stream->create_cursor());
    EXPECT(reader_or_error.is_error());
    EXPECT_EQ(reader_or_error.error().category(), Media::DecoderErrorCategory::Corrupted);
}

TEST_CASE(streamer_read_element_id)
{
    // 1-byte ID: 0xEC (Void)
    auto streamer = streamer_from_bytes("\xEC"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_element_id()), 0xECu);

    // 2-byte ID: 0x42 0x86 (EBMLVersion)
    streamer = streamer_from_bytes("\x42\x86"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_element_id()), 0x4286u);

    // 4-byte ID: 0x1A 0x45 0xDF 0xA3 (EBML)
    streamer = streamer_from_bytes("\x1A\x45\xDF\xA3"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_element_id()), 0x1A45DFA3u);

    // Invalid: leading byte 0x00 (no width bit set)
    streamer = streamer_from_bytes("\x00"sv.bytes());
    EXPECT(streamer.read_element_id().is_error());
}

TEST_CASE(streamer_read_element_size)
{
    // 1-byte size: 0x85 = size 5
    auto streamer = streamer_from_bytes("\x85"sv.bytes());
    auto size = MUST(streamer.read_element_size());
    EXPECT(size.has_value());
    EXPECT_EQ(size.value(), 5u);

    // 1-byte size: 0x80 = size 0
    streamer = streamer_from_bytes("\x80"sv.bytes());
    size = MUST(streamer.read_element_size());
    EXPECT(size.has_value());
    EXPECT_EQ(size.value(), 0u);

    // 2-byte size: 0x40 0x02 = size 2
    streamer = streamer_from_bytes("\x40\x02"sv.bytes());
    size = MUST(streamer.read_element_size());
    EXPECT(size.has_value());
    EXPECT_EQ(size.value(), 2u);

    // 1-byte unknown size: 0xFF
    streamer = streamer_from_bytes("\xFF"sv.bytes());
    size = MUST(streamer.read_element_size());
    EXPECT(!size.has_value());

    // 2-byte unknown size: 0x7F 0xFF
    streamer = streamer_from_bytes("\x7F\xFF"sv.bytes());
    size = MUST(streamer.read_element_size());
    EXPECT(!size.has_value());

    // 4-byte unknown size: 0x1F 0xFF 0xFF 0xFF
    streamer = streamer_from_bytes("\x1F\xFF\xFF\xFF"sv.bytes());
    size = MUST(streamer.read_element_size());
    EXPECT(!size.has_value());

    // 8-byte unknown size: 0x01 0xFF 0xFF 0xFF 0xFF 0xFF 0xFF 0xFF
    streamer = streamer_from_bytes("\x01\xFF\xFF\xFF\xFF\xFF\xFF\xFF"sv.bytes());
    size = MUST(streamer.read_element_size());
    EXPECT(!size.has_value());
}

TEST_CASE(streamer_read_variable_size_integer)
{
    // 1-byte VINT: 7 data bits
    // 0x80 → data=0
    auto streamer = streamer_from_bytes("\x80"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_variable_size_integer()), 0u);

    // 0x81 → data=1
    streamer = streamer_from_bytes("\x81"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_variable_size_integer()), 1u);

    // 0xFE → data=126
    streamer = streamer_from_bytes("\xFE"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_variable_size_integer()), 126u);

    // 0xFF → data=127 (max for 1-byte)
    streamer = streamer_from_bytes("\xFF"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_variable_size_integer()), 127u);

    // 2-byte VINT: 14 data bits
    // 0x40 0x00 → data=0
    streamer = streamer_from_bytes("\x40\x00"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_variable_size_integer()), 0u);

    // 0x40 0x80 → data=128
    streamer = streamer_from_bytes("\x40\x80"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_variable_size_integer()), 128u);

    // 0x7F 0xFF → data=16383 (max for 2-byte)
    streamer = streamer_from_bytes("\x7F\xFF"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_variable_size_integer()), 16383u);

    // 4-byte VINT: 28 data bits
    // 0x10 0x00 0x01 0x00 → data=256
    streamer = streamer_from_bytes("\x10\x00\x01\x00"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_variable_size_integer()), 256u);

    // 5-byte VINT: 35 data bits
    // 0x09 0x00 0x00 0x00 0x00 → data=2^32
    streamer = streamer_from_bytes("\x09\x00\x00\x00\x00"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_variable_size_integer()), 0x1'0000'0000u);

    // 8-byte VINT: 56 data bits
    // 0x01 0xFF 0xFF 0xFF 0xFF 0xFF 0xFF 0xFF → data=2^56-1 (max for 8-byte)
    streamer = streamer_from_bytes("\x01\xFF\xFF\xFF\xFF\xFF\xFF\xFF"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_variable_size_integer()), 0xFF'FFFF'FFFF'FFFFu);

    // Invalid: leading byte 0x00
    streamer = streamer_from_bytes("\x00"sv.bytes());
    EXPECT(streamer.read_variable_size_integer().is_error());
}

TEST_CASE(streamer_read_variable_size_signed_integer)
{
    // 1-byte signed VINT: 7 data bits, bias = 2^6 - 1 = 63
    // 0xBF → data=63 → 63-63 = 0
    auto streamer = streamer_from_bytes("\xBF"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_variable_size_signed_integer()), 0);

    // 0x80 → data=0 → 0-63 = -63
    streamer = streamer_from_bytes("\x80"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_variable_size_signed_integer()), -63);

    // 0xFF → data=127 → 127-63 = 64
    streamer = streamer_from_bytes("\xFF"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_variable_size_signed_integer()), 64);

    // 2-byte signed VINT: 14 data bits, bias = 2^13 - 1 = 8191
    // 0x60 0x00 → data=8191 → 8191-8191 = 0
    streamer = streamer_from_bytes("\x5F\xFF"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_variable_size_signed_integer()), 0);

    // 0x40 0x00 → data=0 → 0-8191 = -8191
    streamer = streamer_from_bytes("\x40\x00"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_variable_size_signed_integer()), -8191);

    // 0x7F 0xFE → data=16382 → 16382-8191 = 8191
    streamer = streamer_from_bytes("\x7F\xFE"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_variable_size_signed_integer()), 8191);
}

TEST_CASE(streamer_read_u64)
{
    // Zero-length integer = 0
    auto streamer = streamer_from_bytes("\x80"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_u64()), 0u);

    // 1-byte integer: size=1, value=42
    streamer = streamer_from_bytes("\x81\x2A"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_u64()), 42u);

    // 2-byte integer: size=2, value=0x0100 = 256
    streamer = streamer_from_bytes("\x82\x01\x00"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_u64()), 256u);

    // 1-byte integer: size=1, value=0xFF = 255
    streamer = streamer_from_bytes("\x81\xFF"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_u64()), 255u);
}

TEST_CASE(streamer_read_i64)
{
    // Zero-length signed integer = 0
    auto streamer = streamer_from_bytes("\x80"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_i64()), 0);

    // 1-byte signed: size=1, value=0x01 = 1
    streamer = streamer_from_bytes("\x81\x01"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_i64()), 1);

    // 1-byte signed: size=1, value=0xFF = -1 (sign extended)
    streamer = streamer_from_bytes("\x81\xFF"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_i64()), -1);

    // 1-byte signed: size=1, value=0x80 = -128
    streamer = streamer_from_bytes("\x81\x80"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_i64()), -128);

    // 1-byte signed: size=1, value=0x7F = 127
    streamer = streamer_from_bytes("\x81\x7F"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_i64()), 127);

    // 2-byte signed: size=2, value=0xFF80 = -128
    streamer = streamer_from_bytes("\x82\xFF\x80"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_i64()), -128);

    // 2-byte signed: size=2, value=0x0080 = 128
    streamer = streamer_from_bytes("\x82\x00\x80"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_i64()), 128);
}

TEST_CASE(streamer_read_float)
{
    // Zero-length float = 0.0
    auto streamer = streamer_from_bytes("\x80"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_float()), 0.0);

    // 4-byte float: size=4, IEEE 754 1.0f = 0x3F800000
    streamer = streamer_from_bytes("\x84\x3F\x80\x00\x00"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_float()), 1.0);

    // 8-byte double: size=8, IEEE 754 1.0 = 0x3FF0000000000000
    streamer = streamer_from_bytes("\x88\x3F\xF0\x00\x00\x00\x00\x00\x00"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_float()), 1.0);

    // 4-byte float: size=4, IEEE 754 -1.0f = 0xBF800000
    streamer = streamer_from_bytes("\x84\xBF\x80\x00\x00"sv.bytes());
    EXPECT_EQ(MUST(streamer.read_float()), -1.0);

    // Invalid float size (3 bytes)
    streamer = streamer_from_bytes("\x83\x00\x00\x00"sv.bytes());
    EXPECT(streamer.read_float().is_error());
}

TEST_CASE(master_elements_containing_crc32)
{
    auto file = MUST(Core::File::open("./master_elements_containing_crc32.mkv"sv, Core::File::OpenMode::Read));
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
    auto matroska_reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    u64 video_track = 0;
    MUST(matroska_reader.for_each_track_of_type(Media::Matroska::TrackEntry::TrackType::Video, [&](Media::Matroska::TrackEntry const& track_entry) -> Media::DecoderErrorOr<IterationDecision> {
        video_track = track_entry.track_number();
        return IterationDecision::Break;
    }));
    EXPECT_EQ(video_track, 1u);

    auto iterator = MUST(matroska_reader.create_sample_iterator(stream->create_cursor(), video_track));
    MUST(iterator.next_block());
    MUST(matroska_reader.seek_to_random_access_point(iterator, AK::Duration::from_seconds(7)));
    MUST(iterator.next_block());
}

TEST_CASE(seek_in_multi_frame_blocks)
{
    auto file = MUST(Core::File::open("./test-webm-xiph-lacing.mka"sv, Core::File::OpenMode::Read));
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
    auto demuxer = MUST(Media::Matroska::MatroskaDemuxer::from_stream(stream));
    auto optional_track = MUST(demuxer->get_preferred_track_for_type(Media::TrackType::Audio));
    EXPECT(optional_track.has_value());
    auto track = optional_track.release_value();
    MUST(demuxer->create_context_for_track(track));

    auto initial_coded_frame = MUST(demuxer->get_next_sample_for_track(track));
    EXPECT(initial_coded_frame.presentation_timestamp() <= AK::Duration::zero());

    auto forward_seek_time = AK::Duration::from_seconds(5);
    MUST(demuxer->seek_to_most_recent_keyframe(track, forward_seek_time, Media::DemuxerSeekOptions::None));
    auto coded_frame_after_forward_seek = MUST(demuxer->get_next_sample_for_track(track));
    EXPECT(coded_frame_after_forward_seek.presentation_timestamp() > AK::Duration::zero());
    EXPECT(coded_frame_after_forward_seek.presentation_timestamp() <= forward_seek_time);

    auto backward_seek_time = AK::Duration::from_seconds(2);
    MUST(demuxer->seek_to_most_recent_keyframe(track, backward_seek_time, Media::DemuxerSeekOptions::None));
    auto coded_frame_after_backward_seek = MUST(demuxer->get_next_sample_for_track(track));
    EXPECT(coded_frame_after_backward_seek.presentation_timestamp() > AK::Duration::zero());
    EXPECT(coded_frame_after_backward_seek.presentation_timestamp() <= backward_seek_time);
}

TEST_CASE(block_group)
{
    auto file = MUST(Core::File::open("./test-matroska-block-group.mkv"sv, Core::File::OpenMode::Read));
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
    auto matroska_reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    u64 video_track = 0;
    MUST(matroska_reader.for_each_track_of_type(Media::Matroska::TrackEntry::TrackType::Video, [&](Media::Matroska::TrackEntry const& track_entry) -> Media::DecoderErrorOr<IterationDecision> {
        video_track = track_entry.track_number();
        return IterationDecision::Break;
    }));
    EXPECT_EQ(video_track, 1u);

    auto iterator = MUST(matroska_reader.create_sample_iterator(stream->create_cursor(), video_track));

    auto first_block = MUST(iterator.next_block());
    EXPECT(first_block.duration().has_value());
    EXPECT_EQ(first_block.duration()->to_milliseconds(), 33);

    auto second_block = MUST(iterator.next_block());
    EXPECT_EQ(second_block.timestamp().value().to_milliseconds(), 33);
    EXPECT(second_block.only_keyframes());
}

TEST_CASE(fixed_size_lacing)
{
    auto file = MUST(Core::File::open("./test-matroska-fixed-size-lacing.mkv"sv, Core::File::OpenMode::Read));
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
    auto matroska_reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    u64 video_track = 0;
    MUST(matroska_reader.for_each_track_of_type(Media::Matroska::TrackEntry::TrackType::Video, [&](Media::Matroska::TrackEntry const& track_entry) -> Media::DecoderErrorOr<IterationDecision> {
        video_track = track_entry.track_number();
        return IterationDecision::Break;
    }));
    EXPECT_EQ(video_track, 1u);

    auto iterator = MUST(matroska_reader.create_sample_iterator(stream->create_cursor(), video_track));

    // Block 1: 4 frames × 4 bytes
    auto block1 = MUST(iterator.next_block());
    EXPECT_EQ(block1.timestamp().value().to_milliseconds(), 0);
    EXPECT(block1.only_keyframes());
    EXPECT_EQ(block1.lacing(), Media::Matroska::Block::Lacing::FixedSize);
    auto frames1 = MUST(iterator.get_frames(block1));
    EXPECT_EQ(frames1.size(), 4u);
    for (auto const& frame : frames1)
        EXPECT_EQ(frame.size(), 4u);

    // Block 2: 2 frames × 8 bytes
    auto block2 = MUST(iterator.next_block());
    EXPECT_EQ(block2.timestamp().value().to_milliseconds(), 33);
    EXPECT_EQ(block2.lacing(), Media::Matroska::Block::Lacing::FixedSize);
    auto frames2 = MUST(iterator.get_frames(block2));
    EXPECT_EQ(frames2.size(), 2u);
    for (auto const& frame : frames2)
        EXPECT_EQ(frame.size(), 8u);

    // Block 3: 3 frames × 1 byte
    auto block3 = MUST(iterator.next_block());
    EXPECT_EQ(block3.timestamp().value().to_milliseconds(), 66);
    EXPECT_EQ(block3.lacing(), Media::Matroska::Block::Lacing::FixedSize);
    auto frames3 = MUST(iterator.get_frames(block3));
    EXPECT_EQ(frames3.size(), 3u);
    for (auto const& frame : frames3)
        EXPECT_EQ(frame.size(), 1u);
}

TEST_CASE(fixed_size_lacing_invalid)
{
    auto file = MUST(Core::File::open("./test-matroska-fixed-size-lacing-invalid.mkv"sv, Core::File::OpenMode::Read));
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
    auto matroska_reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    u64 video_track = 0;
    MUST(matroska_reader.for_each_track_of_type(Media::Matroska::TrackEntry::TrackType::Video, [&](Media::Matroska::TrackEntry const& track_entry) -> Media::DecoderErrorOr<IterationDecision> {
        video_track = track_entry.track_number();
        return IterationDecision::Break;
    }));
    EXPECT_EQ(video_track, 1u);

    auto iterator = MUST(matroska_reader.create_sample_iterator(stream->create_cursor(), video_track));

    auto block = MUST(iterator.next_block());
    EXPECT_EQ(block.lacing(), Media::Matroska::Block::Lacing::FixedSize);
    auto frames_or_error = iterator.get_frames(block);
    EXPECT(frames_or_error.is_error());
}

TEST_CASE(ebml_lacing)
{
    auto file = MUST(Core::File::open("./test-matroska-ebml-lacing.mkv"sv, Core::File::OpenMode::Read));
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
    auto matroska_reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    u64 video_track = 0;
    MUST(matroska_reader.for_each_track_of_type(Media::Matroska::TrackEntry::TrackType::Video, [&](Media::Matroska::TrackEntry const& track_entry) -> Media::DecoderErrorOr<IterationDecision> {
        video_track = track_entry.track_number();
        return IterationDecision::Break;
    }));
    EXPECT_EQ(video_track, 1u);

    auto iterator = MUST(matroska_reader.create_sample_iterator(stream->create_cursor(), video_track));

    auto block1 = MUST(iterator.next_block());
    EXPECT_EQ(block1.lacing(), Media::Matroska::Block::Lacing::EBML);
    auto frames1 = MUST(iterator.get_frames(block1));
    EXPECT_EQ(frames1.size(), 2u);
    EXPECT_EQ(frames1[0].size(), 4u);
    EXPECT_EQ(frames1[1].size(), 4u);

    auto block2 = MUST(iterator.next_block());
    auto frames2 = MUST(iterator.get_frames(block2));
    EXPECT_EQ(frames2.size(), 3u);
    EXPECT_EQ(frames2[0].size(), 2u);
    EXPECT_EQ(frames2[1].size(), 4u);
    EXPECT_EQ(frames2[2].size(), 6u);

    auto block3 = MUST(iterator.next_block());
    auto frames3 = MUST(iterator.get_frames(block3));
    EXPECT_EQ(frames3.size(), 3u);
    EXPECT_EQ(frames3[0].size(), 6u);
    EXPECT_EQ(frames3[1].size(), 4u);
    EXPECT_EQ(frames3[2].size(), 2u);

    auto block4 = MUST(iterator.next_block());
    auto frames4 = MUST(iterator.get_frames(block4));
    EXPECT_EQ(frames4.size(), 4u);
    EXPECT_EQ(frames4[0].size(), 4u);
    EXPECT_EQ(frames4[1].size(), 6u);
    EXPECT_EQ(frames4[2].size(), 3u);
    EXPECT_EQ(frames4[3].size(), 5u);

    auto block5 = MUST(iterator.next_block());
    auto frames5 = MUST(iterator.get_frames(block5));
    EXPECT_EQ(frames5.size(), 5u);
    for (auto const& frame : frames5)
        EXPECT_EQ(frame.size(), 3u);

    auto block6 = MUST(iterator.next_block());
    auto frames6 = MUST(iterator.get_frames(block6));
    EXPECT_EQ(frames6.size(), 2u);
    EXPECT_EQ(frames6[0].size(), 1u);
    EXPECT_EQ(frames6[1].size(), 10u);

    auto block7 = MUST(iterator.next_block());
    auto frames7 = MUST(iterator.get_frames(block7));
    EXPECT_EQ(frames7.size(), 3u);
    EXPECT_EQ(frames7[0].size(), 10u);
    EXPECT_EQ(frames7[1].size(), 1u);
    EXPECT_EQ(frames7[2].size(), 8u);
}

TEST_CASE(seeking)
{
    auto test_files = {
        "./test-matroska-seeking.mkv"sv,
        "./test-matroska-seeking-without-cues.mkv"sv,
    };

    for (auto test_file : test_files) {
        auto file = MUST(Core::File::open(test_file, Core::File::OpenMode::Read));
        auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
        auto matroska_reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
        u64 video_track = 0;
        MUST(matroska_reader.for_each_track_of_type(Media::Matroska::TrackEntry::TrackType::Video, [&](Media::Matroska::TrackEntry const& track_entry) -> Media::DecoderErrorOr<IterationDecision> {
            video_track = track_entry.track_number();
            return IterationDecision::Break;
        }));
        EXPECT_EQ(video_track, 1u);

        auto iterator = MUST(matroska_reader.create_sample_iterator(stream->create_cursor(), video_track));

        auto first_block = MUST(iterator.next_block());
        EXPECT_EQ(first_block.timestamp().value().to_milliseconds(), 0);
        EXPECT(first_block.only_keyframes());

        auto second_block = MUST(iterator.next_block());
        EXPECT(!second_block.only_keyframes());
        EXPECT(second_block.timestamp().value() < AK::Duration::from_milliseconds(50));
        auto seeked_within_first_keyframe = MUST(matroska_reader.seek_to_random_access_point(iterator, AK::Duration::from_milliseconds(50)));
        auto block_after_seek_within_first_keyframe = MUST(seeked_within_first_keyframe.next_block());
        EXPECT_EQ(block_after_seek_within_first_keyframe.timestamp().value().to_milliseconds(), 0);
        EXPECT(block_after_seek_within_first_keyframe.only_keyframes());

        iterator = MUST(matroska_reader.seek_to_random_access_point(iterator, AK::Duration::from_milliseconds(150)));
        auto block_after_forward_seek = MUST(iterator.next_block());
        EXPECT_EQ(block_after_forward_seek.timestamp().value().to_milliseconds(), 100);
        EXPECT(block_after_forward_seek.only_keyframes());

        iterator = MUST(matroska_reader.seek_to_random_access_point(iterator, AK::Duration::from_milliseconds(220)));
        auto block_at_200 = MUST(iterator.next_block());
        EXPECT_EQ(block_at_200.timestamp().value().to_milliseconds(), 200);
        EXPECT(block_at_200.only_keyframes());

        iterator = MUST(matroska_reader.seek_to_random_access_point(iterator, AK::Duration::from_milliseconds(50)));
        auto block_at_0 = MUST(iterator.next_block());
        EXPECT_EQ(block_at_0.timestamp().value().to_milliseconds(), 0);
        EXPECT(block_at_0.only_keyframes());

        iterator = MUST(matroska_reader.seek_to_random_access_point(iterator, AK::Duration::from_milliseconds(100)));
        auto block_exact_100 = MUST(iterator.next_block());
        EXPECT_EQ(block_exact_100.timestamp().value().to_milliseconds(), 100);
        EXPECT(block_exact_100.only_keyframes());
    }
}

TEST_CASE(keeps_its_position_while_reading_the_targets_keyframe_without_cues)
{
    auto file = MUST(Core::File::open("./test-matroska-seeking-without-cues.mkv"sv, Core::File::OpenMode::Read));
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
    auto demuxer = MUST(Media::Matroska::MatroskaDemuxer::from_stream(stream));
    auto track = MUST(demuxer->get_preferred_track_for_type(Media::TrackType::Video)).release_value();
    MUST(demuxer->create_context_for_track(track));

    MUST(demuxer->get_next_sample_for_track(track));
    auto second_sample = MUST(demuxer->get_next_sample_for_track(track));
    EXPECT(second_sample.presentation_timestamp() < AK::Duration::from_milliseconds(50));

    EXPECT_EQ(MUST(demuxer->seek_to_most_recent_keyframe(track, AK::Duration::from_milliseconds(50), Media::DemuxerSeekOptions::None)), Media::DemuxerSeekResult::KeptCurrentPosition);
    auto sample_after_seek = MUST(demuxer->get_next_sample_for_track(track));
    EXPECT(sample_after_seek.presentation_timestamp() > second_sample.presentation_timestamp());
}

TEST_CASE(opus_frame_duration)
{
    auto file = MUST(Core::File::open("./vp9_in_webm.webm"sv, Core::File::OpenMode::Read));
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
    auto matroska_reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));

    u64 audio_track = 0;
    MUST(matroska_reader.for_each_track_of_type(Media::Matroska::TrackEntry::TrackType::Audio, [&](Media::Matroska::TrackEntry const& track_entry) -> Media::DecoderErrorOr<IterationDecision> {
        audio_track = track_entry.track_number();
        return IterationDecision::Break;
    }));
    EXPECT_NE(audio_track, 0u);

    auto iterator = MUST(matroska_reader.create_sample_iterator(stream->create_cursor(), audio_track));

    // WebM files typically don't specify a default frame duration. However, we parse the Opus frame header
    // to get the duration, so the reader should return durations of 20ms.
    auto expected_duration = AK::Duration::from_milliseconds(20);
    for (int i = 0; i < 5; i++) {
        auto block = MUST(iterator.next_block());
        VERIFY(block.duration().has_value());
        EXPECT_EQ(block.duration().value(), expected_duration);
    }
}

namespace {

ByteBuffer load_test_file_data(StringView path)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
    return MUST(file->read_until_eof());
}

constexpr size_t CUES_START = 298382;

auto create_incremental_demuxer(ByteBuffer const& file_data, NonnullRefPtr<Media::IncrementallyPopulatedStream>& stream, size_t initial_end)
{
    stream = Media::IncrementallyPopulatedStream::create_empty();
    stream->add_chunk_at(0, file_data.bytes().slice(0, initial_end));
    stream->add_chunk_at(CUES_START, file_data.bytes().slice(CUES_START));
    return MUST(Media::Matroska::MatroskaDemuxer::from_stream(stream));
}

Media::TimeRanges source_buffered_ranges(Media::Demuxer& demuxer)
{
    return demuxer.scan_state().buffered_ranges();
}

template<typename Condition>
Media::TimeRanges wait_for_buffered_ranges(Core::EventLoop& loop, Media::Demuxer& demuxer, Condition condition)
{
    demuxer.set_scan_state_change_handler([](auto const&) { });
    ScopeGuard remove_handler = [&] { demuxer.set_scan_state_change_handler(nullptr); };

    bool deadline_expired = false;
    auto deadline_timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(1'000), [&] { deadline_expired = true; });
    deadline_timer->start();

    loop.spin_until([&] { return condition(source_buffered_ranges(demuxer)) || deadline_expired; });
    EXPECT(!deadline_expired);
    return source_buffered_ranges(demuxer);
}

}

TEST_CASE(buffered_time_ranges_full_file)
{
    auto& loop = never_destroyed_event_loop();
    auto file_data = load_test_file_data("./vp9_in_webm.webm"sv);
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(file_data);
    auto demuxer = MUST(Media::Matroska::MatroskaDemuxer::from_stream(stream));

    // The video track starts later, but data from the first cluster is playable from zero. The audio track ends later.
    auto ranges = wait_for_buffered_ranges(loop, *demuxer, [](auto const& ranges) { return !ranges.is_empty(); });
    EXPECT_EQ(ranges.size(), 1u);
    EXPECT_EQ(ranges[0].start, AK::Duration::zero());
    EXPECT_EQ(ranges[0].end, AK::Duration::from_microseconds(1021500));
}

TEST_CASE(buffered_time_ranges_incremental_thirds)
{
    auto file_data = load_test_file_data("./vp9_in_webm.webm"sv);
    auto start = AK::Duration::zero();
    size_t one_third = file_data.size() / 3;
    size_t two_thirds = one_third * 2;

    auto& loop = never_destroyed_event_loop();
    NonnullRefPtr<Media::IncrementallyPopulatedStream> stream = Media::IncrementallyPopulatedStream::create_empty();
    auto demuxer = create_incremental_demuxer(file_data, stream, one_third);

    // While the file is incomplete, each third ends partway through a video frame, which is not buffered yet.

    // Stage 1: first third.
    auto ranges_1 = wait_for_buffered_ranges(loop, *demuxer, [](auto const& ranges) { return !ranges.is_empty(); });
    EXPECT_EQ(ranges_1.size(), 1u);
    EXPECT_EQ(ranges_1[0].start, start);
    EXPECT_EQ(ranges_1[0].end, AK::Duration::from_milliseconds(51));

    // Stage 2: extend to two thirds.
    stream->add_chunk_at(one_third, file_data.bytes().slice(one_third, two_thirds - one_third));
    auto ranges_2 = wait_for_buffered_ranges(loop, *demuxer, [&](auto const& ranges) { return ranges != ranges_1; });
    EXPECT_EQ(ranges_2.size(), 1u);
    EXPECT_EQ(ranges_2[0].start, start);
    EXPECT(ranges_2[0].end > ranges_1[0].end);
    EXPECT_EQ(ranges_2[0].end, AK::Duration::from_milliseconds(531));

    // Stage 3: complete the file.
    stream->add_chunk_at(two_thirds, file_data.bytes().slice(two_thirds, CUES_START - two_thirds));
    stream->close();
    auto ranges_3 = wait_for_buffered_ranges(loop, *demuxer, [&](auto const&) { return demuxer->scan_state().reached_end_of_stream; });
    EXPECT(demuxer->scan_state().reached_end_of_stream);
    EXPECT_EQ(ranges_3.size(), 1u);
    EXPECT_EQ(ranges_3[0].start, start);
    EXPECT(ranges_3[0].end > ranges_2[0].end);
    EXPECT_EQ(ranges_3[0].end, AK::Duration::from_microseconds(1021500));
}

TEST_CASE(buffered_time_ranges_scan_only_the_given_byte_ranges)
{
    auto file_data = load_test_file_data("./vp9_in_webm.webm"sv);
    size_t one_third = file_data.size() / 3;
    size_t two_thirds = one_third * 2;

    // Bytes can arrive after a scan takes its snapshot of the stream's byte ranges.
    NonnullRefPtr<Media::IncrementallyPopulatedStream> stream = Media::IncrementallyPopulatedStream::create_empty();
    stream->add_chunk_at(0, file_data.bytes().slice(0, two_thirds));
    stream->add_chunk_at(CUES_START, file_data.bytes().slice(CUES_START));
    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    auto scan_cursor = stream->create_cursor();
    scan_cursor->set_is_blocking(false);

    auto scan = [&](size_t end) {
        Vector<Media::MediaStream::ByteRange> byte_ranges { { 0, end }, { CUES_START, file_data.size() } };
        auto scans = reader.buffered_time_ranges_by_track(scan_cursor, byte_ranges);
        return Media::DemuxerScanState::create_from_track_scans(move(scans), reader.duration().value_or(AK::Duration::zero()), false).buffered_ranges();
    };

    auto ranges_1 = scan(one_third);
    EXPECT_EQ(ranges_1.size(), 1u);
    EXPECT_EQ(ranges_1[0].end, AK::Duration::from_milliseconds(51));

    auto ranges_2 = scan(two_thirds);
    EXPECT_EQ(ranges_2.size(), 1u);
    EXPECT_EQ(ranges_2[0].end, AK::Duration::from_milliseconds(531));
}

// big_buck_bunny_5s.webm cluster layout:
//   Cluster 0 (0ms):    byte 482
//   Cluster 1 (500ms):  byte 6128
//   Cluster 2 (1000ms): byte 13177
//   Cluster 3 (1500ms): byte 21628
//   Cluster 4 (2000ms): byte 31913
//   Cluster 5 (2500ms): byte 49246
//   Cluster 6 (3000ms): byte 59860
//   Cluster 7 (3500ms): byte 71977
//   Cluster 8 (4000ms): byte 91687
//   Cluster 9 (4500ms): byte 102297
//   Cues:               byte 113303
//   File size:          113491

static constexpr size_t BBB_CUES_START = 113303;

TEST_CASE(buffered_time_ranges_gap_then_fill)
{
    auto file_data = load_test_file_data("./big_buck_bunny_5s.webm"sv);

    // Buffer clusters 0-3 (0-2s) and clusters 7-9 (3.5-5s), leaving a gap at clusters 4-6 (2-3.5s).
    constexpr size_t first_chunk_end = 31913;
    constexpr size_t second_chunk_start = 71977;
    auto stream = Media::IncrementallyPopulatedStream::create_empty();
    stream->add_chunk_at(0, file_data.bytes().slice(0, first_chunk_end));
    stream->add_chunk_at(BBB_CUES_START, file_data.bytes().slice(BBB_CUES_START));
    stream->close();
    stream->add_chunk_at(second_chunk_start, file_data.bytes().slice(second_chunk_start, BBB_CUES_START - second_chunk_start));
    auto& loop = never_destroyed_event_loop();
    auto demuxer = MUST(Media::Matroska::MatroskaDemuxer::from_stream(stream));

    auto ranges_gap = wait_for_buffered_ranges(loop, *demuxer, [](auto const& ranges) { return ranges.size() == 2; });
    EXPECT_EQ(ranges_gap.size(), 2u);
    EXPECT_EQ(ranges_gap[0].start, AK::Duration::zero());
    EXPECT_EQ(ranges_gap[1].start, AK::Duration::from_milliseconds(3500));
    EXPECT(demuxer->scan_state().reached_end_of_stream);

    // Fill the gap with clusters 4-6.
    stream->add_chunk_at(first_chunk_end, file_data.bytes().slice(first_chunk_end, second_chunk_start - first_chunk_end));
    auto ranges_filled = wait_for_buffered_ranges(loop, *demuxer, [](auto const& ranges) { return ranges.size() == 1; });
    EXPECT_EQ(ranges_filled.size(), 1u);
    EXPECT_EQ(ranges_filled[0].start, AK::Duration::zero());
    EXPECT_EQ(ranges_filled[0].end, AK::Duration::from_nanoseconds(4999666666));
    EXPECT(demuxer->scan_state().reached_end_of_stream);
}

TEST_CASE(buffered_time_ranges_reverse_order_chunks)
{
    auto file_data = load_test_file_data("./big_buck_bunny_5s.webm"sv);

    // Buffer init + clusters 0-2 (0-1.5s) and clusters 7-9 (3.5-5s), then fill the middle.
    constexpr size_t first_chunk_end = 21628;
    constexpr size_t second_chunk_start = 71977;
    NonnullRefPtr<Media::IncrementallyPopulatedStream> stream = Media::IncrementallyPopulatedStream::create_empty();
    stream = Media::IncrementallyPopulatedStream::create_empty();
    stream->add_chunk_at(0, file_data.bytes().slice(0, first_chunk_end));
    stream->add_chunk_at(second_chunk_start, file_data.bytes().slice(second_chunk_start));
    stream->close();
    auto& loop = never_destroyed_event_loop();
    auto demuxer = MUST(Media::Matroska::MatroskaDemuxer::from_stream(stream));

    auto ranges_1 = wait_for_buffered_ranges(loop, *demuxer, [](auto const& ranges) { return ranges.size() == 2; });
    EXPECT_EQ(ranges_1.size(), 2u);
    EXPECT_EQ(ranges_1[0].start, AK::Duration::zero());
    EXPECT_EQ(ranges_1[1].start, AK::Duration::from_milliseconds(3500));

    // Fill the gap with clusters 3-6.
    stream->add_chunk_at(first_chunk_end, file_data.bytes().slice(first_chunk_end, second_chunk_start - first_chunk_end));
    auto ranges_2 = wait_for_buffered_ranges(loop, *demuxer, [](auto const& ranges) { return ranges.size() == 1; });
    EXPECT_EQ(ranges_2.size(), 1u);
    EXPECT_EQ(ranges_2[0].start, AK::Duration::zero());
    EXPECT(ranges_2[0].end > AK::Duration::from_milliseconds(4900));
}

TEST_CASE(buffered_time_ranges_cues_only_tail_does_not_reach_end_of_stream)
{
    auto file_data = load_test_file_data("./big_buck_bunny_5s.webm"sv);

    // The closing bytes hold only the Cues element, so the last cluster's end time remains unknown.
    auto stream = Media::IncrementallyPopulatedStream::create_empty();
    stream->add_chunk_at(0, file_data.bytes().slice(0, 21628));
    stream->add_chunk_at(BBB_CUES_START, file_data.bytes().slice(BBB_CUES_START));
    stream->close();
    auto& loop = never_destroyed_event_loop();
    auto demuxer = MUST(Media::Matroska::MatroskaDemuxer::from_stream(stream));

    (void)wait_for_buffered_ranges(loop, *demuxer, [](auto const& ranges) { return !ranges.is_empty(); });
    EXPECT(!demuxer->scan_state().reached_end_of_stream);
}

TEST_CASE(buffered_time_ranges_intersect_tracks)
{
    // vp9_in_webm.webm contains a VP9 video track (11ms-1011ms) and an Opus audio track (0.5ms-1021.5ms). Both tracks
    // have data from the first cluster, so both start at zero, and since both reach the end of the stream, the video
    // track does not cut off the audio track that runs longer.
    auto file_data = load_test_file_data("./vp9_in_webm.webm"sv);
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(file_data);
    auto& loop = never_destroyed_event_loop();
    auto demuxer = MUST(Media::Matroska::MatroskaDemuxer::from_stream(stream));

    (void)wait_for_buffered_ranges(loop, *demuxer, [](auto const& ranges) { return !ranges.is_empty(); });

    auto const& scan_state = demuxer->scan_state();
    EXPECT(scan_state.reached_end_of_stream);
    EXPECT_EQ(scan_state.track_buffered_ranges.size(), 2u);

    auto ranges = scan_state.buffered_ranges();
    EXPECT_EQ(ranges.size(), 1u);
    if (ranges.is_empty())
        return;
    EXPECT_EQ(ranges[0].start, AK::Duration::zero());
    EXPECT_EQ(ranges[0].end, AK::Duration::from_microseconds(1021500));
}

TEST_CASE(buffered_time_ranges_evicted_start)
{
    // Simulate data eviction by scanning buffered ranges with the full file first,
    // then with a byte range whose start is later (as if the beginning was evicted).
    auto file_data = load_test_file_data("./big_buck_bunny_5s.webm"sv);
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(file_data);
    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    auto cursor = stream->create_cursor();

    // Get buffered ranges for the full file.
    Vector<Media::MediaStream::ByteRange> byte_ranges;
    byte_ranges.append({ 0, file_data.size() });
    auto time_ranges = reader.buffered_time_ranges_by_track(cursor, byte_ranges).first().time_ranges;
    EXPECT_EQ(time_ranges.size(), 1u);
    EXPECT_EQ(time_ranges[0].start, AK::Duration::zero());
    EXPECT_EQ(time_ranges[0].end, AK::Duration::from_nanoseconds(4999666666));

    // Simulate eviction of the first four clusters.
    byte_ranges[0] = { 31913, file_data.size() };
    time_ranges = reader.buffered_time_ranges_by_track(cursor, byte_ranges).first().time_ranges;
    EXPECT_EQ(time_ranges.size(), 1u);
    EXPECT_EQ(time_ranges[0].start, AK::Duration::from_milliseconds(2000));
    EXPECT_EQ(time_ranges[0].end, AK::Duration::from_nanoseconds(4999666666));
}

TEST_CASE(buffered_time_ranges_evicted_start_appended_end)
{
    // Simulate data eviction by calling buffered_time_ranges with an early portion of the file,
    // then again with a new range that does not overlap.
    auto file_data = load_test_file_data("./big_buck_bunny_5s.webm"sv);
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(file_data);
    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    auto cursor = stream->create_cursor();

    // Get buffered ranges with only the first two clusters available.
    Vector<Media::MediaStream::ByteRange> byte_ranges;
    byte_ranges.append({ 0, 21628 });
    auto time_ranges = reader.buffered_time_ranges_by_track(cursor, byte_ranges).first().time_ranges;
    EXPECT_EQ(time_ranges.size(), 1u);
    EXPECT_EQ(time_ranges[0].start, AK::Duration::zero());
    EXPECT_EQ(time_ranges[0].end, AK::Duration::from_nanoseconds(1499666666));

    // Get buffered ranges with only clusters 8 and 9 available.
    byte_ranges[0] = { 91687, 113303 };
    time_ranges = reader.buffered_time_ranges_by_track(cursor, byte_ranges).first().time_ranges;
    EXPECT_EQ(time_ranges.size(), 1u);
    EXPECT_EQ(time_ranges[0].start, AK::Duration::from_milliseconds(4000));
    EXPECT_EQ(time_ranges[0].end, AK::Duration::from_nanoseconds(4999666666));

    // Get buffered ranges with a byte range containing no clusters.
    byte_ranges[0] = { 113303, file_data.size() };
    time_ranges = reader.buffered_time_ranges_by_track(cursor, byte_ranges).first().time_ranges;
    EXPECT_EQ(time_ranges.size(), 0u);
}

TEST_CASE(track_entry_parses_its_codec_private_configuration_record)
{
    auto data = make_matroska_with_av1_track(WithColorElement::No);
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(data);
    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    auto track_entry = MUST(reader.track_for_track_number(1));

    EXPECT(track_entry->parsed_codec().has_value());
    EXPECT_EQ(track_entry->parsed_codec()->codec_id(), Media::CodecID::AV1);
    EXPECT_EQ(track_entry->parsed_codec()->av1_parameters()->level, 8);

    auto track = Media::Matroska::track_from_track_entry(*track_entry, true);
    EXPECT_EQ(track.video_data().color_metadata.cicp.color_primaries(), Media::ColorPrimaries::BT2020);
    EXPECT_EQ(track.video_data().color_metadata.cicp.transfer_characteristics(), Media::TransferCharacteristics::SMPTE2084);
}

TEST_CASE(color_element_overrides_the_codec_private_configuration_record)
{
    auto data = make_matroska_with_av1_track(WithColorElement::Yes);
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(data);
    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    auto track_entry = MUST(reader.track_for_track_number(1));

    auto track = Media::Matroska::track_from_track_entry(*track_entry, true);
    EXPECT_EQ(track.video_data().color_metadata.cicp.color_primaries(), Media::ColorPrimaries::BT709);
    EXPECT_EQ(track.video_data().color_metadata.cicp.transfer_characteristics(), Media::TransferCharacteristics::BT709);
}

TEST_CASE(color_element_code_points_wider_than_a_byte_are_reserved_instead_of_truncated)
{
    auto data = make_matroska_with_av1_track(WithColorElement::WithCodePointsWiderThanAByte);
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(data);
    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    auto track_entry = MUST(reader.track_for_track_number(1));

    auto color_format = track_entry->video_track().value().color_format;
    EXPECT_EQ(color_format.color_primaries, Media::ColorPrimaries::Reserved);
    EXPECT_EQ(color_format.transfer_characteristics, Media::TransferCharacteristics::Reserved);
    EXPECT_EQ(color_format.matrix_coefficients, Media::MatrixCoefficients::Reserved);

    auto track = Media::Matroska::track_from_track_entry(*track_entry, true);
    EXPECT_EQ(track.video_data().color_metadata.cicp.color_primaries(), Media::ColorPrimaries::BT2020);
    EXPECT_EQ(track.video_data().color_metadata.cicp.transfer_characteristics(), Media::TransferCharacteristics::SMPTE2084);
}

TEST_CASE(color_element_adds_high_dynamic_range_metadata_to_the_codec_private_colors)
{
    auto data = make_matroska_with_av1_track(WithColorElement::WithOnlyHighDynamicRangeMetadata);
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(data);
    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    auto track_entry = MUST(reader.track_for_track_number(1));

    auto track = Media::Matroska::track_from_track_entry(*track_entry, true);
    auto const& color_metadata = track.video_data().color_metadata;
    EXPECT_EQ(color_metadata.cicp.color_primaries(), Media::ColorPrimaries::BT2020);
    EXPECT_EQ(color_metadata.cicp.transfer_characteristics(), Media::TransferCharacteristics::SMPTE2084);

    EXPECT(color_metadata.content_light_level_information.has_value());
    EXPECT_EQ(color_metadata.content_light_level_information->maximum_content_light_level, 1005);
    EXPECT_EQ(color_metadata.content_light_level_information->maximum_frame_average_light_level, 315);

    EXPECT(color_metadata.mastering_display_color_volume.has_value());
    auto const& volume = *color_metadata.mastering_display_color_volume;
    EXPECT_APPROXIMATE(volume.red.x, 0.708f);
    EXPECT_APPROXIMATE(volume.green.y, 0.797f);
    EXPECT_APPROXIMATE(volume.blue.x, 0.131f);
    EXPECT_APPROXIMATE(volume.white_point.y, 0.3290f);
    EXPECT_APPROXIMATE(volume.maximum_luminance, 1000.0f);
    EXPECT_APPROXIMATE(volume.minimum_luminance, 0.005f);
}

TEST_CASE(mastering_metadata_with_a_non_finite_value_is_left_out)
{
    auto data = make_matroska_with_av1_track(WithColorElement::WithInfiniteMasteringLuminance);
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(data);
    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    auto track_entry = MUST(reader.track_for_track_number(1));

    auto track = Media::Matroska::track_from_track_entry(*track_entry, true);
    auto const& color_metadata = track.video_data().color_metadata;
    EXPECT(!color_metadata.mastering_display_color_volume.has_value());
    EXPECT(color_metadata.content_light_level_information.has_value());
}

TEST_CASE(mastering_metadata_missing_its_chromaticities_or_out_of_their_range_is_left_out)
{
    for (auto with_color_element : { WithColorElement::WithOnlyMasteringLuminances, WithColorElement::WithOutOfRangeMasteringChromaticity }) {
        auto data = make_matroska_with_av1_track(with_color_element);
        auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(data);
        auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
        auto track_entry = MUST(reader.track_for_track_number(1));

        auto track = Media::Matroska::track_from_track_entry(*track_entry, true);
        auto const& color_metadata = track.video_data().color_metadata;
        EXPECT(!color_metadata.mastering_display_color_volume.has_value());
        EXPECT(color_metadata.content_light_level_information.has_value());
    }
}

TEST_CASE(mastering_metadata_with_a_float_of_an_invalid_size_is_left_out)
{
    auto data = make_matroska_with_av1_track(WithColorElement::WithTwoByteMasteringLuminance);
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(data);
    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    auto track_entry = MUST(reader.track_for_track_number(1));

    auto track = Media::Matroska::track_from_track_entry(*track_entry, true);
    auto const& color_metadata = track.video_data().color_metadata;
    EXPECT(!color_metadata.mastering_display_color_volume.has_value());
    EXPECT(color_metadata.content_light_level_information.has_value());
}

TEST_CASE(light_level_integer_too_large_to_read_is_skipped)
{
    auto data = make_matroska_with_av1_track(WithColorElement::WithNineByteMaximumContentLightLevel);
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(data);
    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    auto track_entry = MUST(reader.track_for_track_number(1));

    auto track = Media::Matroska::track_from_track_entry(*track_entry, true);
    auto const& color_metadata = track.video_data().color_metadata;
    EXPECT(color_metadata.mastering_display_color_volume.has_value());
    EXPECT(color_metadata.content_light_level_information.has_value());
    if (color_metadata.content_light_level_information.has_value()) {
        EXPECT_EQ(color_metadata.content_light_level_information->maximum_content_light_level, 0);
        EXPECT_EQ(color_metadata.content_light_level_information->maximum_frame_average_light_level, 315);
    }
}

// HDR10+ with one processing window whose brightest component is 364.1 cd/m².
// clang-format off
constexpr auto HDR10_PLUS_T35_MESSAGE = to_array<u8>({
    0xb5, 0x00, 0x3c, 0x00, 0x01, 0x04, 0x01, 0x40, 0x00, 0x0c, 0x80, 0x0a, 0x1c, 0x0e, 0x39, 0x02,
    0x14, 0x01, 0x0a, 0x04, 0x08, 0x01, 0x90, 0x00, 0x00,
});
// clang-format on

enum class BlockAdditionsDefect : u8 {
    None,
    OversizedBlockAddID,
    OversizedBlockAdditional,
    BlockAdditionalOverrunningItsParents,
};

static void append_block_group_with_hdr10_plus(ByteBuffer& data, i16 timestamp, BlockAdditionsDefect defect)
{
    auto block_group = begin_ebml_master(data, Media::Matroska::BLOCK_GROUP_ID);
    // Track 1, the timestamp, no flags, and a temporal delimiter OBU as the frame.
    Array<u8, 6> block { 0x81, static_cast<u8>(timestamp >> 8), static_cast<u8>(timestamp & 0xff), 0x00, 0x12, 0x00 };
    append_ebml_binary(data, Media::Matroska::BLOCK_ID, block);
    if (defect == BlockAdditionsDefect::BlockAdditionalOverrunningItsParents) {
        // A two-byte BlockMore holding a BlockAdditional that claims the next 16 bytes.
        append_ebml_id(data, Media::Matroska::BLOCK_ADDITIONS_ID);
        append_ebml_size(data, 4);
        for (u8 byte : { 0xa6, 0x82, 0xa5, 0x90 })
            data.append(byte);
        finish_ebml_master(data, block_group);
        return;
    }
    auto block_additions = begin_ebml_master(data, Media::Matroska::BLOCK_ADDITIONS_ID);
    auto block_more = begin_ebml_master(data, Media::Matroska::BLOCK_MORE_ID);
    if (defect == BlockAdditionsDefect::OversizedBlockAddID) {
        append_ebml_id(data, Media::Matroska::BLOCK_ADD_ID_ID);
        append_ebml_size(data, 9);
        for (u8 byte : { 0, 0, 0, 0, 0, 0, 0, 0, 4 })
            data.append(byte);
    } else {
        append_ebml_uint(data, Media::Matroska::BLOCK_ADD_ID_ID, 4);
    }
    if (defect == BlockAdditionsDefect::OversizedBlockAdditional) {
        // The message still reads as HDR10+ with the padding after it.
        ByteBuffer message;
        message.append(HDR10_PLUS_T35_MESSAGE.span());
        while (message.size() <= Media::Codecs::HDR10_PLUS_MAXIMUM_T35_MESSAGE_SIZE)
            message.append(0);
        append_ebml_id(data, Media::Matroska::BLOCK_ADDITIONAL_ID);
        append_ebml_size(data, message.size(), 2);
        data.append(message);
    } else {
        append_ebml_binary(data, Media::Matroska::BLOCK_ADDITIONAL_ID, HDR10_PLUS_T35_MESSAGE);
    }
    finish_ebml_master(data, block_more);
    finish_ebml_master(data, block_additions);
    finish_ebml_master(data, block_group);
}

TEST_CASE(malformed_block_additions_are_skipped_without_losing_their_block)
{
    auto data = make_matroska_with_av1_track(WithColorElement::No, [](ByteBuffer& data) {
        append_block_group_with_hdr10_plus(data, 0, BlockAdditionsDefect::OversizedBlockAddID);
        append_block_group_with_hdr10_plus(data, 33, BlockAdditionsDefect::None);
    });
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(data);
    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    auto iterator = MUST(reader.create_sample_iterator(stream->create_cursor(), 1));

    auto first_block = MUST(iterator.next_block());
    EXPECT_EQ(first_block.timestamp().value().to_milliseconds(), 0);
    EXPECT(!first_block.maximum_scene_luminance().has_value());

    auto second_block = MUST(iterator.next_block());
    EXPECT_EQ(second_block.timestamp().value().to_milliseconds(), 33);
    EXPECT(second_block.maximum_scene_luminance().has_value());
    if (second_block.maximum_scene_luminance().has_value())
        EXPECT_APPROXIMATE_WITH_ERROR(second_block.maximum_scene_luminance().value(), 364.1, 0.01);
}

TEST_CASE(block_additional_too_large_to_be_hdr10_plus_is_skipped)
{
    auto data = make_matroska_with_av1_track(WithColorElement::No, [](ByteBuffer& data) {
        append_block_group_with_hdr10_plus(data, 0, BlockAdditionsDefect::OversizedBlockAdditional);
        append_block_group_with_hdr10_plus(data, 33, BlockAdditionsDefect::None);
    });
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(data);
    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    auto iterator = MUST(reader.create_sample_iterator(stream->create_cursor(), 1));

    auto first_block = MUST(iterator.next_block());
    EXPECT(!first_block.maximum_scene_luminance().has_value());
    auto second_block = MUST(iterator.next_block());
    EXPECT(second_block.maximum_scene_luminance().has_value());
}

TEST_CASE(block_additional_overrunning_its_parents_is_skipped_without_reading_into_the_next_block)
{
    auto data = make_matroska_with_av1_track(WithColorElement::No, [](ByteBuffer& data) {
        append_block_group_with_hdr10_plus(data, 0, BlockAdditionsDefect::BlockAdditionalOverrunningItsParents);
        append_block_group_with_hdr10_plus(data, 33, BlockAdditionsDefect::None);
    });
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(data);
    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    auto iterator = MUST(reader.create_sample_iterator(stream->create_cursor(), 1));

    auto first_block = MUST(iterator.next_block());
    EXPECT_EQ(first_block.timestamp().value().to_milliseconds(), 0);
    EXPECT(!first_block.maximum_scene_luminance().has_value());

    auto second_block_or_error = iterator.next_block();
    EXPECT(!second_block_or_error.is_error());
    if (second_block_or_error.is_error())
        return;
    auto second_block = second_block_or_error.release_value();
    EXPECT_EQ(second_block.timestamp().value().to_milliseconds(), 33);
    EXPECT(second_block.maximum_scene_luminance().has_value());
}

TEST_CASE(simple_block_extending_past_the_representable_size_is_corrupted)
{
    // A SimpleBlock placed as high as a cursor can be seeked, whose declared size reaches past that.
    auto stream = Media::IncrementallyPopulatedStream::create_empty();
    stream->set_expected_size(NumericLimits<u64>::max());
    auto block_position = static_cast<u64>(NumericLimits<i64>::max()) - 8;
    Array<u8, 8> simple_block { 0x88, 0x81, 0x00, 0x00, 0x80, 0x11, 0x22, 0x33 };
    stream->add_chunk_at(block_position, simple_block);

    auto cursor = stream->create_cursor();
    cursor->set_is_blocking(false);
    Media::Matroska::Streamer streamer { cursor };
    MUST(streamer.seek_to_position(block_position));

    Media::Matroska::TrackBlockContexts contexts;
    auto result = Media::Matroska::Reader::parse_simple_block(streamer, AK::Duration::zero(), 1'000'000, contexts);
    EXPECT(result.is_error());
    EXPECT_EQ(result.error().category(), Media::DecoderErrorCategory::Corrupted);

    // Nothing in the stream lies past what a cursor can address.
    EXPECT(streamer.seek_to_position(NumericLimits<u64>::max() - 8).is_error());
}

TEST_CASE(unknown_track_type_values_are_invalid)
{
    EXPECT_EQ(Media::Matroska::TrackEntry::track_type_from_element_value(33), Media::Matroska::TrackEntry::TrackType::Metadata);
    EXPECT_EQ(Media::Matroska::TrackEntry::track_type_from_element_value(5), Media::Matroska::TrackEntry::TrackType::Invalid);
    EXPECT_EQ(Media::Matroska::TrackEntry::track_type_from_element_value(NumericLimits<u64>::max()), Media::Matroska::TrackEntry::TrackType::Invalid);

    // Every value the element can carry maps to a track type without trapping.
    EXPECT_EQ(Media::Matroska::track_type_from_matroska_track_type(Media::Matroska::TrackEntry::TrackType::Metadata), Media::TrackType::Subtitles);
    EXPECT_EQ(Media::Matroska::track_type_from_matroska_track_type(Media::Matroska::TrackEntry::TrackType::Control), Media::TrackType::Unknown);
}

TEST_CASE(strings_past_the_metadata_string_limit_are_corrupted)
{
    auto track_entry = MUST(parse_track_entry(make_track_entry_with_element_of_size(Media::Matroska::TRACK_NAME_ID, Media::MAX_METADATA_STRING_SIZE)));
    auto name = track_entry->name();
    EXPECT_EQ(name.bytes().size(), Media::MAX_METADATA_STRING_SIZE);

    auto result = parse_track_entry(make_track_entry_with_element_of_size(Media::Matroska::TRACK_NAME_ID, Media::MAX_METADATA_STRING_SIZE + 1));
    EXPECT(result.is_error());
    EXPECT_EQ(result.error().category(), Media::DecoderErrorCategory::Corrupted);
}

TEST_CASE(codec_private_data_past_the_codec_configuration_limit_is_corrupted)
{
    auto result = parse_track_entry(make_track_entry_with_element_of_size(Media::Matroska::TRACK_CODEC_PRIVATE_ID, Media::MAX_CODEC_CONFIGURATION_SIZE + 1));
    EXPECT(result.is_error());
    EXPECT_EQ(result.error().category(), Media::DecoderErrorCategory::Corrupted);
}

static void append_simple_block(ByteBuffer& data, i16 timestamp)
{
    // Track 1, the timestamp, the keyframe flag, and a temporal delimiter OBU as the frame.
    Array<u8, 6> block { 0x81, static_cast<u8>(timestamp >> 8), static_cast<u8>(timestamp & 0xff), 0x80, 0x12, 0x00 };
    append_ebml_binary(data, Media::Matroska::SIMPLE_BLOCK_ID, block);
}

TEST_CASE(block_timestamps_saturate_when_the_timestamp_scale_overflows_them)
{
    Function<void(ByteBuffer&)> append_cluster_contents = [](ByteBuffer& data) {
        append_simple_block(data, NumericLimits<i16>::min());
        append_simple_block(data, 4);
    };
    auto data = make_matroska_with_av1_track(WithColorElement::No, append_cluster_contents, 1ull << 62);
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(data);
    auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    auto iterator = MUST(reader.create_sample_iterator(stream->create_cursor(), 1));

    auto first_block = MUST(iterator.next_block());
    EXPECT_EQ(first_block.timestamp().value(), AK::Duration::from_nanoseconds(NumericLimits<i64>::min()));
    auto second_block = MUST(iterator.next_block());
    EXPECT_EQ(second_block.timestamp().value(), AK::Duration::from_nanoseconds(NumericLimits<i64>::max()));
}

TEST_CASE(segment_duration_is_truncated_to_nanoseconds_and_ignored_when_nan)
{
    auto parse_duration = [](double duration) {
        auto data = make_matroska_with_av1_track(WithColorElement::No, {}, 1'000'000, duration);
        auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(data);
        auto reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
        return reader.duration();
    };

    EXPECT_EQ(parse_duration(1.0000019), AK::Duration::from_nanoseconds(1'000'001));
    EXPECT_EQ(parse_duration(-1.0000019), AK::Duration::from_nanoseconds(-1'000'001));
    EXPECT_EQ(parse_duration(1e300), AK::Duration::from_nanoseconds(NumericLimits<i64>::max()));
    EXPECT_EQ(parse_duration(-1e300), AK::Duration::from_nanoseconds(NumericLimits<i64>::min()));
    EXPECT(!parse_duration(AK::NaN<double>).has_value());
}
