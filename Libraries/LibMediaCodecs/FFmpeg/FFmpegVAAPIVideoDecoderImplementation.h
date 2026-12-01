/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#ifdef USE_VAAPI

#    include <LibMediaCodecs/CodecID.h>
#    include <LibMediaCodecs/CodecParameters.h>
#    include <LibMediaCodecs/DecoderCapabilities.h>
#    include <LibMediaCodecs/FFmpeg/FFmpegHardwareVideoDecoder.h>
#    include <LibMediaCodecs/VAAPI/VAAPIDisplay.h>

namespace FFMPEG_ABI_NAMESPACE {

// Decodes through FFmpeg's VA-API hardware acceleration into surfaces that export as dma-bufs.
class FFmpegVAAPIVideoDecoderImplementation final : public FFmpegHardwareVideoDecoder {
public:
    AK_ALLOC_WITH_KMALLOC;

    static Optional<DecoderCapabilities> capabilities(FFmpegFunctions const&, ParsedCodec const&);
    static DecoderErrorOr<NonnullOwnPtr<FFmpegVAAPIVideoDecoderImplementation>> try_create(FFmpegFunctions const&, CodecID, ReadonlyBytes codec_initialization_data);
    virtual ~FFmpegVAAPIVideoDecoderImplementation() override;

private:
    // VA-API queues decodes without limit, so this matches how far FFmpeg's Vulkan decoding runs ahead.
    static constexpr size_t MAX_FRAMES_DECODING = 2;

    FFmpegVAAPIVideoDecoderImplementation(FFmpegFunctions const&, VAAPIDisplay&, CodecID, AVBufferRef* device_context, FixedArray<u8> codec_configuration);

    virtual DecoderErrorOr<void> configure_frames_context(AVHWFramesContext&) override;
    virtual size_t maximum_frames_decoding() const override { return MAX_FRAMES_DECODING; }
    virtual DecoderErrorOr<DecodedOutput> complete_frame(DecodingFrame&) override;

    VAAPIDisplay& m_display;
};

}

#endif
