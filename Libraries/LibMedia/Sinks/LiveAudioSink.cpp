/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/AtomicRefCounted.h>
#include <AK/ConditionVariable.h>
#include <AK/Mutex.h>
#include <AK/ScopeGuard.h>
#include <LibAudio/PlaybackStream.h>
#include <LibMedia/Sinks/LiveAudioSink.h>
#include <LibMediaCodecs/AudioBlock.h>
#include <LibThreading/Thread.h>

namespace Media {

static constexpr size_t BLOCK_QUEUE_CAPACITY = 4;
// The output's clock and the playback's run at slightly different rates. Up to this far apart, the output is nudged
// back into step one frame per buffer, which no one can hear, and past it the output jumps to where the clock is.
static constexpr AK::Duration MAXIMUM_NUDGED_DRIFT = AK::Duration::from_milliseconds(20);
static constexpr AK::Duration DRIFT_TOLERANCE = AK::Duration::from_milliseconds(1);

class LiveAudioSink::OutputThreadData : public AtomicRefCounted<OutputThreadData> {
public:
    explicit OutputThreadData(MediaTimeReader time_reader)
        : m_main_thread_event_loop(Core::EventLoop::current())
        , m_time_reader(time_reader)
        , m_pull_thread_time_reader(move(time_reader))
    {
    }

    void run();
    bool can_pull_while_locked() const;
    ReadonlySpan<float> fill_output_buffer(Span<float>, MonotonicTime buffer_starts_playing_at);
    void clear_queue_while_locked();
    void report_status_while_locked(PipelineStatus, PipelineCheckpoint, u32 seek_id);
    void signal_while_locked();

    ThreadSafeWeakRef<LiveAudioSink> m_sink;
    Core::EventLoop& m_main_thread_event_loop;

    Mutex m_mutex;
    ConditionVariable m_condition { m_mutex };

    RefPtr<AudioProducer> m_input;
    RefPtr<Audio::PlaybackStream> m_playback_stream;
    Audio::SampleSpecification m_sample_specification;
    // A reader keeps track of the time it last read, so each thread has its own.
    MediaTimeReader m_time_reader;
    MediaTimeReader m_pull_thread_time_reader;

    Array<AudioBlock, BLOCK_QUEUE_CAPACITY> m_blocks;
    size_t m_block_head { 0 };
    size_t m_block_count { 0 };
    // The frame on the playback's timeline that the output plays next. Unset until the clock first moves, and after
    // a seek or a pause, so that it is taken from the clock again.
    Optional<i64> m_next_frame_to_play;

    // A seek ID of zero means the input has yet to be seeked to where playback is. The IDs come from a count that is
    // never reset, so that what an earlier input gave can't pass for a later seek's.
    u32 m_seek_id { 0 };
    u32 m_last_seek_id { 0 };
    bool m_input_seek_in_flight { false };
    bool m_waiting_for_upstream_data { false };
    bool m_input_is_suspended { false };
    // Set to the input's checkpoint once it has reached its end, which is reported when the queue has played out.
    Optional<PipelineCheckpoint> m_end_of_input_checkpoint;
    // Where the last audio written to the output ends on the playback's timeline. The end waits for the clock to pass
    // it, which is when that audio has been heard.
    Optional<AK::Duration> m_written_audio_end;
    bool m_should_exit { false };

