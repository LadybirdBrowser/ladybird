/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibCore/System.h>
#include <LibMedia/MediaTime.h>
#include <LibMedia/PipelineStatus.h>
#include <LibMedia/Producers/AudioProducer.h>
#include <LibMedia/Sinks/AudioOutputFactory.h>
#include <LibMedia/Sinks/AudioPlaybackSink.h>
#include <LibMedia/Sinks/LiveAudioSink.h>
#include <LibTest/TestCase.h>
#include <Tests/LibAudio/FakeDeviceStream.h>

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
    if (!pump_until(loop, [&] { return !producer->seeks().is_empty(); })) {
        FAIL("The sink never seeked its input");
        return;
    }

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

namespace {

constexpr u32 SAMPLE_RATE = FakeDeviceStream::SAMPLE_RATE;

// Hands out the blocks it is given, whose every sample is the index of its frame, and then the status it is given.
class ScriptedAudioProducer final : public Media::AudioProducer {
public:
    struct Block {
        i64 first_frame { 0 };
        size_t frame_count { 0 };
    };

    static NonnullRefPtr<ScriptedAudioProducer> create(Vector<Block> blocks, Media::PipelineStatus end_status)
    {
        return adopt_ref(*new ScriptedAudioProducer(move(blocks), end_status));
    }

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
        if (m_next_block >= m_blocks.size())
            return { nullptr, m_end_status };
        if (m_block.is_empty()) {
            auto const& block = m_blocks[m_next_block];
            m_block.initialize(m_sample_specification, block.first_frame, block.frame_count);
            for (size_t channel = 0; channel < m_block.channel_count(); channel++) {
                auto data = m_block.channel_data(channel);
                for (size_t frame = 0; frame < block.frame_count; frame++)
                    data[frame] = static_cast<float>(block.first_frame + static_cast<i64>(frame));
            }
            m_block.set_media_time_start(AK::Duration::from_time_units(block.first_frame, 1, SAMPLE_RATE));
            m_block.set_media_time_duration(AK::Duration::from_time_units(static_cast<i64>(block.frame_count), 1, SAMPLE_RATE));
        }
        return { &m_block, Media::PipelineStatus::HaveData };
    }

    bool all_blocks_taken()
    {
        MutexLocker locker { m_mutex };
        return m_next_block >= m_blocks.size();
    }

    virtual void consume() override
    {
        MutexLocker locker { m_mutex };
        m_next_block++;
        m_block.clear();
    }

    virtual void set_wake_handler(Media::PipelineWakeHandler handler) override { m_wake_handler = move(handler); }

    // The blocks are where they are, wherever playback goes.
    virtual void seek(AK::Duration) override
    {
        if (m_wake_handler)
            m_wake_handler();
    }

private:
    ScriptedAudioProducer(Vector<Block> blocks, Media::PipelineStatus end_status)
        : m_blocks(move(blocks))
        , m_end_status(end_status)
    {
    }

    Mutex m_mutex;
    Audio::SampleSpecification m_sample_specification;
    Vector<Block> m_blocks;
    size_t m_next_block { 0 };
    Media::PipelineStatus m_end_status;
    Media::AudioBlock m_block;
    Media::PipelineWakeHandler m_wake_handler;
};

// The outputs a factory opened, which the test plays by hand.
struct FakeOutputs final : public AtomicRefCounted<FakeOutputs> {
    Vector<NonnullRefPtr<FakeDeviceStream>> streams;

    static NonnullRefPtr<Media::AudioOutputFactory> factory_for(NonnullRefPtr<FakeOutputs> outputs)
    {
        return Media::AudioOutputFactory::create([outputs](Audio::OutputState initial_state, u32, Audio::PlaybackStream::AudioDataRequestCallback callback) {
            auto stream = adopt_ref(*new FakeDeviceStream(initial_state, move(callback)));
            outputs->streams.append(stream);
            auto promise = Audio::PlaybackStream::CreatePromise::construct();
            promise->resolve(NonnullRefPtr<Audio::PlaybackStream> { stream });
            return promise;
        });
    }

    FakeDeviceStream& stream() { return *streams.last(); }
};

