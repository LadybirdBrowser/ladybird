/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/Codecs/VP8.h>

namespace Media::Codecs {

Optional<VP8::KeyframeHeader> VP8::parse_keyframe_header(ReadonlyBytes data)
{
    // RFC 6386, 9.1: A keyframe's 3-byte frame tag, whose lowest bit is 0 and whose next three bits are the version,
    // is followed by the start code 0x9d 0x01 0x2a and by the width and the height, each the lower 14 bits of a
    // 16-bit little-endian field.
    if (data.size() < 10 || (data[0] & 1) != 0 || data[3] != 0x9d || data[4] != 0x01 || data[5] != 0x2a)
        return {};
    auto width = (data[6] | (data[7] << 8)) & 0x3fff;
    auto height = (data[8] | (data[9] << 8)) & 0x3fff;
    if (width == 0 || height == 0)
        return {};
    // RFC 6386, 9.1: The decoding of versions above 3 is not defined.
    u8 profile = (data[0] >> 1) & 0x7;
    if (profile > 3)
        return {};
    return KeyframeHeader { .profile = profile, .size = { width, height } };
}

}
