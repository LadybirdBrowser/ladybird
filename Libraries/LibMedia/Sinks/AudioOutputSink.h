/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/Time.h>
#include <LibMedia/Export.h>
#include <LibMedia/PlaybackDebugInfo.h>
#include <LibMedia/Sinks/AudioSink.h>

namespace Media {

// An audio sink that plays what it pulls through an audio output.
class MEDIA_API AudioOutputSink : public AudioSink {
public:
    virtual ~AudioOutputSink() override = default;

    // Opens the output, which nothing is heard from before.
    virtual void start() = 0;
    virtual void set_volume(double) = 0;

    // Replaces the output's queued audio with audio read again from the input, from the clock's current time.
    virtual void reseek_input() = 0;

    // A sink that drives the playback's clock changes along with it, so only a sink that follows the clock needs
    // these.
    virtual void clock_paused() { }
    virtual void clock_resumed() { }
    virtual void clock_seeked(AK::Duration) { }

    // Describes the stream that the output plays through, once it has been opened.
    virtual AudioOutputDebugInfo debug_info() const = 0;

    Function<void(Error&&)> on_audio_output_error;
};

}
