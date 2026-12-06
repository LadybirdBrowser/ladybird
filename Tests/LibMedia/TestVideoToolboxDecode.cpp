/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashTable.h>
#include <LibGfx/Bitmap.h>
#include <LibMedia/DemuxerRegistry.h>
#include <LibMediaCodecs/CodecParameters.h>
#include <LibMediaCodecs/Codecs/AV1.h>
#include <LibMediaCodecs/Codecs/H264.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibMediaCodecs/VideoFramePool.h>
#include <LibMediaCodecs/VideoSurface.h>
#include <LibMediaCodecs/VideoToolbox/VideoToolboxVideoDecoder.h>

#include "TestMediaCommon.h"

namespace {

struct Decoding {
    NonnullOwnPtr<Media::VideoToolbox::VideoToolboxVideoDecoder> decoder;
    NonnullRefPtr<Media::Demuxer> demuxer;
    Media::Track track;

    Media::DecoderErrorOr<NonnullRefPtr<Media::VideoFrame>> next_frame() const
    {
        while (true) {
            auto frame_result = decoder->take_next_output(track.video_data().color_metadata);
            if (!frame_result.is_error() || frame_result.error().category() != Media::DecoderErrorCategory::NeedsMoreInput)
                return frame_result;

            auto sample_result = demuxer->get_next_sample_for_track(track);
            if (sample_result.is_error()) {
                decoder->signal_end_of_stream();
                continue;
            }
            TRY(decoder->receive_coded_data(sample_result.release_value(), Media::DecodeIntent::Output));
        }
    }
};

Decoding open_decoding(StringView path, Media::CodecID codec_id)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
    auto demuxer = MUST(Media::create_demuxer(stream));
    auto track = MUST(demuxer->get_preferred_track_for_type(Media::TrackType::Video));
    VERIFY(track.has_value());
    MUST(demuxer->create_context_for_track(*track));

    auto decoder = MUST(Media::VideoToolbox::VideoToolboxVideoDecoder::try_create(codec_id, {}));
    return Decoding { move(decoder), move(demuxer), track.release_value() };
}

// A Mac without a decoder for this codec has nothing to test.
bool decoding_is_unavailable(Media::DecoderError const& error)
{
    return error.category() == Media::DecoderErrorCategory::NotImplemented;
}

}

TEST_CASE(decodes_vp9_onto_surfaces)
{
    auto decoding = open_decoding("./vp9_in_webm.webm"sv, Media::CodecID::VP9);

    auto last_timestamp = AK::Duration::min();
    size_t frame_count = 0;

    while (true) {
        auto frame_result = decoding.next_frame();
        if (frame_result.is_error()) {
            if (decoding_is_unavailable(frame_result.error()))
                return;
            EXPECT_EQ(frame_result.error().category(), Media::DecoderErrorCategory::EndOfStream);
            break;
        }
        auto frame = frame_result.release_value();

        EXPECT_NE(frame->surface(), nullptr);
        // The pixels live on the surface, so there are no planes in the slot's buffer to view.
        EXPECT(!frame->yuv_data().has_value());
        EXPECT_EQ(frame->size(), Gfx::Size<u32>(854, 480));
        EXPECT(last_timestamp <= frame->timestamp());
        last_timestamp = frame->timestamp();
        frame_count++;
    }

    EXPECT_EQ(frame_count, 25u);
}

TEST_CASE(a_format_change_mid_stream_rebuilds_the_session)
{
    // A stream that changes format has to tear the session down, or its later frames are decoded against a
    // description that no longer matches them.
    auto decoding = open_decoding("./vp9_resize.webm"sv, Media::CodecID::VP9);

    Vector<Gfx::Size<u32>> sizes;
    while (true) {
        auto frame_result = decoding.next_frame();
        if (frame_result.is_error()) {
            if (decoding_is_unavailable(frame_result.error()))
                return;
            EXPECT_EQ(frame_result.error().category(), Media::DecoderErrorCategory::EndOfStream);
            break;
        }
        auto size = frame_result.release_value()->size();
        if (sizes.is_empty() || sizes.last() != size)
            sizes.append(size);
    }

    EXPECT_EQ(sizes.size(), 2u);
    if (sizes.size() == 2) {
        EXPECT_EQ(sizes[0], Gfx::Size<u32>(320, 240));
        EXPECT_EQ(sizes[1], Gfx::Size<u32>(640, 480));
    }
}

