/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/StringView.h>
#include <LibMedia/Export.h>
#include <LibMediaCodecs/CodecID.h>

namespace Media::MediaSourceExtensions {

// https://w3c.github.io/mse-byte-stream-format-isobmff/
class MEDIA_API ISOBMFFByteStreamParser final {
public:
    static bool supports_codec(StringView, Media::CodecID);
};

}
