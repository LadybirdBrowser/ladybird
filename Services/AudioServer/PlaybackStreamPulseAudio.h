/*
 * Copyright (c) 2023-2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ConditionVariable.h>
#include <AK/Mutex.h>
#include <AK/Queue.h>
#include <AK/ThreadSafeWeakable.h>
#include <AudioServer/PulseAudioWrappers.h>
#include <LibAudio/PlaybackStream.h>

namespace Audio {

class PlaybackStreamPulseAudio final
    : public PlaybackStream {
public:
    static NonnullRefPtr<CreatePromise> create(OutputState, u32 target_latency_ms, AudioDataRequestCallback&&);

    virtual SampleSpecification sample_specification() const override;
    virtual StringView name() const override { return "PulseAudio"sv; }

    virtual NonnullRefPtr<Core::ThreadedPromise<void>> resume() override;
    virtual NonnullRefPtr<Core::ThreadedPromise<void>> drain_buffer_and_suspend() override;
    virtual NonnullRefPtr<Core::ThreadedPromise<void>> discard_buffer_and_suspend() override;

    virtual void notify_data_available() override;

    virtual NonnullRefPtr<Core::ThreadedPromise<void>> set_volume(double) override;
    virtual void set_on_output_lost(Function<void()>) override;

private:
    // This struct is kept alive until the control thread exits to prevent a use-after-free without blocking on
    // the UI thread. The PulseAudio main loop reaches it only through a weak reference.
    class InternalState
        : public AtomicRefCounted<InternalState>
        , public ThreadSafeWeakable<InternalState> {
    public:
        void set_stream(NonnullRefPtr<PulseAudioStream>&&);
        RefPtr<PulseAudioStream> const& stream();

        void enqueue(Function<void()>&&);
        void thread_loop();
        ErrorOr<void> check_is_running();
        void exit();

        // Main thread.
        void set_on_output_lost(Function<void()>);
        void output_lost();

    private:
        RefPtr<PulseAudioStream> m_stream { nullptr };

        Queue<Function<void()>> m_tasks;
        Mutex m_mutex;
        ConditionVariable m_wake_condition { m_mutex };

        Atomic<bool> m_exit { false };

        Function<void()> m_on_output_lost;
    };

    PlaybackStreamPulseAudio(NonnullRefPtr<InternalState>);
    ~PlaybackStreamPulseAudio();

    RefPtr<InternalState> m_state;
};

}
