/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <LibMediaCodecs/DecoderRegistrations.h>
#ifdef AK_OS_WINDOWS
#    include <LibMediaCodecs/WindowsMediaFoundation/WindowsMediaFoundationAudioDecoder.h>
#    include <LibMediaCodecs/WindowsMediaFoundation/WindowsMediaFoundationVideoDecoder.h>
#endif

namespace Media {

#ifdef AK_OS_WINDOWS
static Optional<DecoderCapabilities> windows_media_foundation_software_capabilities(ParsedCodec const& codec)
{
    return WindowsMediaFoundation::WindowsMediaFoundationVideoDecoder::capabilities(codec, WindowsMediaFoundation::WindowsMediaFoundationVideoDecoder::Mode::Software);
}

static DecoderErrorOr<NonnullOwnPtr<VideoDecoder>> create_windows_media_foundation_software_video_decoder(CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    return NonnullOwnPtr<VideoDecoder> { TRY(WindowsMediaFoundation::WindowsMediaFoundationVideoDecoder::try_create(codec_id, codec_initialization_data, WindowsMediaFoundation::WindowsMediaFoundationVideoDecoder::Mode::Software)) };
}
#endif

ReadonlySpan<VideoDecoderRegistration> platform_software_video_decoders()
{
#ifdef AK_OS_WINDOWS
    static constexpr Array decoders {
        VideoDecoderRegistration { windows_media_foundation_software_capabilities, create_windows_media_foundation_software_video_decoder },
    };
    return decoders;
#else
    return {};
#endif
}

#ifdef AK_OS_WINDOWS
static DecoderErrorOr<NonnullOwnPtr<AudioDecoder>> create_windows_media_foundation_audio_decoder(CodecID codec_id, Audio::SampleSpecification const& sample_specification, ReadonlyBytes codec_initialization_data)
{
    return NonnullOwnPtr<AudioDecoder> { TRY(WindowsMediaFoundation::WindowsMediaFoundationAudioDecoder::try_create(codec_id, sample_specification, codec_initialization_data)) };
}
#endif

ReadonlySpan<AudioDecoderRegistration> audio_decoders()
{
#ifdef AK_OS_WINDOWS
    static constexpr Array decoders {
        AudioDecoderRegistration { WindowsMediaFoundation::WindowsMediaFoundationAudioDecoder::capabilities, create_windows_media_foundation_audio_decoder },
    };
    return decoders;
#else
    return {};
#endif
}

}