TEST_CASE(surfaces_are_not_reused_while_their_frames_are_held)
{
    auto decoding = open_decoding("./vp9_in_webm.webm"sv, Media::CodecID::VP9);

    // The media engine recycles surfaces as soon as they fall out of use, and holding a frame is what has to keep
    // one in use. Were that claim missing, these frames would be a handful of surfaces overwriting one another.
    Vector<NonnullRefPtr<Media::VideoFrame>> held_frames;
    HashTable<u32> held_surface_ids;
    while (held_frames.size() < Media::VideoSurfaceBudget::MAX_HELD_SURFACE_COUNT) {
        auto frame_result = decoding.next_frame();
        if (frame_result.is_error() && decoding_is_unavailable(frame_result.error()))
            return;
        auto frame = TRY_OR_FAIL(move(frame_result));
        auto surface = frame->surface();
        EXPECT_NE(surface, nullptr);
        EXPECT(!held_surface_ids.contains(surface->id()));
        held_surface_ids.set(surface->id());
        held_frames.append(move(frame));
    }
}

TEST_CASE(storage_runs_out_while_every_frame_is_held)
{
    auto decoding = open_decoding("./vp9_in_webm.webm"sv, Media::CodecID::VP9);

    Vector<NonnullRefPtr<Media::VideoFrame>> held_frames;
    while (held_frames.size() < Media::VideoSurfaceBudget::MAX_HELD_SURFACE_COUNT) {
        auto frame_result = decoding.next_frame();
        if (frame_result.is_error() && decoding_is_unavailable(frame_result.error()))
            return;
        held_frames.append(TRY_OR_FAIL(move(frame_result)));
    }

    auto exhausted_result = decoding.next_frame();
    EXPECT(exhausted_result.is_error());
    EXPECT_EQ(exhausted_result.error().category(), Media::DecoderErrorCategory::TryAgain);

    // Letting the first frame go makes room for another.
    held_frames.remove(0);
    EXPECT(!decoding.next_frame().is_error());
}

TEST_CASE(only_the_profiles_the_hardware_covers_are_claimed)
{
    auto vp9_codec = [](u8 profile, u8 bit_depth, Media::Subsampling subsampling) {
        return Media::ParsedCodec { Media::Codecs::VP9::Parameters {
            .profile = profile,
            .level = 10,
            .bit_depth = bit_depth,
            .color_parameters = { .subsampling = subsampling, .cicp = {} },
        } };
    };

    using Decoder = Media::VideoToolbox::VideoToolboxVideoDecoder;

    // Without a hardware decoder at all there is nothing to distinguish, so this says nothing either way.
    if (!Decoder::capabilities(Media::ParsedCodec { Media::CodecID::VP9 }).has_value()) {
        warnln("No hardware VP9 decoder available, skipping");
        return;
    }

    EXPECT(Decoder::capabilities(vp9_codec(0, 8, Media::Subsampling::yuv420())).has_value());
    EXPECT(Decoder::capabilities(vp9_codec(2, 10, Media::Subsampling::yuv420())).has_value());

    // 4:2:2 and 4:4:4 have no hardware behind them, and no Apple decoder reaches 12 bits.
    EXPECT(!Decoder::capabilities(vp9_codec(1, 8, Media::Subsampling::yuv422())).has_value());
    EXPECT(!Decoder::capabilities(vp9_codec(3, 10, Media::Subsampling::yuv444())).has_value());
    EXPECT(!Decoder::capabilities(vp9_codec(2, 12, Media::Subsampling::yuv420())).has_value());
}