float first_channel_at(Vector<float> const& samples, size_t frame)
{
    return samples[frame * FakeDeviceStream::CHANNEL_COUNT];
}

void pump_for(Core::EventLoop& loop, AK::Duration duration)
{
    auto deadline = MonotonicTime::now() + duration;
    while (MonotonicTime::now() < deadline) {
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
        (void)Core::System::sleep_ms(5);
    }
}

struct StatusLog final : public RefCounted<StatusLog> {
    Vector<Media::PipelineStatus> statuses;

    bool contains(Media::PipelineStatus status) const { return statuses.contains_slow(status); }
};

// A live sink playing the producer's blocks on the clock, whose output is played by hand once it has data.
struct LiveSinkFixture {
    LiveSinkFixture(Core::EventLoop& loop, AK::Duration clock_time, NonnullRefPtr<ScriptedAudioProducer> producer)
        : clock(clock_time, Media::MediaTimeProgression::Advancing)
        , outputs(adopt_ref(*new FakeOutputs))
    {
        sink = MUST(Media::LiveAudioSink::try_create(clock.reader(), [log = log](Media::PipelineStatus status, Media::PipelineCheckpoint) { log->statuses.append(status); }, FakeOutputs::factory_for(outputs)));
        MUST(sink->connect_input(producer));
        sink->start();
        sink->clock_resumed();
        // The sink takes what its input has as soon as it can, up to the blocks it holds.
        pump_for(loop, milliseconds(50));
        EXPECT(pump_until(loop, [&] { return producer->all_blocks_taken(); }));
    }

    AnchoredClock clock;
    NonnullRefPtr<FakeOutputs> outputs;
    NonnullRefPtr<StatusLog> log { adopt_ref(*new StatusLog) };
    RefPtr<Media::LiveAudioSink> sink;
};

}

