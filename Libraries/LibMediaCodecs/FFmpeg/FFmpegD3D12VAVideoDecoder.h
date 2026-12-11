/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Platform.h>

#ifdef AK_OS_WINDOWS

#    include <AK/NonnullOwnPtr.h>
#    include <AK/Optional.h>
#    include <AK/Span.h>
#    include <LibMediaCodecs/CodecID.h>
#    include <LibMediaCodecs/CodecParameters.h>
#    include <LibMediaCodecs/DecoderCapabilities.h>
#    include <LibMediaCodecs/DecoderError.h>
#    include <LibMediaCodecs/Export.h>
#    include <LibMediaCodecs/VideoDecoder.h>

namespace Media::FFmpeg {

class FFmpegHardwareDecoderBackend;

// Decodes VP9 and AV1 through the bundled FFmpeg's D3D12VA hardware acceleration, into textures that another process
// samples.
class MEDIACODECS_API FFmpegD3D12VAVideoDecoder {
public:
    static Optional<DecoderCapabilities> capabilities(ParsedCodec const&);
    static DecoderErrorOr<NonnullOwnPtr<VideoDecoder>> try_create(CodecID, ReadonlyBytes codec_initialization_data);
};

// The part of the decoder that reaches into FFmpeg's structs, for the decoder that runs over the hardware decoder shim.
FFmpegHardwareDecoderBackend const& d3d12va_hardware_decoder_backend();

}

#endif
