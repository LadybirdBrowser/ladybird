/*
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/File.h>
#include <LibMedia/Containers/Matroska/MatroskaDemuxer.h>
#include <LibMedia/Containers/Matroska/Utilities.h>
#include <LibTest/TestCase.h>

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