// The output is given the audio that the clock says is due when it is heard, and silence where none has arrived.
TEST_CASE(live_audio_sink_plays_what_the_clock_says_is_due)
{
    auto& loop = never_destroyed_event_loop();
    LiveSinkFixture fixture { loop, milliseconds(995), ScriptedAudioProducer::create({ { 48'000, 480 } }, Media::PipelineStatus::Pending) };

    // The clock is at 995ms, which is frame 47760, and the audio starts at 1s, which is frame 48000.
    auto output = fixture.outputs->stream().render_heard_at(480, fixture.clock.anchor);
    EXPECT_EQ(output.size(), 480u * FakeDeviceStream::CHANNEL_COUNT);
    EXPECT_EQ(first_channel_at(output, 0), 0.0f);
    EXPECT_EQ(first_channel_at(output, 239), 0.0f);
    EXPECT_EQ(first_channel_at(output, 240), 48'000.0f);
    EXPECT_EQ(first_channel_at(output, 479), 48'239.0f);
}

TEST_CASE(live_audio_sink_skips_audio_that_is_already_late)
{
    auto& loop = never_destroyed_event_loop();
    LiveSinkFixture fixture { loop, milliseconds(1000), ScriptedAudioProducer::create({ { 47'000, 480 }, { 48'000, 480 } }, Media::PipelineStatus::Pending) };

    auto output = fixture.outputs->stream().render_heard_at(480, fixture.clock.anchor);
    EXPECT_EQ(first_channel_at(output, 0), 48'000.0f);
}

// The output and the clock run at slightly different rates. A small drift is made up a frame at a time, and a large
// one at once.
TEST_CASE(live_audio_sink_follows_the_clock_when_the_output_drifts)
{
    auto& loop = never_destroyed_event_loop();
    LiveSinkFixture fixture { loop, milliseconds(1000), ScriptedAudioProducer::create({ { 48'000, 1'600 }, { 49'600, 1'600 }, { 51'200, 1'600 }, { 52'800, 1'600 } }, Media::PipelineStatus::Pending) };
    auto& stream = fixture.outputs->stream();

    auto first = stream.render_heard_at(480, fixture.clock.anchor);
    EXPECT_EQ(first_channel_at(first, 0), 48'000.0f);

    // The second buffer is heard 2ms later than the first one's length says, so one frame is skipped.
    auto second = stream.render_heard_at(480, fixture.clock.anchor + milliseconds(12));
    EXPECT_EQ(first_channel_at(second, 0), 48'481.0f);

    // A buffer heard far from where the output has got to starts at the clock.
    auto third = stream.render_heard_at(480, fixture.clock.anchor + milliseconds(100));
    EXPECT_EQ(first_channel_at(third, 0), 52'800.0f);
}

TEST_CASE(live_audio_sink_reports_its_end_once_its_audio_has_been_played)
{
    auto& loop = never_destroyed_event_loop();
    LiveSinkFixture fixture { loop, milliseconds(1000), ScriptedAudioProducer::create({ { 48'000, 480 } }, Media::PipelineStatus::EndOfStream) };
    auto& stream = fixture.outputs->stream();

    pump_for(loop, milliseconds(50));
    EXPECT(!fixture.log->contains(Media::PipelineStatus::EndOfStream));

    // The clock has already passed the audio by the time the output takes it, so the end follows once it has.
    (void)stream.render_heard_at(480, fixture.clock.anchor);
    EXPECT(pump_until(loop, [&] { return fixture.log->contains(Media::PipelineStatus::EndOfStream); }));
}

// The end isn't reported while the last audio is still to be heard, as playback ending would cut it short. The audio
// has been heard once the clock has passed it.
TEST_CASE(live_audio_sink_reports_its_end_only_once_its_last_audio_is_heard)
{
    auto& loop = never_destroyed_event_loop();
    // The audio runs from 11 s to 11.01 s on the timeline.
    LiveSinkFixture fixture { loop, milliseconds(1000), ScriptedAudioProducer::create({ { 528'000, 480 } }, Media::PipelineStatus::EndOfStream) };
    auto& stream = fixture.outputs->stream();

    // The clock reaches the audio ten seconds from now, when the output says it will play it, so the sink can't have
    // seen the clock pass it before the test holds the clock.
    auto heard_at = MonotonicTime::now() + AK::Duration::from_seconds(10);
    fixture.clock.writer.publish_monotonic_anchor(heard_at, milliseconds(11'000), 1.0f, Media::MediaTimeProgression::Advancing);
    EXPECT_EQ(stream.render_heard_at(480, heard_at).size(), 480u * FakeDeviceStream::CHANNEL_COUNT);

    // The clock is held where the audio is still being heard, so no amount of waiting ends playback. Each buffer the
    // output asks for has the sink look again.
    fixture.clock.writer.publish_monotonic_anchor(MonotonicTime::now(), milliseconds(11'005), 1.0f, Media::MediaTimeProgression::Stopped);
    (void)stream.render_heard_at(480, MonotonicTime::now());
    pump_for(loop, milliseconds(50));
    EXPECT(!fixture.log->contains(Media::PipelineStatus::EndOfStream));

    fixture.clock.writer.publish_monotonic_anchor(MonotonicTime::now(), milliseconds(11'010), 1.0f, Media::MediaTimeProgression::Stopped);
    (void)stream.render_heard_at(480, MonotonicTime::now());
    EXPECT(pump_until(loop, [&] { return fixture.log->contains(Media::PipelineStatus::EndOfStream); }));
}

TEST_CASE(live_audio_sink_suspends_its_output_while_paused_and_reopens_a_lost_one)
{
    auto& loop = never_destroyed_event_loop();
    LiveSinkFixture fixture { loop, milliseconds(1000), ScriptedAudioProducer::create({}, Media::PipelineStatus::Pending) };
    EXPECT_EQ(fixture.outputs->streams.size(), 1u);
    EXPECT_EQ(fixture.outputs->stream().resume_count, 1u);

    fixture.sink->clock_paused();
    EXPECT_EQ(fixture.outputs->stream().discard_count, 1u);
    fixture.sink->clock_resumed();
    EXPECT_EQ(fixture.outputs->stream().resume_count, 2u);

    fixture.outputs->stream().lose_output();
    EXPECT(pump_until(loop, [&] { return fixture.outputs->streams.size() == 2; }));
    EXPECT(pump_until(loop, [&] { return fixture.outputs->stream().resume_count == 1; }));
}

namespace {

// A sink that plays the producer's blocks and drives the clock, whose output is played by hand once it has data.
struct PlaybackSinkFixture {
    PlaybackSinkFixture(Core::EventLoop& loop, NonnullRefPtr<ScriptedAudioProducer> producer)
        : outputs(adopt_ref(*new FakeOutputs))
    {
        sink = MUST(Media::AudioPlaybackSink::try_create([log = log](Media::PipelineStatus status, Media::PipelineCheckpoint) { log->statuses.append(status); }, FakeOutputs::factory_for(outputs)));
        MUST(sink->connect_input(producer));
        sink->start();
        sink->resume();
        // The sink takes what its input has as soon as it can, and the stream it resumes says so on the main thread.
        pump_for(loop, milliseconds(50));
        EXPECT(pump_until(loop, [&] { return producer->all_blocks_taken(); }));
    }

    NonnullRefPtr<FakeOutputs> outputs;
    NonnullRefPtr<StatusLog> log { adopt_ref(*new StatusLog) };
    RefPtr<Media::AudioPlaybackSink> sink;
};

}

// The clock is where the audio the output was last given is when the output says it is heard.
TEST_CASE(audio_playback_sink_drives_the_clock_by_when_its_audio_is_heard)
{
    auto& loop = never_destroyed_event_loop();
    PlaybackSinkFixture fixture { loop, ScriptedAudioProducer::create({ { 0, 1'600 }, { 1'600, 1'600 } }, Media::PipelineStatus::Pending) };

    auto heard_at = MonotonicTime::now() + milliseconds(50);
    auto output = fixture.outputs->stream().render_heard_at(480, heard_at);
    EXPECT_EQ(output.size(), 480u * FakeDeviceStream::CHANNEL_COUNT);
    EXPECT_EQ(first_channel_at(output, 0), 0.0f);
    EXPECT_EQ(first_channel_at(output, 479), 479.0f);

    auto time_state = fixture.sink->time_reader().time_state(heard_at + milliseconds(5));
    EXPECT(time_state.is_advancing);
    EXPECT(time_state.time >= AK::Duration::from_microseconds(4'900));
    EXPECT(time_state.time <= AK::Duration::from_microseconds(5'100));
}

// Pausing stops the stream at once, rather than letting it play out what it holds.
TEST_CASE(audio_playback_sink_discards_its_output_when_paused)
{
    auto& loop = never_destroyed_event_loop();
    PlaybackSinkFixture fixture { loop, ScriptedAudioProducer::create({ { 0, 1'600 } }, Media::PipelineStatus::Pending) };
    (void)fixture.outputs->stream().render_heard_at(480, MonotonicTime::now());

    fixture.sink->pause();
    EXPECT_EQ(fixture.outputs->stream().discard_count, 1u);
    EXPECT_EQ(fixture.outputs->stream().drain_count, 0u);
}

TEST_CASE(audio_playback_sink_reopens_a_lost_output_and_plays_on)
{
    auto& loop = never_destroyed_event_loop();
    PlaybackSinkFixture fixture { loop, ScriptedAudioProducer::create({ { 0, 1'600 } }, Media::PipelineStatus::Pending) };
    EXPECT_EQ(fixture.outputs->streams.size(), 1u);

    fixture.outputs->stream().lose_output();
    EXPECT(pump_until(loop, [&] { return fixture.outputs->streams.size() == 2; }));
    EXPECT(pump_until(loop, [&] { return fixture.outputs->stream().resume_count == 1; }));
}

// Once what the sink was given has been played and its input has nothing more, it says that it is waiting.
TEST_CASE(audio_playback_sink_reports_waiting_once_it_runs_dry)
{
    auto& loop = never_destroyed_event_loop();
    PlaybackSinkFixture fixture { loop, ScriptedAudioProducer::create({ { 0, 480 } }, Media::PipelineStatus::Pending) };
    fixture.log->statuses.clear();

    auto now = MonotonicTime::now();
    (void)fixture.outputs->stream().render_heard_at(480, now);
    (void)fixture.outputs->stream().render_heard_at(480, now + milliseconds(10));
    EXPECT(pump_until(loop, [&] { return fixture.log->contains(Media::PipelineStatus::Pending); }));
}
