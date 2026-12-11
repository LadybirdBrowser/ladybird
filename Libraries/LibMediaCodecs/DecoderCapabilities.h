/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Optional.h>
#include <LibIPC/Forward.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/VocabularyRustFFI.h>

namespace Media {

class ParsedCodec;

using DecoderCapabilitiesFunction = Optional<DecoderCapabilities> (*)(ParsedCodec const&);

}

namespace IPC {

template<>
MEDIACODECS_API ErrorOr<void> encode(Encoder&, Media::DecoderCapabilities const&);

template<>
MEDIACODECS_API ErrorOr<Media::DecoderCapabilities> decode(Decoder&);

}