    PipelineStatus m_last_reported_status { PipelineStatus::Pending };
    PipelineCheckpoint m_last_reported_checkpoint { 0 };
};

void LiveAudioSink::OutputThreadData::signal_while_locked()
{
    m_condition.broadcast();
}

void LiveAudioSink::OutputThreadData::clear_queue_while_locked()
{
    m_block_head = 0;
    m_block_count = 0;
}

void LiveAudioSink::OutputThreadData::report_status_while_locked(PipelineStatus status, PipelineCheckpoint checkpoint, u32 seek_id)
{
    if (status == m_last_reported_status && checkpoint == m_last_reported_checkpoint)
        return;
    m_last_reported_status = status;
    m_last_reported_checkpoint = checkpoint;
    m_main_thread_event_loop.deferred_invoke([self = NonnullRefPtr(*this), status, checkpoint, seek_id] {
        if (self->m_seek_id != seek_id)
            return;
        auto sink = self->m_sink.strong_ref();
        if (sink && sink->m_on_state_changed)
            sink->m_on_state_changed(status, checkpoint);
    });
}

bool LiveAudioSink::OutputThreadData::can_pull_while_locked() const
{
    if (m_input == nullptr || m_seek_id == 0)
        return false;
    if (m_input_seek_in_flight || m_input_is_suspended)
        return false;
    return !m_waiting_for_upstream_data && m_block_count < BLOCK_QUEUE_CAPACITY;
}

void LiveAudioSink::OutputThreadData::run()
{
    while (true) {
        RefPtr<AudioProducer> input;
        u32 seek_id = 0;
        {
            MutexLocker locker { m_mutex };
            while (true) {
                // The output wakes this thread for each buffer, so the end is reported soon after the last audio has
                // been heard.
                auto written_audio_has_been_heard = !m_written_audio_end.has_value() || m_pull_thread_time_reader.current_time() >= m_written_audio_end.value();
                if (m_end_of_input_checkpoint.has_value() && m_block_count == 0 && written_audio_has_been_heard)
                    report_status_while_locked(PipelineStatus::EndOfStream, m_end_of_input_checkpoint.value(), m_seek_id);
                if (m_should_exit || can_pull_while_locked())
                    break;
                m_condition.wait();
            }
            if (m_should_exit)
                return;
            input = m_input;
            seek_id = m_seek_id;
            // A wake from the input while it is peeked clears this, and then it is peeked again.
            m_waiting_for_upstream_data = true;
        }

        auto output = input->peek();
        AudioBlock block;
        if (output.status == PipelineStatus::HaveData) {
            block = *output.block;
            input->consume();
        }

        MutexLocker locker { m_mutex };
        if (m_seek_id != seek_id)
            continue;
        if (output.status == PipelineStatus::HaveData) {
            m_blocks[(m_block_head + m_block_count) % BLOCK_QUEUE_CAPACITY] = block;
            m_block_count++;
            m_waiting_for_upstream_data = false;
        } else if (output.status == PipelineStatus::Suspended) {
            // The input dropped what it was decoding, and only a seek gets it going again.
            clear_queue_while_locked();
            m_input_is_suspended = true;
        }
        if (output.status == PipelineStatus::EndOfStream) {
            m_end_of_input_checkpoint = output.checkpoint;
            continue;
        }
        m_end_of_input_checkpoint.clear();
        report_status_while_locked(output.status, output.checkpoint, seek_id);
    }
}

ReadonlySpan<float> LiveAudioSink::OutputThreadData::fill_output_buffer(Span<float> buffer, MonotonicTime buffer_starts_playing_at)
{
    MutexLocker locker { m_mutex };
    ScopeGuard signal_guard = [&] { signal_while_locked(); };

    auto now = MonotonicTime::now();
    auto time_state = m_time_reader.time_state(now);
    if (!m_sample_specification.is_valid() || !time_state.is_advancing) {
        m_next_frame_to_play.clear();
        return {};
    }

    auto sample_rate = m_sample_specification.sample_rate();
    auto channel_count = m_sample_specification.channel_count();
    // The clock advances in real time, so it is wherever it will be when this buffer is heard.
    auto due_frame = (time_state.time + (buffer_starts_playing_at - now)).to_time_units(1, sample_rate);
    auto drift = m_next_frame_to_play.value_or(due_frame) - due_frame;
    if (!m_next_frame_to_play.has_value() || abs(drift) > MAXIMUM_NUDGED_DRIFT.to_time_units(1, sample_rate))
        m_next_frame_to_play = due_frame;
    else if (drift > DRIFT_TOLERANCE.to_time_units(1, sample_rate))
        m_next_frame_to_play = m_next_frame_to_play.value() - 1;
    else if (drift < -DRIFT_TOLERANCE.to_time_units(1, sample_rate))
        m_next_frame_to_play = m_next_frame_to_play.value() + 1;

    auto& next_frame = m_next_frame_to_play.value();
    auto frame_count = buffer.size() / channel_count;
    size_t frames_written = 0;
    while (frames_written < frame_count) {
        auto output = buffer.slice(frames_written * channel_count, (frame_count - frames_written) * channel_count);
        if (m_block_count == 0) {
            output.fill(0.0f);
            next_frame += static_cast<i64>(frame_count - frames_written);
            break;
        }

        auto const& block = m_blocks[m_block_head];
        if (block.end_frame_index() <= next_frame || block.sample_specification() != m_sample_specification) {
            m_block_head = (m_block_head + 1) % BLOCK_QUEUE_CAPACITY;
            m_block_count--;
            continue;
        }

        if (next_frame < block.first_frame_index()) {
            auto silent_frames = min(static_cast<size_t>(block.first_frame_index() - next_frame), frame_count - frames_written);
            output.trim(silent_frames * channel_count).fill(0.0f);
            frames_written += silent_frames;
            next_frame += static_cast<i64>(silent_frames);
            continue;
        }

        auto offset_in_block = static_cast<size_t>(next_frame - block.first_frame_index());
        auto copied_frames = block.copy_to_interleaved(output, offset_in_block) / channel_count;
        frames_written += copied_frames;
        next_frame += static_cast<i64>(copied_frames);
        m_written_audio_end = AK::Duration::from_time_units(next_frame, 1, sample_rate);
        // A block that has all been written is let go of, so that the queue is empty once the last of it is.
        if (next_frame >= block.end_frame_index()) {
            m_block_head = (m_block_head + 1) % BLOCK_QUEUE_CAPACITY;
            m_block_count--;
        }
    }
    return buffer;
}

ErrorOr<NonnullRefPtr<LiveAudioSink>> LiveAudioSink::try_create(MediaTimeReader time_reader, PipelineStateChangeHandler on_state_changed, NonnullRefPtr<AudioOutputFactory> output_factory)
{
    auto output_thread_data = TRY(adopt_nonnull_ref_or_enomem(new (nothrow) OutputThreadData(time_reader)));
    auto sink = TRY(try_make_ref_counted<LiveAudioSink>(output_thread_data, move(time_reader), move(on_state_changed), move(output_factory)));
    output_thread_data->m_sink = sink->make_weak_ref();

    auto thread = TRY(Threading::Thread::try_create("Live Audio"sv, [output_thread_data]() -> intptr_t {
        output_thread_data->run();
        return 0;
    }));
    thread->start();
    thread->detach();
    return sink;
}

LiveAudioSink::LiveAudioSink(NonnullRefPtr<OutputThreadData> output_thread_data, MediaTimeReader time_reader, PipelineStateChangeHandler on_state_changed, NonnullRefPtr<AudioOutputFactory> output_factory)
    : m_on_state_changed(move(on_state_changed))
    , m_output_factory(move(output_factory))
    , m_output_thread_data(move(output_thread_data))
    , m_time_reader(move(time_reader))
{
}

LiveAudioSink::~LiveAudioSink()
{
    RefPtr<AudioProducer> input;
    // The stream's data callback keeps the output thread data alive, so the two would keep each other going.
    RefPtr<Audio::PlaybackStream> playback_stream;
    {
        MutexLocker locker { m_output_thread_data->m_mutex };
        input = move(m_output_thread_data->m_input);
        playback_stream = move(m_output_thread_data->m_playback_stream);
        m_output_thread_data->m_should_exit = true;
        m_output_thread_data->signal_while_locked();
    }
    if (input != nullptr)
        input->set_wake_handler(nullptr);
}

ErrorOr<void> LiveAudioSink::connect_input(NonnullRefPtr<AudioProducer> const& input)
{
    input->set_wake_handler([&output_thread_data = *m_output_thread_data] {
        MutexLocker locker { output_thread_data.m_mutex };
        output_thread_data.m_waiting_for_upstream_data = false;
        output_thread_data.signal_while_locked();
    });
    {
        MutexLocker locker { m_output_thread_data->m_mutex };
        VERIFY(m_output_thread_data->m_input == nullptr);
        m_output_thread_data->m_input = input;
    }
    if (m_output_thread_data->m_sample_specification.is_valid()) {
        if (auto result = input->set_output_sample_specification(m_output_thread_data->m_sample_specification); result.is_error()) {
            disconnect_input(input);
            return result.release_error();
        }
        reseek_input();
        input->start();
    }
    return {};
}

void LiveAudioSink::disconnect_input(NonnullRefPtr<AudioProducer> const& input)
{
    {
        MutexLocker locker { m_output_thread_data->m_mutex };
        auto& data = *m_output_thread_data;
        VERIFY(data.m_input == input);
        data.m_input = nullptr;
        data.clear_queue_while_locked();
        // What the input is giving now, or will report, is no longer wanted, and the next input is seeked first.
        data.m_seek_id = 0;
        data.m_input_seek_in_flight = false;
        data.m_waiting_for_upstream_data = false;
        data.m_input_is_suspended = false;
        data.m_end_of_input_checkpoint.clear();
        data.m_written_audio_end.clear();
    }
    input->set_wake_handler(nullptr);
}

void LiveAudioSink::start()
{
    if (m_started_creating_playback_stream)
        return;
    m_started_creating_playback_stream = true;

    auto data_callback = [output_thread_data = m_output_thread_data](Span<float> buffer, MonotonicTime buffer_starts_playing_at) -> ReadonlySpan<float> {
        return output_thread_data->fill_output_buffer(buffer, buffer_starts_playing_at);
    };
    auto promise = m_output_factory->open_output(Audio::OutputState::Suspended, static_cast<u32>(OUTPUT_LATENCY.to_milliseconds()), move(data_callback));
    promise->when_resolved([self = NonnullRefPtr(*this)](auto& stream) {
        auto sample_specification = stream->sample_specification();
        {
            MutexLocker locker { self->m_output_thread_data->m_mutex };
            self->m_output_thread_data->m_sample_specification = sample_specification;
            self->m_output_thread_data->m_playback_stream = stream;
        }
        stream->set_on_output_lost([weak_self = self->make_weak_ref()] {
            auto self = weak_self.strong_ref();
            if (!self)
                return;
            {
                MutexLocker locker { self->m_output_thread_data->m_mutex };
                self->m_output_thread_data->m_playback_stream = nullptr;
            }
            self->m_stream_is_playing = false;
            self->m_started_creating_playback_stream = false;
            self->start();
        });
        self->set_volume(self->m_volume);

        if (auto input = self->m_output_thread_data->m_input; input != nullptr) {
            if (auto result = input->set_output_sample_specification(sample_specification); result.is_error()) {
                if (self->on_audio_output_error)
                    self->on_audio_output_error(result.release_error());
                return;
            }
            self->reseek_input();
            input->start();
        }
        self->update_playback_stream_state();
    });
    promise->when_rejected([self = NonnullRefPtr(*this)](auto& error) {
        if (self->on_audio_output_error)
            self->on_audio_output_error(move(error));
    });
}

void LiveAudioSink::reseek_input()
{
    seek(m_time_reader.current_time());
}

void LiveAudioSink::seek(AK::Duration timestamp)
{
    RefPtr<AudioProducer> input;
    {
        MutexLocker locker { m_output_thread_data->m_mutex };
        auto& data = *m_output_thread_data;
        if (!data.m_sample_specification.is_valid())
            return;
        input = data.m_input;
        data.m_seek_id = ++data.m_last_seek_id;
        data.clear_queue_while_locked();
        data.m_next_frame_to_play.clear();
        data.m_waiting_for_upstream_data = false;
        data.m_input_is_suspended = false;
        data.m_end_of_input_checkpoint.clear();
        data.m_written_audio_end.clear();
        data.m_input_seek_in_flight = input != nullptr;
        data.m_last_reported_status = PipelineStatus::Pending;
    }
    if (input == nullptr)
        return;
    input->seek(timestamp);

    MutexLocker locker { m_output_thread_data->m_mutex };
    m_output_thread_data->m_input_seek_in_flight = false;
    m_output_thread_data->signal_while_locked();
}

void LiveAudioSink::clock_resumed()
{
    m_playing = true;
    bool input_is_suspended = false;
    {
        MutexLocker locker { m_output_thread_data->m_mutex };
        input_is_suspended = m_output_thread_data->m_input_is_suspended;
    }
    if (input_is_suspended)
        reseek_input();
    update_playback_stream_state();
}

void LiveAudioSink::clock_paused()
{
    m_playing = false;
    update_playback_stream_state();
    // The audio that the output was given is discarded, so none of it is waited for, and the output takes its place from
    // the clock again.
    MutexLocker locker { m_output_thread_data->m_mutex };
    m_output_thread_data->m_written_audio_end.clear();
    m_output_thread_data->m_next_frame_to_play.clear();
    m_output_thread_data->signal_while_locked();
}

AudioOutputDebugInfo LiveAudioSink::debug_info() const
{
    MutexLocker locker { m_output_thread_data->m_mutex };
    auto const& stream = m_output_thread_data->m_playback_stream;
    if (stream == nullptr)
        return {};
    return { MUST(String::from_utf8(stream->name())), stream->sample_specification(), {} };
}

void LiveAudioSink::update_playback_stream_state()
{
    auto stream = m_output_thread_data->m_playback_stream;
    if (stream == nullptr || m_playing == m_stream_is_playing)
        return;
    m_stream_is_playing = m_playing;
    if (m_playing) {
        stream->resume()->when_rejected([](auto&& error) {
            warnln("LiveAudioSink: Unable to resume the playback stream: {}", error.string_literal());
        });
        return;
    }
    stream->discard_buffer_and_suspend()->when_rejected([](auto&& error) {
        warnln("LiveAudioSink: Unable to suspend the playback stream: {}", error.string_literal());
    });
}

void LiveAudioSink::set_volume(double volume)
{
    m_volume = volume;
    if (auto stream = m_output_thread_data->m_playback_stream; stream != nullptr)
        stream->set_volume(volume)->when_rejected([](Error&&) { });
}

}
