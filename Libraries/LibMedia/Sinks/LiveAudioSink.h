/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/ThreadSafeWeakable.h>
#include <AK/Time.h>
#include <LibCore/EventLoop.h>
#include <LibMedia/Export.h>
#include <LibMedia/MediaTime.h>
#include <LibMedia/PipelineStatus.h>
#include <LibMedia/Producers/AudioProducer.h>
#include <LibMedia/Sinks/AudioOutputFactory.h>
#include <LibMedia/Sinks/AudioOutputSink.h>

namespace Media {

// Plays audio on a clock that it doesn't drive. Each buffer of the output is given the audio that the clock says is due
// when the buffer is heard: audio that hasn't arrived by then is silence, and audio whose time has passed is skipped.
class MEDIA_API LiveAudioSink final : public AudioOutputSink
    , public ThreadSafeWeakable<LiveAudioSink> {
private:
    class OutputThreadData;

public:
    // How far ahead of being heard the output asks for its audio. This is lower than other playback's, so that more of
    // a live playback's delay is left for media that arrives late.
    static constexpr AK::Duration OUTPUT_LATENCY = AK::Duration::from_milliseconds(50);

    static ErrorOr<NonnullRefPtr<LiveAudioSink>> try_create(MediaTimeReader, PipelineStateChangeHandler, NonnullRefPtr<AudioOutputFactory>);
    LiveAudioSink(NonnullRefPtr<OutputThreadData>, MediaTimeReader, PipelineStateChangeHandler, NonnullRefPtr<AudioOutputFactory>);
    virtual ~LiveAudioSink() override;

    virtual ErrorOr<void> connect_input(NonnullRefPtr<AudioProducer> const&) override;
    virtual void disconnect_input(NonnullRefPtr<AudioProducer> const&) override;
    virtual void seek(AK::Duration) override;

    virtual void start() override;
    virtual void set_volume(double) override;
    virtual void reseek_input() override;

    virtual void clock_paused() override;
    virtual void clock_resumed() override;
    virtual void clock_seeked(AK::Duration time) override { seek(time); }

    virtual AudioOutputDebugInfo debug_info() const override;

private:
    void update_playback_stream_state();

    PipelineStateChangeHandler m_on_state_changed;
    NonnullRefPtr<AudioOutputFactory> m_output_factory;
    NonnullRefPtr<OutputThreadData> m_output_thread_data;
    MediaTimeReader m_time_reader;

    bool m_started_creating_playback_stream { false };
    bool m_playing { false };
    bool m_stream_is_playing { false };
    double m_volume { 1 };
};

}