TEST_CASE(a_codec_string_without_a_profile_is_answered_for_main)
{
    using Decoder = Media::VideoToolbox::VideoToolboxVideoDecoder;

    auto h264_main = Media::parse_codec_parameters_string("avc1.4D401E"sv);
    auto h265_main = Media::parse_codec_parameters_string("hvc1.1.6.L93.B0"sv);
    EXPECT(h264_main.has_value());
    EXPECT(h265_main.has_value());

    EXPECT_EQ(Decoder::capabilities(Media::ParsedCodec { Media::CodecID::H264 }).has_value(), Decoder::capabilities(*h264_main).has_value());
    EXPECT_EQ(Decoder::capabilities(Media::ParsedCodec { Media::CodecID::H265 }).has_value(), Decoder::capabilities(*h265_main).has_value());
}

TEST_CASE(what_the_hardware_decodes_is_claimed_power_efficient)
{
    auto capabilities = Media::VideoToolbox::VideoToolboxVideoDecoder::capabilities(Media::ParsedCodec { Media::CodecID::VP9 });
    if (!capabilities.has_value()) {
        warnln("No hardware VP9 decoder available, skipping");
        return;
    }

    // Hardware is the only thing this decoder is ever chosen for, so anything it claims it claims as power efficient.
    EXPECT(capabilities->power_efficient);
}

TEST_CASE(decodes_av1_onto_surfaces)
{
    auto decoding = open_decoding("./av1_in_webm.webm"sv, Media::CodecID::AV1);

    auto last_timestamp = AK::Duration::min();
    size_t frame_count = 0;

    while (true) {
        auto frame_result = decoding.next_frame();
        if (frame_result.is_error()) {
            if (decoding_is_unavailable(frame_result.error()))
                return;
            EXPECT_EQ(frame_result.error().category(), Media::DecoderErrorCategory::EndOfStream);
            break;
        }
        auto frame = frame_result.release_value();

        EXPECT_NE(frame->surface(), nullptr);
        EXPECT_EQ(frame->size(), Gfx::Size<u32>(854, 480));
        EXPECT(last_timestamp <= frame->timestamp());
        last_timestamp = frame->timestamp();
        frame_count++;
    }

    EXPECT_EQ(frame_count, 25u);
}

TEST_CASE(only_the_av1_profiles_the_hardware_covers_are_claimed)
{
    auto av1_codec = [](u8 profile, u8 bit_depth, Media::Subsampling subsampling) {
        return Media::ParsedCodec { Media::Codecs::AV1::Parameters {
            .profile = profile,
            .level = 8,
            .tier = Media::Codecs::AV1::Tier::Main,
            .bit_depth = bit_depth,
            .optional_fields = { .monochrome = false, .subsampling = subsampling, .chroma_sample_position = 0, .cicp = {} },
        } };
    };

    using Decoder = Media::VideoToolbox::VideoToolboxVideoDecoder;

    if (!Decoder::capabilities(av1_codec(0, 8, Media::Subsampling::yuv420())).has_value()) {
        warnln("No hardware AV1 decoder available, skipping");
        return;
    }

    EXPECT(Decoder::capabilities(av1_codec(2, 10, Media::Subsampling::yuv420())).has_value());

    // Only the profile that subsamples both axes has hardware behind it.
    EXPECT(!Decoder::capabilities(av1_codec(1, 8, Media::Subsampling { false, false })).has_value());
}

// Taking output as it becomes available, the way playback does, is the only shape that can catch a frame handed
// over before an earlier one has arrived. This clip codes its frames out of display order.
TEST_CASE(decodes_h264_onto_surfaces_in_display_order)
{
    auto decoding = open_decoding("./avc.mp4"sv, Media::CodecID::H264);

    auto last_timestamp = AK::Duration::min();
    size_t frame_count = 0;

    while (true) {
        auto frame_result = decoding.next_frame();
        if (frame_result.is_error()) {
            if (decoding_is_unavailable(frame_result.error()))
                return;
            EXPECT_EQ(frame_result.error().category(), Media::DecoderErrorCategory::EndOfStream);
            break;
        }
        auto frame = frame_result.release_value();

        EXPECT_NE(frame->surface(), nullptr);
        EXPECT_EQ(frame->size(), Gfx::Size<u32>(854, 480));
        EXPECT(last_timestamp <= frame->timestamp());
        last_timestamp = frame->timestamp();
        frame_count++;
    }

    EXPECT_EQ(frame_count, 50u);
}

