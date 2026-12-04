/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/Codecs/VP8.h>
#include <LibMediaCodecs/Codecs/VP9.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibMediaCodecs/SeparateAlphaVideoDecoder.h>
#include <LibMediaCodecs/VideoFrame.h>

namespace Media {

SeparateAlphaVideoDecoder::SeparateAlphaVideoDecoder(NonnullOwnPtr<VideoDecoder> color_decoder, NonnullOwnPtr<VideoDecoder> alpha_decoder)
    : m_decoders(move(color_decoder), move(alpha_decoder))
{
}

static bool starts_with_keyframe(CodecID codec_id, ReadonlyBytes frame_data)
{
    switch (codec_id) {
    case CodecID::VP8:
        return Codecs::VP8::parse_keyframe_header(frame_data).has_value();
    case CodecID::VP9:
        return Codecs::VP9::starts_with_keyframe(frame_data);
    default:
        return true;
    }
}

DecoderErrorOr<void> SeparateAlphaVideoDecoder::receive_coded_data(CodedFrame const& coded_frame, DecodeIntent intent)
{
    // A configuration that comes with a frame without alpha is kept for the next frame that has some.
    if (auto configuration = coded_frame.new_codec_configuration(); configuration.has_value())
        m_configuration_awaiting_alpha = DECODER_TRY_ALLOC(FixedArray<u8>::create(configuration.value()));
    auto alpha_data = coded_frame.alpha_data();
    if (!alpha_data.has_value())
        return m_decoders.receive_coded_data(coded_frame, {}, intent);

    if (coded_frame.is_keyframe() && !starts_with_keyframe(coded_frame.codec_id(), alpha_data.value()))
        return DecoderError::corrupted("A keyframe has alpha that is not a keyframe"sv);

    Optional<FixedArray<u8>> alpha_configuration;
    if (m_configuration_awaiting_alpha.has_value())
        alpha_configuration = DECODER_TRY_ALLOC(m_configuration_awaiting_alpha.value().clone());
    auto alpha_frame = coded_frame.with_data(DECODER_TRY_ALLOC(FixedArray<u8>::create(alpha_data.value())), move(alpha_configuration));
    TRY(m_decoders.receive_coded_data(coded_frame, alpha_frame, intent));
    m_configuration_awaiting_alpha.clear();
    return {};
}

DecoderErrorOr<NonnullRefPtr<VideoFrame>> SeparateAlphaVideoDecoder::take_next_output(ColorMetadata const& container_color_metadata, Optional<AK::Duration> target)
{
    auto output = TRY(m_decoders.take_next_output(container_color_metadata, target));
    if (!output.alpha)
        return output.color;

    auto frame_with_alpha = output.color->with_alpha_from(*output.alpha, Gfx::AlphaType::Unpremultiplied);
    if (frame_with_alpha.is_error())
        return DecoderError::format(DecoderErrorCategory::Corrupted, "A picture cannot take the alpha decoded for it: {}", frame_with_alpha.error());
    return frame_with_alpha.release_value();
}

String SeparateAlphaVideoDecoder::name() const
{
    // Both are made from one registration, but VideoToolbox names each session by whether the hardware decodes it.
    auto color_decoder_name = m_decoders.color_decoder().name();
    auto alpha_decoder_name = m_decoders.alpha_decoder().name();
    if (color_decoder_name == alpha_decoder_name)
        return MUST(String::formatted("{} with alpha", color_decoder_name));
    return MUST(String::formatted("{} with alpha from {}", color_decoder_name, alpha_decoder_name));
}

}
