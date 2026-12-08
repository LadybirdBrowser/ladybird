/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/ScopeGuard.h>
#include <LibMediaCodecs/DecoderRegistrations.h>
#include <LibMediaCodecs/FFmpeg/FFmpegAudioDecoder.h>
#include <LibMediaCodecs/FFmpeg/FFmpegVideoDecoder.h>
#include <LibTest/TestCase.h>

#ifdef AK_OS_MACOS
#    include <LibMediaCodecs/AudioToolbox/AudioToolboxAudioDecoder.h>
#endif

TEST_SETUP
{
    Media::install_video_decoders({ Media::hardware_video_decoders(), Media::ffmpeg_video_decoders() });
    Media::install_audio_decoders({ Media::audio_decoders() });
}

TEST_CASE(ffmpeg_decoder_capabilities)
{
    auto ffmpeg_capabilities = [](Media::ParsedCodec const& codec) {
        if (Media::track_type_from_codec_id(codec.codec_id()) == Media::TrackType::Audio)
            return Media::FFmpeg::FFmpegAudioDecoder::capabilities(codec);
        return Media::FFmpeg::FFmpegVideoDecoder::capabilities(codec);
    };

    for (auto codec_id : {
             Media::CodecID::VP8,
             Media::CodecID::VP9,
             Media::CodecID::MP3,
             Media::CodecID::AV1,
             Media::CodecID::Theora,
             Media::CodecID::Vorbis,
             Media::CodecID::Opus,
             Media::CodecID::FLAC,
             Media::CodecID::U8,
             Media::CodecID::S16LE,
             Media::CodecID::S24LE,
             Media::CodecID::S32LE,
             Media::CodecID::F32LE,
             Media::CodecID::ALaw,
             Media::CodecID::MuLaw,
         }) {
        auto capabilities = ffmpeg_capabilities(Media::ParsedCodec { codec_id });
        EXPECT(capabilities.has_value());
        EXPECT(capabilities->smooth);
        EXPECT_EQ(capabilities->power_efficient, Media::track_type_from_codec_id(codec_id) == Media::TrackType::Audio);
    }

    for (auto codec_id : { Media::CodecID::H264, Media::CodecID::H265, Media::CodecID::AAC })
        EXPECT(!ffmpeg_capabilities(Media::ParsedCodec { codec_id }).has_value());
}

TEST_CASE(an_unknown_codec_has_no_capabilities)
{
    EXPECT(!Media::decoder_capabilities(Media::ParsedCodec { Media::CodecID::Unknown }).has_value());
}