TEST_CASE(decodes_h265_onto_surfaces_in_display_order)
{
    auto decoding = open_decoding("./hevc_10bit.mp4"sv, Media::CodecID::H265);

    auto last_timestamp = AK::Duration::min();
    size_t frame_count = 0;

    while (true) {
        auto frame_result = decoding.next_frame();
        if (frame_result.is_error()) {
            if (decoding_is_unavailable(frame_result.error()))
                return;
            EXPECT_EQ(frame_result.error().category(), Media::DecoderErrorCategory::EndOfStream);
            break;
        }
        auto frame = frame_result.release_value();

        EXPECT_NE(frame->surface(), nullptr);
        EXPECT_EQ(frame->size(), Gfx::Size<u32>(560, 320));
        EXPECT_EQ(frame->bit_depth(), 10);
        EXPECT(last_timestamp <= frame->timestamp());
        last_timestamp = frame->timestamp();
        frame_count++;
    }

    EXPECT_EQ(frame_count, 30u);
}

// This clip's second keyframe is a CRA picture whose three RASL pictures follow it in decoding order and
// precede it in display order.
TEST_CASE(open_gop_leading_pictures_are_kept_while_decoding_runs_through_them)
{
    auto decoding = open_decoding("./hevc_open_gop.mp4"sv, Media::CodecID::H265);

    auto last_timestamp = AK::Duration::min();
    size_t frame_count = 0;
    while (true) {
        auto frame_result = decoding.next_frame();
        if (frame_result.is_error()) {
            if (decoding_is_unavailable(frame_result.error()))
                return;
            EXPECT_EQ(frame_result.error().category(), Media::DecoderErrorCategory::EndOfStream);
            break;
        }
        auto frame = frame_result.release_value();
        EXPECT_EQ(frame->size(), Gfx::Size<u32>(128, 128));
        EXPECT(last_timestamp <= frame->timestamp());
        last_timestamp = frame->timestamp();
        frame_count++;
    }

    // Decoding never restarted, so the pictures the leading pictures reference were all decoded.
    EXPECT_EQ(frame_count, 24u);
}

TEST_CASE(decoding_restarted_at_an_open_gop_drops_its_leading_pictures)
{
    auto decoding = open_decoding("./hevc_open_gop.mp4"sv, Media::CodecID::H265);

    auto first_frame = decoding.next_frame();
    if (first_frame.is_error() && decoding_is_unavailable(first_frame.error())) {
        warnln("No H.265 decoder available, skipping");
        return;
    }
    (void)TRY_OR_FAIL(move(first_frame));

    // A seek leaves the decoder without the pictures that precede the random access point it resumes at.
    auto seek_target = AK::Duration::from_milliseconds(1000);
    EXPECT_EQ(MUST(decoding.demuxer->seek_to_most_recent_keyframe(decoding.track, seek_target)), Media::DemuxerSeekResult::MovedPosition);
    decoding.decoder->flush();

    auto last_timestamp = AK::Duration::min();
    size_t frame_count = 0;
    while (true) {
        auto frame_result = decoding.next_frame();
        if (frame_result.is_error()) {
            EXPECT_EQ(frame_result.error().category(), Media::DecoderErrorCategory::EndOfStream);
            break;
        }
        auto frame = frame_result.release_value();
        // The leading pictures display before the random access point, so none of them can reach the output.
        EXPECT(seek_target <= frame->timestamp());
        EXPECT(last_timestamp <= frame->timestamp());
        last_timestamp = frame->timestamp();
        frame_count++;
    }

    // The random access point and the eleven trailing pictures after it, without its three leading pictures.
    EXPECT_EQ(frame_count, 12u);
}

