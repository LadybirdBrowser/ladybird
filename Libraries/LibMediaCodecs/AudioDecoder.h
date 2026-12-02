/*
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullOwnPtr.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibMediaCodecs/AudioBlock.h>
#include <LibMediaCodecs/DecoderError.h>

namespace Media {

class AudioDecoder {
public:
    virtual ~AudioDecoder() { }

    virtual DecoderErrorOr<void> receive_coded_data(CodedFrame const&) = 0;
    virtual void signal_end_of_stream() = 0;
    // Writes buffered audio samples to the provided block, up to its capacity.
    virtual DecoderErrorOr<void> write_next_block(AudioBlock&) = 0;

    virtual void flush() = 0;

    // Describes the implementation that decodes, for people diagnosing playback.
    virtual String name() const = 0;
};

}
