/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Vector.h>
#include <LibAudio/PlaybackStream.h>
#include <LibCore/System.h>
#include <LibIPC/Transport.h>
#include <LibTest/TestCase.h>

// A device stream the test drives by hand: it records control calls and renders a callback on demand.
class FakeDeviceStream final : public Audio::PlaybackStream {
public:
    static constexpr u32 SAMPLE_RATE = 48000;
    static constexpr u32 CHANNEL_COUNT = 2;

    FakeDeviceStream(Audio::OutputState initial_state, AudioDataRequestCallback callback)
        : m_playing(initial_state == Audio::OutputState::Playing)
        , m_callback(move(callback))
    {
    }

    Audio::SampleSpecification sample_specification() const override { return { SAMPLE_RATE, Audio::ChannelMap::stereo() }; }
    StringView name() const override { return "Fake device"sv; }

    NonnullRefPtr<Core::ThreadedPromise<void>> resume() override
    {
        resume_count++;
        auto promise = Core::ThreadedPromise<void>::create();
        if (fails_to_resume) {
            promise->reject(Error::from_string_literal("The fake device stream failed to resume"));
            return promise;
        }
        m_playing = true;
        promise->resolve();
        return promise;
    }

    NonnullRefPtr<Core::ThreadedPromise<void>> drain_buffer_and_suspend() override
    {
        m_playing = false;
        drain_count++;
        auto promise = Core::ThreadedPromise<void>::create();
        promise->resolve();
        return promise;
    }

    NonnullRefPtr<Core::ThreadedPromise<void>> discard_buffer_and_suspend() override
    {
        m_playing = false;
        discard_count++;
        auto promise = Core::ThreadedPromise<void>::create();
        promise->resolve();
        return promise;
    }

    void notify_data_available() override { }

    void set_on_output_lost(Function<void()> on_output_lost) override { m_on_output_lost = move(on_output_lost); }

    NonnullRefPtr<Core::ThreadedPromise<void>> set_volume(double) override
    {
        auto promise = Core::ThreadedPromise<void>::create();
        promise->resolve();
        return promise;
    }

    bool is_playing() const { return m_playing; }

    // The device goes away, the way a PulseAudio stream does when its daemon restarts.
    void lose_output()
    {
        if (auto lost = move(m_on_output_lost))
            lost();
    }

    // One device callback worth of output.
    Vector<float> render(size_t frame_count)
    {
        Vector<float> buffer;
        buffer.resize(frame_count * CHANNEL_COUNT);
        auto written = m_callback(buffer, MonotonicTime::now() + latency);
        EXPECT_EQ(written.size(), buffer.size());
        return buffer;
    }

    // One callback worth of output from a callback that may write nothing, as frames written.
    size_t render_what_is_written(size_t frame_count)
    {
        Vector<float> buffer;
        buffer.resize(frame_count * CHANNEL_COUNT);
        return m_callback(buffer, MonotonicTime::now() + latency).size() / CHANNEL_COUNT;
    }

    // One device callback worth of output that is heard from the given time, of which only what the callback wrote is
    // kept.
    Vector<float> render_heard_at(size_t frame_count, MonotonicTime buffer_starts_playing_at)
    {
        Vector<float> buffer;
        buffer.resize(frame_count * CHANNEL_COUNT);
        auto written = m_callback(buffer, buffer_starts_playing_at);
        buffer.resize(written.size());
        return buffer;
    }

    bool fails_to_resume { false };
    size_t resume_count { 0 };
    size_t drain_count { 0 };
    size_t discard_count { 0 };
    // What the device claims to hold ahead of the next render.
    AK::Duration latency;

private:
    bool m_playing { false };
    AudioDataRequestCallback m_callback;
    Function<void()> m_on_output_lost;
};
