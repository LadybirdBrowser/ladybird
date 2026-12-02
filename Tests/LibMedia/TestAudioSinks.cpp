/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibMedia/PipelineStatus.h>
#include <LibMedia/Producers/AudioProducer.h>
#include <LibMedia/Sinks/AudioOutputFactory.h>
#include <LibMedia/Sinks/AudioPlaybackSink.h>
#include <LibTest/TestCase.h>

#include "TestMediaCommon.h"

namespace {

// Produces silent blocks endlessly, with media time advancing at twice the rate of the output frames as a time
// stretcher at a rate of 2 would number them, and records the seeks it receives.
class RecordingAudioProducer final : public Media::AudioProducer {
public:
    struct Seek {
        AK::Duration timestamp;
        Optional<i64> output_frame;
    };

    static NonnullRefPtr<RecordingAudioProducer> create() { return adopt_ref(*new RecordingAudioProducer()); }

    virtual void start() override { }
    virtual ErrorOr<void> set_output_sample_specification(Audio::SampleSpecification sample_specification) override
    {
        MutexLocker locker { m_mutex };
        m_sample_specification = sample_specification;
        return {};
    }

    virtual Media::AudioProducerOutput peek() override
    {
        MutexLocker locker { m_mutex };
        if (!m_sample_specification.is_valid())
            return { nullptr, Media::PipelineStatus::Pending };
        if (m_block.is_empty()) {
            m_block.initialize(m_sample_specification, m_next_output_frame, frames_per_block);
            for (size_t channel = 0; channel < m_block.channel_count(); channel++)
                m_block.channel_data(channel).fill(0.0f);
            m_block.set_media_time_start(m_next_media_time);
            m_block.set_media_time_duration(media_time_per_block());
        }
        return { &m_block, Media::PipelineStatus::HaveData };
    }

    virtual void consume() override
    {
        MutexLocker locker { m_mutex };
        m_next_output_frame += frames_per_block;
        m_next_media_time += media_time_per_block();
        m_block.clear();
    }

    virtual void set_wake_handler(Media::PipelineWakeHandler handler) override { m_wake_handler = move(handler); }

    virtual void seek(AK::Duration timestamp) override
    {
        reposition(timestamp, timestamp.to_time_units(1, output_sample_rate()), {});
    }

    virtual void seek_continuing_at_output_frame(AK::Duration timestamp, i64 output_frame) override
    {
        reposition(timestamp, output_frame, output_frame);
    }

    Vector<Seek> seeks() const
    {
        MutexLocker locker { m_mutex };
        return m_seeks;
    }

    u32 output_sample_rate() const
    {
        MutexLocker locker { m_mutex };
        return m_sample_specification.sample_rate();
    }

private:
    static constexpr size_t frames_per_block = 1024;

    RecordingAudioProducer() = default;

    AK::Duration media_time_per_block() const { return AK::Duration::from_time_units(frames_per_block * 2, 1, m_sample_specification.sample_rate()); }

    void reposition(AK::Duration timestamp, i64 output_frame, Optional<i64> recorded_output_frame)
    {
        {
            MutexLocker locker { m_mutex };
            m_seeks.append({ timestamp, recorded_output_frame });
            m_next_output_frame = output_frame;
            m_next_media_time = timestamp;
            m_block.clear();
        }
        if (m_wake_handler)
            m_wake_handler();
    }

    mutable Mutex m_mutex;
    Audio::SampleSpecification m_sample_specification;
    Media::AudioBlock m_block;
    i64 m_next_output_frame { 0 };
    AK::Duration m_next_media_time;
    Vector<Seek> m_seeks;
    Media::PipelineWakeHandler m_wake_handler;
};

}

// Has no data to hand out, and reports whatever status the test gives it.
class StatusAudioProducer final : public Media::AudioProducer {
public:
    static NonnullRefPtr<StatusAudioProducer> create(Media::PipelineStatus status) { return adopt_ref(*new StatusAudioProducer(status)); }

    virtual void start() override { }
    virtual ErrorOr<void> set_output_sample_specification(Audio::SampleSpecification) override { return {}; }

    virtual Media::AudioProducerOutput peek() override
    {
        MutexLocker locker { m_mutex };
        return { nullptr, m_status };
    }

    virtual void consume() override { }
    virtual void set_wake_handler(Media::PipelineWakeHandler handler) override { m_wake_handler = move(handler); }
    virtual void seek(AK::Duration) override { }

    void set_status(Media::PipelineStatus status)
    {
        {
            MutexLocker locker { m_mutex };
            m_status = status;
        }
        if (m_wake_handler)
            m_wake_handler();
    }

private:
    explicit StatusAudioProducer(Media::PipelineStatus status)
        : m_status(status)
    {
    }

    Mutex m_mutex;
    Media::PipelineStatus m_status;
    Media::PipelineWakeHandler m_wake_handler;
};

