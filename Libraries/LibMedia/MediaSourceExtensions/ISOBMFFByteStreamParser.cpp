/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMedia/Containers/ISOBMFF/Reader.h>
#include <LibMedia/MediaSourceExtensions/ISOBMFFByteStreamParser.h>

namespace Media::MediaSourceExtensions {

using namespace Media::ISOBMFF;

bool ISOBMFFByteStreamParser::supports_codec(StringView codec_string, Media::CodecID codec_id)
{
    if (!Reader::supports_codec(codec_id))
        return false;
    if (codec_id == Media::CodecID::VP8)
        return false;
    if (codec_id == Media::CodecID::VP9)
        return codec_string.starts_with("vp09"sv);
    if (codec_id == Media::CodecID::MP3)
        return codec_string.starts_with("mp4a."sv);
    return true;
}

}
