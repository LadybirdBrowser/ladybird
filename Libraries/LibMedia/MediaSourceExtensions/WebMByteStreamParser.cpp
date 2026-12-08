/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMedia/Containers/Matroska/Utilities.h>
#include <LibMedia/MediaSourceExtensions/WebMByteStreamParser.h>

namespace Media::MediaSourceExtensions {

bool WebMByteStreamParser::supports_codec(StringView, Media::CodecID codec_id)
{
    return Media::Matroska::supports_codec_in_container(Media::ContainerID::WebM, codec_id);
}

}