TEST_CASE(h264_parameter_sets_can_arrive_separately_and_outlive_their_frames)
{
    for (bool sequence_in_band : { false, true }) {
        auto decoding = open_decoding("./avc.mp4"sv, Media::CodecID::H264);
        auto sample = MUST(decoding.demuxer->get_next_sample_for_track(decoding.track));
        auto configuration = sample.new_codec_configuration();
        VERIFY(configuration.has_value());
        auto sets = Media::Codecs::H264::parse_parameter_sets_from_configuration_record(*configuration);
        VERIFY(sets.has_value());
        VERIFY(sets->nal_unit_length_size == 4);

        auto const& initial_sequence = sets->sequence;
        auto const& initial_picture = sets->picture;
        ByteBuffer initial_configuration = MUST(ByteBuffer::copy(configuration->trim(5)));
        MUST(initial_configuration.try_append(static_cast<u8>(0xe0 | (sequence_in_band ? 0 : initial_sequence.size()))));
        auto append_sets = [](ByteBuffer& output, auto const& parameter_sets) {
            for (auto nal_unit : parameter_sets) {
                MUST(output.try_append(static_cast<u8>(nal_unit.size() >> 8)));
                MUST(output.try_append(static_cast<u8>(nal_unit.size())));
                MUST(output.try_append(nal_unit));
            }
        };
        if (!sequence_in_band)
            append_sets(initial_configuration, initial_sequence);
        MUST(initial_configuration.try_append(static_cast<u8>(sequence_in_band ? initial_picture.size() : 0)));
        if (sequence_in_band)
            append_sets(initial_configuration, initial_picture);
        decoding.decoder = MUST(Media::VideoToolbox::VideoToolboxVideoDecoder::try_create(Media::CodecID::H264, initial_configuration));

        {
            ByteBuffer data;
            auto const& in_band_sets = sequence_in_band ? initial_sequence : initial_picture;
            for (auto nal_unit : in_band_sets) {
                for (int shift = 24; shift >= 0; shift -= 8)
                    MUST(data.try_append(static_cast<u8>(nal_unit.size() >> shift)));
                MUST(data.try_append(nal_unit));
            }
            MUST(data.try_append(sample.data()));
            Media::CodedFrame frame { sample.codec_id(), sample.presentation_timestamp(), sample.decode_timestamp(), sample.duration(), sample.flags(), MUST(FixedArray<u8>::create(data.bytes())) };
            auto result = decoding.decoder->receive_coded_data(frame, Media::DecodeIntent::Output);
            if (result.is_error() && decoding_is_unavailable(result.error())) {
                warnln("No H.264 decoder available, skipping");
                return;
            }
            EXPECT(!result.is_error());
            if (result.is_error())
                return;
        }

        // The in-band frame's storage is gone; subsequent frames have no parameter-set updates.
        size_t frame_count = 0;
        auto last_timestamp = AK::Duration::min();
        while (true) {
            auto result = decoding.next_frame();
            if (result.is_error()) {
                EXPECT_EQ(result.error().category(), Media::DecoderErrorCategory::EndOfStream);
                break;
            }
            auto frame = result.release_value();
            EXPECT(last_timestamp <= frame->timestamp());
            last_timestamp = frame->timestamp();
            ++frame_count;
        }
        EXPECT_EQ(frame_count, 50u);
    }
}

TEST_CASE(a_vp9_stream_starting_without_a_keyframe_is_corrupted)
{
    auto decoding = open_decoding("./vp9_in_webm.webm"sv, Media::CodecID::VP9);
    MUST(decoding.demuxer->get_next_sample_for_track(decoding.track));
    auto inter_frame = MUST(decoding.demuxer->get_next_sample_for_track(decoding.track));

    auto result = decoding.decoder->receive_coded_data(inter_frame, Media::DecodeIntent::Output);
    EXPECT(result.is_error());
    EXPECT_EQ(result.error().category(), Media::DecoderErrorCategory::Corrupted);
}

TEST_CASE(an_h264_stream_without_parameter_sets_is_corrupted)
{
    auto decoding = open_decoding("./avc.mp4"sv, Media::CodecID::H264);
    auto sample = MUST(decoding.demuxer->get_next_sample_for_track(decoding.track));
    Media::CodedFrame frame_without_configuration { sample.codec_id(), sample.presentation_timestamp(), sample.decode_timestamp(), sample.duration(), sample.flags(), MUST(FixedArray<u8>::create(sample.data())) };

    auto result = decoding.decoder->receive_coded_data(frame_without_configuration, Media::DecodeIntent::Output);
    EXPECT(result.is_error());
    EXPECT_EQ(result.error().category(), Media::DecoderErrorCategory::Corrupted);
}