TEST_CASE(decoder_creation)
{
    auto audio_decoder = Media::create_audio_decoder(Media::ParsedCodec { Media::CodecID::S16LE }, Audio::SampleSpecification { 8'000, Audio::ChannelMap::mono() }, {});
    EXPECT(!audio_decoder.is_error());

    auto video_decoder = Media::create_video_decoder(Media::ParsedCodec { Media::CodecID::VP9 }, {});
    EXPECT(!video_decoder.is_error());
}

TEST_CASE(creating_past_the_last_decoder_finds_nothing)
{
    auto codec = Media::ParsedCodec { Media::CodecID::VP9 };

    auto created = Media::create_video_decoder(codec, {});
    EXPECT(!created.is_error());

    // Every decoder below the last one that was created for the stream has been exhausted.
    while (!created.is_error())
        created = Media::create_video_decoder(codec, {}, created.value().selection);
    EXPECT_EQ(created.error().category(), Media::DecoderErrorCategory::NotImplemented);
}

TEST_CASE(an_audio_codec_creates_no_video_decoder)
{
    auto created = Media::create_video_decoder(Media::ParsedCodec { Media::CodecID::Vorbis }, {});
    EXPECT(created.is_error());
}

TEST_CASE(creating_past_the_last_audio_decoder_finds_nothing)
{
    auto codec = Media::ParsedCodec { Media::CodecID::S16LE };
    auto sample_specification = Audio::SampleSpecification { 8'000, Audio::ChannelMap::mono() };

    auto created = Media::create_audio_decoder(codec, sample_specification, {});
    EXPECT(!created.is_error());

    while (!created.is_error())
        created = Media::create_audio_decoder(codec, sample_specification, {}, created.value().selection);
    EXPECT_EQ(created.error().category(), Media::DecoderErrorCategory::NotImplemented);
}

TEST_CASE(a_video_codec_creates_no_audio_decoder)
{
    auto created = Media::create_audio_decoder(Media::ParsedCodec { Media::CodecID::VP9 }, Audio::SampleSpecification { 48'000, Audio::ChannelMap::stereo() }, {});
    EXPECT(created.is_error());
}

namespace {

Optional<Media::DecoderCapabilities> capable(Media::ParsedCodec const&)
{
    return Media::DecoderCapabilities { .smooth = true, .power_efficient = false };
}

Optional<Media::DecoderCapabilities> incapable(Media::ParsedCodec const&)
{
    return {};
}

Media::DecoderErrorOr<NonnullOwnPtr<Media::VideoDecoder>> refuse_to_create(Media::CodecID, ReadonlyBytes)
{
    return Media::DecoderError::with_description(Media::DecoderErrorCategory::NotImplemented, "This decoder is never created"sv);
}

Media::DecoderErrorOr<NonnullOwnPtr<Media::VideoDecoder>> create_ffmpeg_decoder(Media::CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    return NonnullOwnPtr<Media::VideoDecoder> { TRY(Media::FFmpeg::FFmpegVideoDecoder::try_create(codec_id, codec_initialization_data)) };
}

}

TEST_CASE(creation_passes_over_decoders_that_cannot_decode_the_codec_and_continues_into_later_sets)
{
    static constexpr Array first_set {
        Media::VideoDecoderRegistration { capable, refuse_to_create },
        Media::VideoDecoderRegistration { incapable, create_ffmpeg_decoder },
        Media::VideoDecoderRegistration { capable, create_ffmpeg_decoder },
    };
    static constexpr Array second_set {
        Media::VideoDecoderRegistration { capable, create_ffmpeg_decoder },
    };
    Media::install_video_decoders({ first_set.span(), second_set.span() });
    ScopeGuard restore_decoders = [] { Media::install_video_decoders({ Media::hardware_video_decoders(), Media::ffmpeg_video_decoders() }); };

    auto codec = Media::ParsedCodec { Media::CodecID::VP9 };
    auto first = TRY_OR_FAIL(Media::create_video_decoder(codec, {}));
    EXPECT_EQ(first.selection, Media::VideoDecoderSelection(0, 2));

    auto second = TRY_OR_FAIL(Media::create_video_decoder(codec, {}, first.selection));
    EXPECT_EQ(second.selection, Media::VideoDecoderSelection(1, 0));

    auto past_the_last = Media::create_video_decoder(codec, {}, second.selection);
    EXPECT(past_the_last.is_error());
}

namespace {

// Hands back the first decoder of the sets after it, as a wrapper that found nothing to add to it would.
Media::DecoderErrorOr<Media::VideoDecoderInSet> create_wrapped_decoder(Media::ParsedCodec const& codec, ReadonlyBytes codec_initialization_data, Media::VideoStreamTraits const&, u32 first_decoder_index, i32 first_wrapped_set_index)
{
    auto position = Media::first_wrapped_decoder_position(first_decoder_index, first_wrapped_set_index);
    auto wrapped = TRY(Media::create_video_decoder_starting_at(codec, codec_initialization_data, position.set_index, position.first_decoder_index));
    return Media::VideoDecoderInSet { move(wrapped.decoder), Media::wrapped_decoder_index(wrapped.selection) };
}

}

TEST_CASE(a_wrapping_set_goes_through_the_decoders_of_the_sets_after_it_before_they_are_tried_alone)
{
    static constexpr Array first_wrapped_set {
        Media::VideoDecoderRegistration { capable, refuse_to_create },
        Media::VideoDecoderRegistration { capable, create_ffmpeg_decoder },
    };
    static constexpr Array second_wrapped_set {
        Media::VideoDecoderRegistration { capable, create_ffmpeg_decoder },
    };
    Media::install_video_decoders({ Media::WrappingVideoDecoderSet { create_wrapped_decoder }, first_wrapped_set.span(), second_wrapped_set.span() });
    ScopeGuard restore_decoders = [] { Media::install_video_decoders({ Media::hardware_video_decoders(), Media::ffmpeg_video_decoders() }); };

    auto codec = Media::ParsedCodec { Media::CodecID::VP9 };
    // The wrapping set says nothing of what can be decoded.
    EXPECT(Media::video_decoder_capabilities(codec).has_value());

    auto first = TRY_OR_FAIL(Media::create_video_decoder(codec, {}));
    EXPECT_EQ(first.selection, Media::VideoDecoderSelection(0, Media::wrapped_decoder_index({ 1, 1 })));

    auto second = TRY_OR_FAIL(Media::create_video_decoder(codec, {}, first.selection));
    EXPECT_EQ(second.selection, Media::VideoDecoderSelection(0, Media::wrapped_decoder_index({ 2, 0 })));

    // Once the wrapping set has nothing left to wrap, the sets after it are gone through by themselves.
    auto third = TRY_OR_FAIL(Media::create_video_decoder(codec, {}, second.selection));
    EXPECT_EQ(third.selection, Media::VideoDecoderSelection(1, 1));
}

#ifdef AK_OS_MACOS
TEST_CASE(audiotoolbox_decoder_capabilities)
{
    for (auto codec_string : { "mp4a.40.2"sv, "mp4a.40.5"sv, "mp4a.40.23"sv, "mp4a.40.29"sv, "mp4a.40.39"sv, "mp4a.67"sv }) {
        auto codec = Media::parse_codec_parameters_string(codec_string);
        VERIFY(codec.has_value());
        auto capabilities = Media::AudioToolbox::AudioToolboxAudioDecoder::capabilities(*codec);
        EXPECT(capabilities.has_value());
        EXPECT(capabilities->smooth);
        EXPECT(capabilities->power_efficient);
    }

    auto aac_main = Media::parse_codec_parameters_string("mp4a.40.1"sv);
    VERIFY(aac_main.has_value());
    EXPECT(!Media::AudioToolbox::AudioToolboxAudioDecoder::capabilities(*aac_main).has_value());

    EXPECT(!Media::AudioToolbox::AudioToolboxAudioDecoder::capabilities(Media::ParsedCodec { Media::CodecID::Vorbis }).has_value());
}

TEST_CASE(aac_selects_the_audiotoolbox_decoder_first)
{
    auto created = TRY_OR_FAIL(Media::create_audio_decoder(Media::ParsedCodec { Media::CodecID::AAC }, Audio::SampleSpecification { 48'000, Audio::ChannelMap::stereo() }, {}));
    EXPECT(is<Media::AudioToolbox::AudioToolboxAudioDecoder>(*created.decoder));
}
#endif
