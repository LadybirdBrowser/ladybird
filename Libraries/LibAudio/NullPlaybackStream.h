/*
 * Copyright (c) 2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibAudio/PlaybackStream.h>

namespace Audio {

// A virtual audio output device which pulls audio at wall-clock pace and discards it. This keeps media pipelines
// running without requiring an audio server or hardware output device.
class AUDIO_API NullPlaybackStream final : public PlaybackStream {
public:
    static NonnullRefPtr<PlaybackStream> create(OutputState initial_output_state, u32 target_latency_ms, AudioDataRequestCallback);
    // For a stream that stands in for a device, in that device's format.
    static NonnullRefPtr<PlaybackStream> create(SampleSpecification, OutputState initial_output_state, u32 target_latency_ms, AudioDataRequestCallback);

    virtual SampleSpecification sample_specification() const override;
    virtual StringView name() const override { return "Null"sv; }
    virtual NonnullRefPtr<Core::ThreadedPromise<void>> resume() override;
    virtual NonnullRefPtr<Core::ThreadedPromise<void>> drain_buffer_and_suspend() override;
    virtual NonnullRefPtr<Core::ThreadedPromise<void>> discard_buffer_and_suspend() override;
    virtual void notify_data_available() override;
    virtual NonnullRefPtr<Core::ThreadedPromise<void>> set_volume(double) override;
    virtual void set_on_output_lost(Function<void()>) override { }

private:
    class State;

    explicit NullPlaybackStream(NonnullRefPtr<State>);
    virtual ~NullPlaybackStream() override;

    NonnullRefPtr<State> m_state;
};

}
