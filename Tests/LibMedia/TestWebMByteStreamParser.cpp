/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/File.h>
#include <LibMedia/MediaSourceExtensions/WebMByteStreamParser.h>
#include <LibMedia/ReadonlyBytesCursor.h>

#include "TestMediaCommon.h"

static Vector<Media::CodedFrame> parse_every_coded_frame(StringView path)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
    auto data = MUST(file->read_until_eof());
    auto cursor = adopt_ref(*new Media::ReadonlyBytesCursor(data.bytes()));
    Media::MediaSourceExtensions::WebMByteStreamParser parser;

    Vector<Media::CodedFrame> coded_frames;
    while (true) {
        // The segment parser loop waits for more data where the bytes run out.
        if (auto skip_result = parser.skip_ignored_bytes(*cursor); skip_result.is_error()) {
            EXPECT_EQ(skip_result.error().category(), Media::DecoderErrorCategory::EndOfStream);
            return coded_frames;
        }
        if (cursor->position() >= data.size())
            return coded_frames;

        auto segment_type = MUST(parser.sniff_segment_type(*cursor));
        if (segment_type == Media::MediaSourceExtensions::SegmentType::InitializationSegment) {
            MUST(parser.parse_initialization_segment(*cursor));
            continue;
        }
        VERIFY(segment_type == Media::MediaSourceExtensions::SegmentType::MediaSegment);
        while (true) {
            auto position = cursor->position();
            auto result = MUST(parser.parse_media_segment(*cursor));
            auto made_progress = !result.coded_frames.is_empty() || cursor->position() != position;
            for (auto& demuxed_coded_frame : result.coded_frames)
                coded_frames.append(move(demuxed_coded_frame.coded_frame));
            if (result.completed_segment)
                break;
            // All of the file is already given to the parser, so a cluster it cannot finish will never finish.
            if (!made_progress) {
                FAIL("The file ends inside a cluster");
                return coded_frames;
            }
        }
    }
}

TEST_CASE(a_cluster_whose_header_is_incomplete_waits_for_more_data)
{
    auto file = MUST(Core::File::open("./vp9_alpha_ramp.webm"sv, Core::File::OpenMode::Read));
    auto data = MUST(file->read_until_eof());

    auto parse_up_to_the_first_cluster = [](Media::MediaSourceExtensions::WebMByteStreamParser& parser, Media::ReadonlyBytesCursor& cursor) {
        while (true) {
            if (parser.skip_ignored_bytes(cursor).is_error())
                return Media::MediaSourceExtensions::SegmentType::Incomplete;
            auto segment_type = MUST(parser.sniff_segment_type(cursor));
            if (segment_type != Media::MediaSourceExtensions::SegmentType::InitializationSegment)
                return segment_type;
            MUST(parser.parse_initialization_segment(cursor));
        }
    };

    size_t cluster_position = 0;
    {
        auto cursor = adopt_ref(*new Media::ReadonlyBytesCursor(data.bytes()));
        Media::MediaSourceExtensions::WebMByteStreamParser parser;
        VERIFY(parse_up_to_the_first_cluster(parser, *cursor) == Media::MediaSourceExtensions::SegmentType::MediaSegment);
        cluster_position = cursor->position();
    }

    size_t incomplete_clusters_parsed = 0;
    for (size_t bytes_of_cluster = 1; bytes_of_cluster <= 32; bytes_of_cluster++) {
        auto cursor = adopt_ref(*new Media::ReadonlyBytesCursor(data.bytes().trim(cluster_position + bytes_of_cluster)));
        Media::MediaSourceExtensions::WebMByteStreamParser parser;
        if (parse_up_to_the_first_cluster(parser, *cursor) != Media::MediaSourceExtensions::SegmentType::MediaSegment)
            continue;

        auto result = parser.parse_media_segment(*cursor);
        if (result.is_error()) {
            FAIL(ByteString::formatted("Parsing {} bytes of a cluster failed: {}", bytes_of_cluster, result.error().description()));
            continue;
        }
        EXPECT(!result.value().completed_segment);
        incomplete_clusters_parsed++;
    }
    EXPECT(incomplete_clusters_parsed > 0);
}

// The file was encoded from hevc_hdr10_plus_in_sei.mkv, so its frames carry the same HDR10+, in BlockAdditions.
TEST_CASE(coded_frames_carry_the_hdr10_plus_scene_peaks_of_their_block_additions)
{
    ScenePeakChecker scene_peaks { hevc_hdr10_plus_in_sei_scene_peaks };
    auto coded_frames = parse_every_coded_frame("./vp9_hdr10_plus_in_block_additions.webm"sv);
    EXPECT_EQ(coded_frames.size(), hevc_hdr10_plus_in_sei_scene_peaks.size());
    for (auto const& coded_frame : coded_frames)
        scene_peaks.check(coded_frame.presentation_timestamp(), coded_frame.maximum_scene_luminance());
    scene_peaks.expect_every_frame_checked();
}

TEST_CASE(coded_frames_of_a_track_with_alpha_carry_the_alpha_of_their_block_additions)
{
    auto coded_frames = parse_every_coded_frame("./vp9_alpha_ramp.webm"sv);
    EXPECT_EQ(coded_frames.size(), 10u);
    for (auto const& coded_frame : coded_frames) {
        EXPECT(has_flag(coded_frame.flags(), Media::FrameFlags::AlphaIsCodedBesidePictures));
        EXPECT(coded_frame.alpha_data().has_value());
    }
}