TEST_CASE(input_after_the_end_of_stream_is_rejected_until_flushed)
{
    auto decoding = open_decoding("./vp9_in_webm.webm"sv, Media::CodecID::VP9);
    auto first_frame = MUST(decoding.demuxer->get_next_sample_for_track(decoding.track));
    auto second_frame = MUST(decoding.demuxer->get_next_sample_for_track(decoding.track));

    auto first_result = decoding.decoder->receive_coded_data(first_frame, Media::DecodeIntent::Output);
    if (first_result.is_error() && decoding_is_unavailable(first_result.error()))
        return;
    EXPECT(!first_result.is_error());
    decoding.decoder->signal_end_of_stream();

    auto result = decoding.decoder->receive_coded_data(second_frame, Media::DecodeIntent::Output);
    EXPECT(result.is_error());
    EXPECT_EQ(result.error().category(), Media::DecoderErrorCategory::EndOfStream);

    decoding.decoder->flush();
    EXPECT(!decoding.decoder->receive_coded_data(first_frame, Media::DecodeIntent::Output).is_error());
}

// The file's mastering display and content light levels are only in its SEI, not in its sample entry.
TEST_CASE(h265_frames_carry_the_high_dynamic_range_metadata_in_their_bitstream)
{
    auto decoding = open_decoding("./hevc_hdr_metadata_in_sei.mp4"sv, Media::CodecID::H265);
    EXPECT(!decoding.track.video_data().color_metadata.mastering_display_color_volume.has_value());

    size_t frame_count = 0;
    while (true) {
        auto frame_result = decoding.next_frame();
        if (frame_result.is_error()) {
            if (decoding_is_unavailable(frame_result.error()))
                return;
            EXPECT_EQ(frame_result.error().category(), Media::DecoderErrorCategory::EndOfStream);
            break;
        }
        auto const& color_metadata = frame_result.value()->color_metadata();
        EXPECT(color_metadata.mastering_display_color_volume.has_value());
        if (color_metadata.mastering_display_color_volume.has_value()) {
            EXPECT_APPROXIMATE(color_metadata.mastering_display_color_volume->maximum_luminance, 1000.0);
            EXPECT_APPROXIMATE(color_metadata.mastering_display_color_volume->red.x, 0.68);
        }
        EXPECT(color_metadata.content_light_level_information.has_value());
        if (color_metadata.content_light_level_information.has_value()) {
            EXPECT_EQ(color_metadata.content_light_level_information->maximum_content_light_level, 1000);
            EXPECT_EQ(color_metadata.content_light_level_information->maximum_frame_average_light_level, 400);
        }
        frame_count++;
    }
    EXPECT_EQ(frame_count, 6u);
}

// The file's mastering display and content light levels are only in metadata OBUs, not in its Matroska Colour element.
TEST_CASE(av1_frames_carry_the_high_dynamic_range_metadata_in_their_bitstream)
{
    auto decoding = open_decoding("./av1_hdr_metadata_in_webm.webm"sv, Media::CodecID::AV1);
    auto frame_result = decoding.next_frame();
    if (frame_result.is_error() && decoding_is_unavailable(frame_result.error()))
        return;
    auto frame = MUST(move(frame_result));
    auto const& color_metadata = frame->color_metadata();

    EXPECT(color_metadata.content_light_level_information.has_value());
    if (color_metadata.content_light_level_information.has_value()) {
        EXPECT_EQ(color_metadata.content_light_level_information->maximum_content_light_level, 1005);
        EXPECT_EQ(color_metadata.content_light_level_information->maximum_frame_average_light_level, 315);
    }
    EXPECT(color_metadata.mastering_display_color_volume.has_value());
    if (color_metadata.mastering_display_color_volume.has_value()) {
        EXPECT_APPROXIMATE(color_metadata.mastering_display_color_volume->maximum_luminance, 1000.0);
        EXPECT_APPROXIMATE_WITH_ERROR(color_metadata.mastering_display_color_volume->red.x, 0.708, 1.0 / (1 << 16));
    }
}

