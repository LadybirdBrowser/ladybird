/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibMediaCodecs/DecoderCapabilities.h>

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Media::DecoderCapabilities const& capabilities)
{
    TRY(encoder.encode(capabilities.smooth));
    TRY(encoder.encode(capabilities.power_efficient));
    return {};
}

template<>
ErrorOr<Media::DecoderCapabilities> decode(Decoder& decoder)
{
    Media::DecoderCapabilities capabilities;
    capabilities.smooth = TRY(decoder.decode<bool>());
    capabilities.power_efficient = TRY(decoder.decode<bool>());
    return capabilities;
}

}
