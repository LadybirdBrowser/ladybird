/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/SharedMemoryValue.h>
#include <LibWeb/MediaClient/AudioDecoder.h>

namespace MediaClient {

static void store_error(void* error, RustFFI::FfiDecoderError ffi_error)
{
    *static_cast<Optional<DecoderError>*>(error) = DecoderError::from_ffi(ffi_error);
}

ErrorOr<NonnullOwnPtr<AudioDecoder>, DecoderError> AudioDecoder::try_create(Media::CodecID codec_id, Audio::SampleSpecification const& sample_specification, ReadonlyBytes codec_initialization_data)
{
    Optional<DecoderError> error;
    auto* decoder = RustFFI::media_client_audio_decoder_create(to_underlying(codec_id), &sample_specification, codec_initialization_data, &error, store_error);
    if (!decoder)
        return error.release_value();
    return adopt_own(*new AudioDecoder(decoder));
}

AudioDecoder::AudioDecoder(RustFFI::FFmpegAudioDecoder* decoder)
    : m_decoder(decoder)
{
}

AudioDecoder::~AudioDecoder()
{
    RustFFI::media_client_audio_decoder_destroy(m_decoder);
}

ErrorOr<void, DecoderError> AudioDecoder::receive_coded_data(AK::Duration timestamp, ReadonlyBytes data)
{
    Optional<DecoderError> error;
    if (!RustFFI::media_client_audio_decoder_receive_coded_data(m_decoder, AK::SharedMemoryCodec<AK::Duration>::encode(timestamp), data, &error, store_error))
        return error.release_value();
    return {};
}

ErrorOr<void, DecoderError> AudioDecoder::write_next_block(Media::AudioBlock& block)
{
    Optional<DecoderError> error;
    if (!RustFFI::media_client_audio_decoder_write_next_block(m_decoder, &block, &error, store_error))
        return error.release_value();
    return {};
}

}