TEST_CASE(audio_playback_sink_reseeks_its_input_from_the_written_output_without_moving_the_clock)
{
    auto& loop = never_destroyed_event_loop();

    auto sink = MUST(Media::AudioPlaybackSink::try_create([](Media::PipelineStatus, Media::PipelineCheckpoint) { }, Media::AudioOutputFactory::create_null()));
    auto producer = RecordingAudioProducer::create();
    MUST(sink->connect_input(producer));
    sink->start();
    EXPECT(pump_until(loop, [&] { return !producer->seeks().is_empty(); }));

    sink->resume();
    auto time_reader = sink->time_reader();
    EXPECT(pump_until(loop, [&] { return time_reader.current_time() > AK::Duration::from_milliseconds(300); }));

    auto time_before_reseeking = time_reader.current_time();
    sink->reseek_input();
    auto time_after_reseeking = time_reader.current_time();

    // The input continues the written output, at the media time that the written blocks reached by that frame.
    auto seeks = producer->seeks();
    auto const& reseek = seeks.last();
    EXPECT(reseek.output_frame.has_value());
    if (!reseek.output_frame.has_value())
        return;
    EXPECT(reseek.output_frame.value() > 0);
    auto sample_rate = producer->output_sample_rate();
    auto expected_timestamp = AK::Duration::from_time_units(reseek.output_frame.value() * 2, 1, sample_rate);
    EXPECT(reseek.timestamp > expected_timestamp - AK::Duration::from_milliseconds(1));
    EXPECT(reseek.timestamp < expected_timestamp + AK::Duration::from_milliseconds(1));

    EXPECT(time_after_reseeking >= time_before_reseeking);
    EXPECT(time_after_reseeking - time_before_reseeking < AK::Duration::from_milliseconds(50));
    EXPECT(pump_until(loop, [&] { return time_reader.current_time() > time_after_reseeking + AK::Duration::from_milliseconds(200); }));
}

// Video sinks stop watching a stopped clock until they are told it resumed, so a seek while playing must hold the clock
// rather than stop it. Pausing must then stop it, even before the stream has finished stopping for the seek.
TEST_CASE(audio_playback_sink_holds_its_clock_through_a_seek_while_playing)
{
    auto& loop = never_destroyed_event_loop();

    auto sink = MUST(Media::AudioPlaybackSink::try_create([](Media::PipelineStatus, Media::PipelineCheckpoint) { }, Media::AudioOutputFactory::create_null()));
    auto producer = RecordingAudioProducer::create();
    MUST(sink->connect_input(producer));
    sink->start();
    EXPECT(pump_until(loop, [&] { return !producer->seeks().is_empty(); }));

    sink->resume();
    auto time_reader = sink->time_reader();
    EXPECT(pump_until(loop, [&] { return time_reader.current_time() > AK::Duration::from_milliseconds(100); }));

    sink->seek(AK::Duration::from_seconds(2));
    EXPECT(time_reader.time_state(MonotonicTime::now()).is_advancing);
    EXPECT(pump_until(loop, [&] { return time_reader.current_time() > AK::Duration::from_milliseconds(2100); }));

    sink->seek(AK::Duration::from_seconds(1));
    sink->pause();
    EXPECT(!time_reader.time_state(MonotonicTime::now()).is_advancing);
    loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT(pump_until(loop, [&] { return !time_reader.time_state(MonotonicTime::now()).is_advancing; }));
}

TEST_CASE(audio_playback_sink_reports_readiness_at_zero_rate)
{
    auto& loop = never_destroyed_event_loop();

    Optional<Media::PipelineStatus> last_status;
    auto sink = MUST(Media::AudioPlaybackSink::try_create([&](Media::PipelineStatus status, Media::PipelineCheckpoint) { last_status = status; }, Media::AudioOutputFactory::create_null()));
    auto producer = RecordingAudioProducer::create();
    MUST(sink->connect_input(producer));
    sink->set_playback_rate(0.0f);
    sink->start();
    sink->resume();

    // Readiness must resolve while playback is stopped, without waiting for a producer's idle timeout.
    if (!pump_until(loop, [&] { return last_status == Media::PipelineStatus::HaveData; })) {
        FAIL("The sink did not report ready data at a playback rate of zero");
        return;
    }
    auto time_reader = sink->time_reader();
    EXPECT_EQ(time_reader.current_time(), AK::Duration::zero());
    EXPECT(!time_reader.time_state(MonotonicTime::now()).is_advancing);

    // Seeking must also resolve while the clock remains stopped at the new position.
    last_status.clear();
    auto seek_target = AK::Duration::from_seconds(2);
    sink->seek(seek_target);
    if (!pump_until(loop, [&] { return last_status == Media::PipelineStatus::HaveData; })) {
        FAIL("The sink did not report ready data after seeking at a playback rate of zero");
        return;
    }
    EXPECT_EQ(time_reader.current_time(), seek_target);
    EXPECT(!time_reader.time_state(MonotonicTime::now()).is_advancing);

    sink->set_playback_rate(1.0f);
    EXPECT(pump_until(loop, [&] { return time_reader.current_time() > seek_target + AK::Duration::from_milliseconds(100); }));
}

// A sink whose playback rate is zero does not pull from its input, but nothing else reports its input's status, so it
// must still report that status as it changes.
TEST_CASE(audio_playback_sink_reports_its_inputs_status_while_its_playback_rate_is_zero)
{
    auto& loop = never_destroyed_event_loop();

    Optional<Media::PipelineStatus> last_dispatched_status;
    auto sink = MUST(Media::AudioPlaybackSink::try_create([&](Media::PipelineStatus status, Media::PipelineCheckpoint) { last_dispatched_status = status; }, Media::AudioOutputFactory::create_null()));
    auto producer = StatusAudioProducer::create(Media::PipelineStatus::Blocked);
    MUST(sink->connect_input(producer));
    sink->start();
    EXPECT(pump_until(loop, [&] { return last_dispatched_status == Media::PipelineStatus::Blocked; }));

    sink->set_playback_rate(0.0f);
    producer->set_status(Media::PipelineStatus::Pending);
    EXPECT(pump_until(loop, [&] { return last_dispatched_status == Media::PipelineStatus::Pending; }));
}
