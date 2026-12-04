/*
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/MemMem.h>
#include <LibCore/File.h>
#include <LibMedia/Containers/Matroska/MatroskaDemuxer.h>
#include <LibMedia/Containers/Matroska/Utilities.h>
#include <LibTest/TestCase.h>

#include "TransientlyAbortingStream.h"

static Media::CodecID codec_id_for_pcm_track(StringView matroska_codec_id, u64 bit_depth)
{
    auto track_entry = make_ref_counted<Media::Matroska::TrackEntry>();
    track_entry->set_codec_id(MUST(String::from_utf8(matroska_codec_id)));
    track_entry->set_audio_track({ .bit_depth = bit_depth });
    return Media::Matroska::codec_id_from_matroska_track_entry(*track_entry);
}

TEST_CASE(pcm_codec_ids)
{
    EXPECT_EQ(codec_id_for_pcm_track("A_PCM/FLOAT/IEEE"sv, 32), Media::CodecID::F32LE);
    EXPECT_EQ(codec_id_for_pcm_track("A_PCM/FLOAT/IEEE"sv, 64), Media::CodecID::Unknown);

    EXPECT_EQ(codec_id_for_pcm_track("A_PCM/INT/BIG"sv, 8), Media::CodecID::U8);
    EXPECT_EQ(codec_id_for_pcm_track("A_PCM/INT/BIG"sv, 16), Media::CodecID::Unknown);

    EXPECT_EQ(codec_id_for_pcm_track("A_PCM/INT/LIT"sv, 8), Media::CodecID::U8);
    EXPECT_EQ(codec_id_for_pcm_track("A_PCM/INT/LIT"sv, 16), Media::CodecID::S16LE);
    EXPECT_EQ(codec_id_for_pcm_track("A_PCM/INT/LIT"sv, 24), Media::CodecID::S24LE);
    EXPECT_EQ(codec_id_for_pcm_track("A_PCM/INT/LIT"sv, 32), Media::CodecID::S32LE);
    EXPECT_EQ(codec_id_for_pcm_track("A_PCM/INT/LIT"sv, 20), Media::CodecID::Unknown);

    EXPECT_EQ(codec_id_for_pcm_track("A_PCM/FLOAT/IEEE"sv, 0), Media::CodecID::Unknown);
    EXPECT_EQ(codec_id_for_pcm_track("A_PCM/INT/BIG"sv, 0), Media::CodecID::Unknown);
    EXPECT_EQ(codec_id_for_pcm_track("A_PCM/INT/LIT"sv, 0), Media::CodecID::Unknown);
}

// Demuxes a file's video track over and over, each time with a different one of the reads from its first frame onward
// aborted, and hands every frame that comes out to the check. A frame is asked for again after an aborted read.
static void demux_with_each_read_aborted_in_turn(StringView path, size_t expected_frame_count, Function<void(Media::CodedFrame const&)> check_frame)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
    auto file_data = MUST(file->read_until_eof());

    size_t first_frame_position = 0;
    {
        auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(file_data);
        auto demuxer = MUST(Media::Matroska::MatroskaDemuxer::from_stream(stream));
        auto track = MUST(demuxer->get_preferred_track_for_type(Media::TrackType::Video)).release_value();
        MUST(demuxer->create_context_for_track(track));
        auto first_sample = MUST(demuxer->get_next_sample_for_track(track));
        first_frame_position = AK::memmem_optional(file_data.data(), file_data.size(), first_sample.data().data(), first_sample.data().size()).value();
    }

    constexpr size_t reads_to_abort_in_turn = 400;
    size_t frames_asked_for_again = 0;
    for (size_t read_count_before_abort = 0; read_count_before_abort < reads_to_abort_in_turn; read_count_before_abort++) {
        auto stream = TransientlyAbortingStream::create(file_data, first_frame_position, read_count_before_abort);
        // Opening the file reads past the first frame too, and a read aborted then leaves nothing to check here.
        auto demuxer_or_error = Media::Matroska::MatroskaDemuxer::from_stream(stream);
        if (demuxer_or_error.is_error())
            continue;
        auto demuxer = demuxer_or_error.release_value();
        auto track_or_error = demuxer->get_preferred_track_for_type(Media::TrackType::Video);
        if (track_or_error.is_error() || !track_or_error.value().has_value())
            continue;
        auto track = track_or_error.release_value().release_value();
        if (demuxer->create_context_for_track(track).is_error())
            continue;

        size_t frame_count = 0;
        Optional<AK::Duration> last_timestamp;
        while (true) {
            auto sample = demuxer->get_next_sample_for_track(track);
            if (sample.is_error()) {
                if (sample.error().category() == Media::DecoderErrorCategory::Aborted) {
                    frames_asked_for_again++;
                    continue;
                }
                EXPECT_EQ(sample.error().category(), Media::DecoderErrorCategory::EndOfStream);
                break;
            }
            frame_count++;
            if (last_timestamp.has_value())
                EXPECT(sample.value().presentation_timestamp() > last_timestamp.value());
            last_timestamp = sample.value().presentation_timestamp();
            check_frame(sample.value());
        }
        EXPECT_EQ(frame_count, expected_frame_count);
    }
    // The reads that frames are made of were among those aborted.
    EXPECT(frames_asked_for_again > 0);
}

TEST_CASE(a_frame_keeps_what_its_block_additions_say_when_reading_them_is_aborted)
{
    size_t frame_count = 0;
    {
        auto file = MUST(Core::File::open("./vp9_hdr10_plus_in_block_additions.webm"sv, Core::File::OpenMode::Read));
        auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
        auto demuxer = MUST(Media::Matroska::MatroskaDemuxer::from_stream(stream));
        auto track = MUST(demuxer->get_preferred_track_for_type(Media::TrackType::Video)).release_value();
        MUST(demuxer->create_context_for_track(track));
        for (auto sample = demuxer->get_next_sample_for_track(track); !sample.is_error(); sample = demuxer->get_next_sample_for_track(track)) {
            EXPECT(sample.value().maximum_scene_luminance().has_value());
            frame_count++;
        }
    }

    demux_with_each_read_aborted_in_turn("./vp9_hdr10_plus_in_block_additions.webm"sv, frame_count, [](Media::CodedFrame const& frame) {
        EXPECT(frame.maximum_scene_luminance().has_value());
    });
}

static FixedArray<u8> first_codec_configuration(StringView path)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
    auto demuxer = MUST(Media::Matroska::MatroskaDemuxer::from_stream(stream));
    auto track = MUST(demuxer->get_preferred_track_for_type(Media::TrackType::Audio));
    VERIFY(track.has_value());
    MUST(demuxer->create_context_for_track(*track));

    auto sample = MUST(demuxer->get_next_sample_for_track(*track));
    auto configuration = sample.new_codec_configuration();
    VERIFY(configuration.has_value());
    return MUST(FixedArray<u8>::create(*configuration));
}

// A track whose codec ID names the profile may carry no CodecPrivate, leaving the configuration to be rebuilt
// from the ID and the track's sample rate and channel count.
TEST_CASE(aac_configuration_is_rebuilt_for_tracks_without_codec_private_data)
{
    auto low_complexity = first_codec_configuration("./aac_lc_legacy_codec_id_in_matroska.mka"sv);
    EXPECT_EQ(low_complexity.span(), first_codec_configuration("./aac_lc_in_matroska.mka"sv).span());

    auto spectral_band_replication = first_codec_configuration("./he_aac_legacy_codec_id_in_matroska.mka"sv);
    EXPECT_EQ(spectral_band_replication.span(), first_codec_configuration("./he_aac_in_matroska.mka"sv).span());
}

TEST_CASE(seek_past_eos)
{
    auto file = MUST(Core::File::open("./vfr.mkv"sv, Core::File::OpenMode::Read));
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
    auto demuxer = MUST(Media::Matroska::MatroskaDemuxer::from_stream(stream));

    auto optional_track = MUST(demuxer->get_preferred_track_for_type(Media::TrackType::Video));
    EXPECT(optional_track.has_value());
    auto track = optional_track.release_value();
    MUST(demuxer->create_context_for_track(track));

    AK::Duration last_timestamp;
    while (true) {
        auto sample_result = demuxer->get_next_sample_for_track(track);
        if (sample_result.is_error()) {
            EXPECT_EQ(sample_result.error().category(), Media::DecoderErrorCategory::EndOfStream);
            break;
        }
        last_timestamp = sample_result.release_value().presentation_timestamp();
    }
    EXPECT_EQ(last_timestamp, AK::Duration::from_milliseconds(30126));

    auto seek_time = AK::Duration::from_milliseconds(31000);
    auto seek_result = MUST(demuxer->seek_to_most_recent_keyframe(track, seek_time, Media::DemuxerSeekOptions::None));
    EXPECT_EQ(seek_result, Media::DemuxerSeekResult::KeptCurrentPosition);
    auto sample_result_after_seek = demuxer->get_next_sample_for_track(track);
    EXPECT(sample_result_after_seek.is_error());
    EXPECT_EQ(sample_result_after_seek.error().category(), Media::DecoderErrorCategory::EndOfStream);
}

TEST_CASE(the_demuxer_tells_webm_apart_from_other_matroska)
{
    auto name_of_demuxer_for = [](StringView path) {
        auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
        auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
        return MUST(Media::Matroska::MatroskaDemuxer::from_stream(stream))->name();
    };
    EXPECT_EQ(name_of_demuxer_for("./vp9_in_webm.webm"sv), "WebM Demuxer"sv);
    EXPECT_EQ(name_of_demuxer_for("./avc_in_matroska.mkv"sv), "Matroska Demuxer"sv);
}

TEST_CASE(frames_of_a_track_with_alpha_carry_the_alpha_of_their_block_additions)
{
    auto file = MUST(Core::File::open("./vp9_alpha_ramp.webm"sv, Core::File::OpenMode::Read));
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
    auto demuxer = MUST(Media::Matroska::MatroskaDemuxer::from_stream(stream));
    auto track = MUST(demuxer->get_preferred_track_for_type(Media::TrackType::Video)).release_value();
    MUST(demuxer->create_context_for_track(track));

    size_t frame_count = 0;
    while (true) {
        auto sample = demuxer->get_next_sample_for_track(track);
        if (sample.is_error())
            break;
        frame_count++;
        EXPECT(has_flag(sample.value().flags(), Media::FrameFlags::AlphaIsCodedBesidePictures));
        auto alpha_data = sample.value().alpha_data();
        EXPECT(alpha_data.has_value());
        // VP9 Bitstream Specification v0.6, 6.2 and 7.2: the alpha is a VP9 frame, whose leading frame_marker is 2.
        if (alpha_data.has_value())
            EXPECT_EQ(alpha_data.value()[0] >> 6, 0b10);
    }
    EXPECT_EQ(frame_count, 10u);
}

TEST_CASE(a_frame_keeps_its_alpha_when_reading_it_is_aborted)
{
    demux_with_each_read_aborted_in_turn("./vp9_alpha_ramp.webm"sv, 10, [](Media::CodedFrame const& frame) {
        EXPECT(frame.alpha_data().has_value());
    });
}

TEST_CASE(only_the_codecs_that_define_alpha_in_block_additions_are_taken_to_have_it)
{
    auto has_alpha = [](StringView matroska_codec_id, bool says_block_additions_hold_alpha) {
        auto track_entry = make_ref_counted<Media::Matroska::TrackEntry>();
        track_entry->set_codec_id(MUST(String::from_utf8(matroska_codec_id)));
        Media::Matroska::TrackEntry::VideoTrack video_track;
        video_track.says_block_additions_hold_alpha = says_block_additions_hold_alpha;
        track_entry->set_video_track(video_track);
        return Media::Matroska::track_has_alpha_in_block_additions(*track_entry);
    };
    EXPECT(has_alpha("V_VP8"sv, true));
    EXPECT(has_alpha("V_VP9"sv, true));
    EXPECT(!has_alpha("V_VP9"sv, false));
    EXPECT(!has_alpha("V_AV1"sv, true));
    EXPECT(!has_alpha("V_MPEGH/ISO/HEVC"sv, true));
    EXPECT(!has_alpha("V_MPEG4/ISO/AVC"sv, true));
}

TEST_CASE(frames_of_a_track_without_alpha_carry_none_from_their_block_additions)
{
    // The track's blocks have additions, but nothing says that they are alpha.
    auto file = MUST(Core::File::open("./vp9_hdr10_plus_in_block_additions.webm"sv, Core::File::OpenMode::Read));
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
    auto demuxer = MUST(Media::Matroska::MatroskaDemuxer::from_stream(stream));
    auto track = MUST(demuxer->get_preferred_track_for_type(Media::TrackType::Video)).release_value();
    MUST(demuxer->create_context_for_track(track));
    auto sample = MUST(demuxer->get_next_sample_for_track(track));
    EXPECT(!has_flag(sample.flags(), Media::FrameFlags::AlphaIsCodedBesidePictures));
    EXPECT(!sample.alpha_data().has_value());
}