TEST_CASE(h265_frames_carry_their_own_hdr10_plus_scene_peaks)
{
    ScenePeakChecker scene_peaks { hevc_hdr10_plus_in_sei_scene_peaks };
    auto decoding = open_decoding("./hevc_hdr10_plus_in_sei.mkv"sv, Media::CodecID::H265);

    size_t frame_count = 0;
    while (true) {
        auto frame_result = decoding.next_frame();
        if (frame_result.is_error()) {
            if (decoding_is_unavailable(frame_result.error()))
                return;
            EXPECT_EQ(frame_result.error().category(), Media::DecoderErrorCategory::EndOfStream);
            break;
        }
        auto const& frame = *frame_result.value();
        auto const& color_metadata = frame.color_metadata();
        scene_peaks.check(frame.timestamp(), color_metadata.maximum_scene_luminance);
        EXPECT(color_metadata.content_light_level_information.has_value());
        frame_count++;
    }
    EXPECT_EQ(frame_count, 6u);
    scene_peaks.expect_every_frame_checked();
}

TEST_CASE(h265_frames_carry_their_own_dolby_vision_scene_peaks)
{
    ScenePeakChecker scene_peaks { hevc_dolby_vision_rpus_scene_peaks };
    auto decoding = open_decoding("./hevc_dolby_vision_rpus.mkv"sv, Media::CodecID::H265);

    size_t frame_count = 0;
    while (true) {
        auto frame_result = decoding.next_frame();
        if (frame_result.is_error()) {
            if (decoding_is_unavailable(frame_result.error()))
                return;
            EXPECT_EQ(frame_result.error().category(), Media::DecoderErrorCategory::EndOfStream);
            break;
        }
        auto const& frame = *frame_result.value();
        scene_peaks.check(frame.timestamp(), frame.color_metadata().maximum_scene_luminance);
        frame_count++;
    }
    EXPECT_EQ(frame_count, 6u);
    scene_peaks.expect_every_frame_checked();
}

TEST_CASE(a_four_two_two_stream_keeps_its_chroma_rows)
{
    auto decoding = open_decoding("./h264_422.mp4"sv, Media::CodecID::H264);

    auto frame_result = decoding.next_frame();
    if (frame_result.is_error()) {
        EXPECT(decoding_is_unavailable(frame_result.error()));
        return;
    }
    auto frame = frame_result.release_value();
    EXPECT_NE(frame->surface(), nullptr);
    EXPECT_EQ(frame->subsampling(), Media::Subsampling::yuv422());
    EXPECT_EQ(frame->size(), Gfx::Size<u32>(64, 64));
}

TEST_CASE(an_alpha_layer_is_decoded_into_a_plane_of_the_surface)
{
    auto decoding = open_decoding("./hevc_alpha_ramp_premultiplied.mp4"sv, Media::CodecID::H265);

    auto frame_result = decoding.next_frame();
    if (frame_result.is_error()) {
        EXPECT(decoding_is_unavailable(frame_result.error()));
        return;
    }
    auto frame = frame_result.release_value();
    EXPECT_NE(frame->surface(), nullptr);
    if (frame->surface() != nullptr)
        EXPECT(frame->surface()->has_alpha());
    EXPECT(frame->alpha_type() == Gfx::AlphaType::Premultiplied);

    // The clip is the colour (200, 100, 50) under alpha that rises with each column, already multiplied by it.
    auto bitmap = MUST(frame->to_bitmap());
    auto const* pixel = bitmap->scanline_u8(32) + (128 * 4);
    EXPECT(abs(pixel[0] - 100) <= 6);
    EXPECT(abs(pixel[1] - 50) <= 6);
    EXPECT(abs(pixel[2] - 25) <= 6);
    EXPECT(abs(pixel[3] - 128) <= 6);
}

