/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullOwnPtr.h>
#include <AK/Span.h>
#include <LibAudio/SampleSpecification.h>
#include <LibMediaCodecs/AudioDecoder.h>
#include <LibMediaCodecs/CodecParameters.h>
#include <LibMediaCodecs/DecoderCapabilities.h>
#include <LibMediaCodecs/DecoderError.h>

namespace Media {

using AudioDecoderFactory = DecoderErrorOr<NonnullOwnPtr<AudioDecoder>> (*)(CodecID, Audio::SampleSpecification const&, ReadonlyBytes);

struct AudioDecoderRegistration {
    DecoderCapabilitiesFunction capabilities;
    AudioDecoderFactory create;
};

}
