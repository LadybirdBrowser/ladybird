/*
 * Copyright (c) 2022-2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/Function.h>
#include <AK/NeverDestroyed.h>
#include <AK/Optional.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibMedia/Containers/Matroska/MatroskaDemuxer.h>
#include <LibMedia/Containers/Matroska/Reader.h>
#include <LibMedia/Containers/Matroska/Utilities.h>
#include <LibMedia/Demuxer.h>
#include <LibMedia/DemuxerRegistry.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibMediaCodecs/VideoDecoder.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibTest/TestCase.h>

static inline Core::EventLoop& never_destroyed_event_loop()
{
    static NeverDestroyed<Core::EventLoop> s_event_loop;
    return *s_event_loop;
}

template<typename T>
static inline void decode_video(StringView path, size_t expected_frame_count, T create_decoder)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
    auto matroska_reader = MUST(Media::Matroska::Reader::from_stream(stream->create_cursor()));
    RefPtr<Media::Matroska::TrackEntry const> video_track_entry;
    MUST(matroska_reader.for_each_track_of_type(Media::Matroska::TrackEntry::TrackType::Video, [&](Media::Matroska::TrackEntry const& track_entry) -> Media::DecoderErrorOr<IterationDecision> {
        video_track_entry = track_entry;
        return IterationDecision::Break;
    }));
    EXPECT(video_track_entry);

    auto codec_id = Media::Matroska::codec_id_from_matroska_track_entry(*video_track_entry);
    auto iterator = MUST(matroska_reader.create_sample_iterator(stream->create_cursor(), video_track_entry->track_number()));
    size_t frame_count = 0;
    NonnullOwnPtr<Media::VideoDecoder> decoder = create_decoder(*video_track_entry);

    auto last_timestamp = AK::Duration::min();

    while (frame_count <= expected_frame_count) {
        auto block_result = iterator.next_block();
        if (block_result.is_error() && block_result.error().category() == Media::DecoderErrorCategory::EndOfStream) {
            EXPECT_EQ(frame_count, expected_frame_count);
            return;
        }

        auto block = block_result.release_value();
        EXPECT(block.timestamp().has_value());
        auto frames = MUST(iterator.get_frames(block));
        for (auto& frame : frames) {
            auto timestamp = block.timestamp().value();
            Media::CodedFrame coded_frame { codec_id, timestamp, timestamp, block.duration().value_or(AK::Duration::zero()),
                block.only_keyframes() ? Media::FrameFlags::Keyframe : Media::FrameFlags::None,
                move(frame) };
            MUST(decoder->receive_coded_data(coded_frame, Media::DecodeIntent::Output));
            while (true) {
                auto decoded_frame_result = decoder->take_next_output({});
                if (decoded_frame_result.is_error()) {
                    if (decoded_frame_result.error().category() == Media::DecoderErrorCategory::NeedsMoreInput)
                        break;
                    VERIFY_NOT_REACHED();
                }
                auto decoded_frame = decoded_frame_result.release_value();

                EXPECT(last_timestamp <= decoded_frame->timestamp());
                last_timestamp = decoded_frame->timestamp();
            }
            frame_count++;
        }
    }

    VERIFY_NOT_REACHED();
}

static inline NonnullRefPtr<Media::IncrementallyPopulatedStream> load_test_file(StringView path)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
    return Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
}

static inline NonnullRefPtr<Media::Demuxer> create_demuxer(NonnullRefPtr<Media::IncrementallyPopulatedStream> const& stream)
{
    return MUST(Media::create_demuxer(stream));
}

struct ExpectedScenePeak {
    i64 milliseconds;
    Optional<double> luminance;
};

// The frames of these files were given scene peaks in decoding order, so a peak that does not follow its frame through
// reordering lands on a frame expecting another.
static constexpr Array<ExpectedScenePeak, 6> hevc_hdr10_plus_in_sei_scene_peaks { {
    { 0, 100 },
    { 33, 400 },
    { 67, 500 },
    { 100, 300 },
    { 133, 600 },
    { 167, 200 },
} };
// Each frame's RPU takes another path through the syntax: a polynomial mapping, floating point coefficients, a reused
// mapping with compressed display management, nonlinear quantization, no display management at all, and MMR.
static constexpr Array<ExpectedScenePeak, 6> hevc_dolby_vision_rpus_scene_peaks { {
    { 0, 100.1 },
    { 33, 300.33 },
    { 67, 599.56 },
    { 100, 500.44 },
    { 133, {} },
    { 167, 399.72 },
} };

// Each expected frame has to be checked exactly once, whatever order the frames come in.
class ScenePeakChecker {
public:
    explicit ScenePeakChecker(Span<ExpectedScenePeak const> expected_scene_peaks)
        : m_expected_scene_peaks(expected_scene_peaks)
    {
        m_checked.resize(expected_scene_peaks.size());
    }

    void check(AK::Duration timestamp, Optional<float> maximum_scene_luminance)
    {
        Optional<size_t> expected_index;
        for (size_t index = 0; index < m_expected_scene_peaks.size(); index++) {
            if (m_expected_scene_peaks[index].milliseconds == timestamp.to_milliseconds())
                expected_index = index;
        }
        EXPECT(expected_index.has_value());
        if (!expected_index.has_value())
            return;
        EXPECT(!m_checked[expected_index.value()]);
        m_checked[expected_index.value()] = true;

        auto const& expected = m_expected_scene_peaks[expected_index.value()];
        EXPECT_EQ(maximum_scene_luminance.has_value(), expected.luminance.has_value());
        if (!maximum_scene_luminance.has_value() || !expected.luminance.has_value())
            return;
        EXPECT(isfinite(maximum_scene_luminance.value()));
        EXPECT_APPROXIMATE_WITH_ERROR(maximum_scene_luminance.value(), expected.luminance.value(), 0.5);
    }

    void expect_every_frame_checked() const
    {
        for (auto checked : m_checked)
            EXPECT(checked);
    }

private:
    Span<ExpectedScenePeak const> m_expected_scene_peaks;
    Vector<bool> m_checked;
};