// The configuration says how the alpha relates to the colour, and the frames after a seek do not say it again.
TEST_CASE(frames_decoded_after_a_flush_keep_the_alpha_type_of_the_configuration)
{
    auto decoding = open_decoding("./hevc_alpha_ramp_premultiplied.mp4"sv, Media::CodecID::H265);

    auto first_sample = MUST(decoding.demuxer->get_next_sample_for_track(decoding.track));
    auto receive_result = decoding.decoder->receive_coded_data(first_sample, Media::DecodeIntent::Output);
    if (receive_result.is_error()) {
        EXPECT(decoding_is_unavailable(receive_result.error()));
        return;
    }
    decoding.decoder->flush();

    // The frame goes in again as a seek back to it would send it, without the configuration it first came with.
    Media::CodedFrame resubmitted_sample { first_sample.codec_id(), first_sample.presentation_timestamp(), first_sample.decode_timestamp(), first_sample.duration(), first_sample.flags(), MUST(FixedArray<u8>::create(first_sample.data())) };
    MUST(decoding.decoder->receive_coded_data(resubmitted_sample, Media::DecodeIntent::Output));
    decoding.decoder->signal_end_of_stream();
    auto frame = MUST(decoding.decoder->take_next_output(decoding.track.video_data().color_metadata));
    EXPECT(frame->alpha_type() == Gfx::AlphaType::Premultiplied);
}

TEST_CASE(a_stream_that_ends_with_frames_decoded_only_for_reference_has_nothing_left_to_take)
{
    // The stream reorders its frames, so the frame is still held back for those that could precede it when the end comes.
    auto decoding = open_decoding("./avc.mp4"sv, Media::CodecID::H264);

    auto first_sample = MUST(decoding.demuxer->get_next_sample_for_track(decoding.track));
    auto receive_result = decoding.decoder->receive_coded_data(first_sample, Media::DecodeIntent::Reference);
    if (receive_result.is_error()) {
        EXPECT(decoding_is_unavailable(receive_result.error()));
        return;
    }
    decoding.decoder->signal_end_of_stream();
    EXPECT(!decoding.decoder->has_any_decode_in_progress());
}

TEST_CASE(what_a_frame_decoded_only_for_reference_says_of_alpha_holds_for_the_frames_after_it)
{
    auto decoding = open_decoding("./hevc_alpha_ramp_premultiplied.mp4"sv, Media::CodecID::H265);

    // The configuration says the colour is multiplied by the alpha, and a message put before the first frame's other
    // NAL units says that it is not.
    // clang-format off
    constexpr auto straight_alpha_sei = to_array<u8>({ 0x00, 0x00, 0x00, 0x09, 0x4e, 0x01, 0xa5, 0x04, 0x00, 0x00, 0x7f, 0x90, 0x80 });
    // clang-format on
    auto first_sample = MUST(decoding.demuxer->get_next_sample_for_track(decoding.track));
    auto data = MUST(FixedArray<u8>::create(straight_alpha_sei.size() + first_sample.data().size()));
    straight_alpha_sei.span().copy_to(data.span());
    first_sample.data().copy_to(data.span().slice(straight_alpha_sei.size()));
    Media::CodedFrame first_sample_with_message { first_sample.codec_id(), first_sample.presentation_timestamp(), first_sample.decode_timestamp(), first_sample.duration(), first_sample.flags(), move(data), MUST(FixedArray<u8>::create(first_sample.new_codec_configuration().value())) };

    auto receive_result = decoding.decoder->receive_coded_data(first_sample_with_message, Media::DecodeIntent::Reference);
    if (receive_result.is_error()) {
        EXPECT(decoding_is_unavailable(receive_result.error()));
        return;
    }
    auto second_sample = MUST(decoding.demuxer->get_next_sample_for_track(decoding.track));
    MUST(decoding.decoder->receive_coded_data(second_sample, Media::DecodeIntent::Output));
    decoding.decoder->signal_end_of_stream();

    auto frame = MUST(decoding.decoder->take_next_output(decoding.track.video_data().color_metadata));
    EXPECT_EQ(frame->timestamp(), second_sample.presentation_timestamp());
    EXPECT(frame->alpha_type() == Gfx::AlphaType::Unpremultiplied);
}
