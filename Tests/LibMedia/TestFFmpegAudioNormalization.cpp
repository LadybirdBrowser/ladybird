/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/NumericLimits.h>
#include <AK/OwnPtr.h>
#include <AK/StringView.h>
#include <AK/Time.h>
#include <LibMedia/Containers/WAV/WAVDemuxer.h>
#include <LibMedia/IncrementallyPopulatedStream.h>
#include <LibMediaCodecs/AudioDecoder.h>
#include <LibMediaCodecs/AudioDecoderRegistry.h>
#include <LibMediaCodecs/CodecParameters.h>
#include <LibMediaCodecs/DecoderRegistrations.h>
#include <LibTest/TestCase.h>

TEST_SETUP
{
    Media::install_video_decoders({ Media::hardware_video_decoders(), Media::ffmpeg_video_decoders() });
    Media::install_audio_decoders({ Media::audio_decoders() });
}

template<typename Integer>
requires(IsIntegral<Integer>)
static void append_little_endian(ByteBuffer& buffer, Integer value)
{
    using Unsigned = MakeUnsigned<Integer>;
    Unsigned unsigned_value = static_cast<Unsigned>(value);
    auto bytes = buffer.must_get_bytes_for_writing(sizeof(Integer));
    for (size_t byte_index = 0; byte_index < sizeof(Integer); ++byte_index)
        bytes[byte_index] = static_cast<u8>(unsigned_value >> (byte_index * 8));
}

template<typename Sample>
requires(IsSigned<Sample>)
static ByteBuffer make_square_wav(size_t sample_count)
{
    constexpr u16 channel_count = 1;
    constexpr u32 sample_rate = 8'000;
    constexpr u16 bits_per_sample = sizeof(Sample) * 8;
    constexpr u16 block_align = channel_count * sizeof(Sample);
    constexpr u32 byte_rate = sample_rate * block_align;

    u32 data_size = static_cast<u32>(sample_count * sizeof(Sample));
    u32 riff_chunk_size = 36 + data_size;

    ByteBuffer buffer;
    buffer.ensure_capacity(44 + data_size);

    buffer.append("RIFF"sv.bytes());
    append_little_endian(buffer, riff_chunk_size);
    buffer.append("WAVE"sv.bytes());

    buffer.append("fmt "sv.bytes());
    append_little_endian(buffer, 16u);
    append_little_endian(buffer, static_cast<u16>(1));
    append_little_endian(buffer, channel_count);
    append_little_endian(buffer, sample_rate);
    append_little_endian(buffer, byte_rate);
    append_little_endian(buffer, block_align);
    append_little_endian(buffer, bits_per_sample);

    buffer.append("data"sv.bytes());
    append_little_endian(buffer, data_size);

    for (size_t sample_index = 0; sample_index < sample_count; ++sample_index) {
        Sample sample = (sample_index % 2 == 0) ? NumericLimits<Sample>::min() : NumericLimits<Sample>::max();
        append_little_endian(buffer, sample);
    }

    return buffer;
}

template<typename Sample>
requires(IsSigned<Sample>)
static void decode_and_expect()
{
    constexpr size_t sample_count = 2048;
    auto wav_data = make_square_wav<Sample>(sample_count);
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(wav_data);
    auto demuxer = MUST(Media::WAV::WAVDemuxer::from_stream(stream));

    auto tracks = TRY_OR_FAIL(demuxer->get_tracks_for_type(Media::TrackType::Audio));
    VERIFY(!tracks.is_empty());
    auto const& track = tracks[0];
    TRY_OR_FAIL(demuxer->create_context_for_track(track));

    bool saw_negative_full_scale_sample = false;
    bool saw_positive_peak_sample = false;
    size_t decoded_frame_count = 0;

    OwnPtr<Media::AudioDecoder> decoder;
    Media::AudioBlock block;
    auto write_available_blocks = [&] {
        while (true) {
            auto result = decoder->write_next_block(block);
            if (result.is_error())
                return result.error().category();
            EXPECT(!block.is_empty());
            for (size_t channel = 0; channel < block.channel_count(); ++channel) {
                for (float sample : block.channel_data(channel)) {
                    EXPECT(sample >= -1.0f);
                    if constexpr (sizeof(Sample) >= sizeof(i32))
                        EXPECT(sample <= 1.0f);
                    else
                        EXPECT(sample < 1.0f);
                    if (sample == -1.0f)
                        saw_negative_full_scale_sample = true;
                    if (sample > 0.0f)
                        saw_positive_peak_sample = true;
                }
            }
            decoded_frame_count += block.frame_count();
        }
    };

    while (true) {
        auto frame = demuxer->get_next_sample_for_track(track);
        if (frame.is_error()) {
            EXPECT_EQ(frame.error().category(), Media::DecoderErrorCategory::EndOfStream);
            break;
        }
        if (auto codec_initialization_data = frame.value().new_codec_configuration(); codec_initialization_data.has_value()) {
            auto codec = Media::parsed_codec_for_coded_frame(frame.value(), track.parsed_codec());
            decoder = TRY_OR_FAIL(Media::create_audio_decoder(codec, track.audio_data().sample_specification, *codec_initialization_data)).decoder;
        }
        VERIFY(decoder);
        TRY_OR_FAIL(decoder->receive_coded_data(frame.value()));
        EXPECT_EQ(write_available_blocks(), Media::DecoderErrorCategory::NeedsMoreInput);
    }
    decoder->signal_end_of_stream();
    EXPECT_EQ(write_available_blocks(), Media::DecoderErrorCategory::EndOfStream);

    EXPECT_EQ(decoded_frame_count, sample_count);
    EXPECT(saw_negative_full_scale_sample);
    EXPECT(saw_positive_peak_sample);
}

TEST_CASE(signed_16bit_pcm_to_float)
{
    decode_and_expect<i16>();
}

TEST_CASE(signed_32bit_pcm_to_float)
{
    decode_and_expect<i32>();
}
