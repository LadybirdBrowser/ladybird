/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibMediaCodecs/CodecParameters.h>
#include <LibMediaCodecs/DecoderCapabilities.h>
#include <LibMediaCodecs/DecoderError.h>
#include <LibMediaCodecs/VideoDecoder.h>

namespace Media::FFmpeg {

// A hardware video decoder as compiled against one libavcodec major version's headers, decoding with one library of
// that version.
class HardwareVideoDecoderBackend {
public:
    virtual ~HardwareVideoDecoderBackend() = default;

    virtual Optional<DecoderCapabilities> capabilities(ParsedCodec const&) const = 0;
    virtual DecoderErrorOr<NonnullOwnPtr<VideoDecoder>> try_create(CodecID, ReadonlyBytes codec_initialization_data) const = 0;
};

}
