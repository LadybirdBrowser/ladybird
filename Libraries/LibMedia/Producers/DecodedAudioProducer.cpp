/*
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Mutex.h>
#include <LibAudio/SampleSpecification.h>
#include <LibCore/EventLoop.h>
#include <LibMedia/Demuxer.h>
#include <LibMedia/FFmpeg/FFmpegAudioConverter.h>
#include <LibMedia/Sinks/AudioSink.h>
#include <LibMediaCodecs/AudioDecoderRegistry.h>
#include <LibMediaCodecs/CodecParameters.h>
#include <LibThreading/Thread.h>

#include "DecodedAudioProducer.h"

namespace Media {

DecoderErrorOr<NonnullRefPtr<DecodedAudioProducer>> DecodedAudioProducer::try_create(Core::EventLoop& main_thread_event_loop, NonnullRefPtr<Demuxer> const& demuxer, Track const& track, AK::Duration auto_suspend_idle_timeout)
{
    auto converter = DECODER_TRY_ALLOC(FFmpeg::FFmpegAudioConverter::try_create());
    return try_create_with_converter(main_thread_event_loop, demuxer, track, move(converter), auto_suspend_idle_timeout);
}

DecoderErrorOr<NonnullRefPtr<DecodedAudioProducer>> DecodedAudioProducer::try_create_with_converter(Core::EventLoop& main_thread_event_loop, NonnullRefPtr<Demuxer> const& demuxer, Track const& track, NonnullOwnPtr<Audio::AudioConverter>&& converter, AK::Duration auto_suspend_idle_timeout)
{
    TRY(demuxer->create_context_for_track(track));
    auto thread_data = DECODER_TRY_ALLOC(try_make_ref_counted<DecodedAudioProducer::ThreadData>(main_thread_event_loop, demuxer, track, auto_suspend_idle_timeout, move(converter)));
    auto producer = DECODER_TRY_ALLOC(try_make_ref_counted<DecodedAudioProducer>(thread_data));

    auto thread = DECODER_TRY_ALLOC(Threading::Thread::try_create("Audio Decoder"sv, [thread_data]() -> int {
        thread_data->register_decode_thread();
        thread_data->wait_for_start();
        while (!thread_data->should_thread_exit()) {
            if (thread_data->handle_auto_suspension())
                continue;
            thread_data->handle_seek();
            thread_data->push_data_and_decode_a_block();
        }
        thread_data->release_decoder();
        return 0;
    }));
    thread->start();
    thread->detach();

    return producer;
}

DecodedAudioProducer::DecodedAudioProducer(NonnullRefPtr<ThreadData> const& thread_data)
    : m_thread_data(thread_data)
{
}

DecodedAudioProducer::~DecodedAudioProducer()
{
    m_thread_data->set_read_unblocked_handler(nullptr);
    m_thread_data->exit();
}

void DecodedAudioProducer::set_error_handler(ErrorHandler&& handler)
{
    m_thread_data->set_error_handler(move(handler));
}

ErrorOr<void> DecodedAudioProducer::set_output_sample_specification(Audio::SampleSpecification sample_specification)
{
    return m_thread_data->set_output_sample_specification(sample_specification);
}

AudioProducerOutput DecodedAudioProducer::peek()
{
    return m_thread_data->peek();
}

void DecodedAudioProducer::consume()
{
    m_thread_data->consume();
}

void DecodedAudioProducer::set_wake_handler(PipelineWakeHandler handler)
{
    m_thread_data->set_wake_handler(move(handler));
}

void DecodedAudioProducer::set_read_unblocked_handler(Function<void()> handler)
{
    m_thread_data->set_read_unblocked_handler(move(handler));
}

void DecodedAudioProducer::set_checkpoint(PipelineCheckpoint checkpoint)
{
    m_thread_data->set_checkpoint(checkpoint);
}

void DecodedAudioProducer::start()
{
    m_thread_data->start();
}

void DecodedAudioProducer::set_reports_debug_info(bool reports)
{
    m_thread_data->set_reports_debug_info(reports);
}

AudioTrackDebugInfo DecodedAudioProducer::debug_info() const
{
    return m_thread_data->debug_info();
}

void DecodedAudioProducer::seek(AK::Duration timestamp)
{
    m_thread_data->seek(timestamp);
}

DecodedAudioProducer::ThreadData::ThreadData(Core::EventLoop& main_thread_event_loop, NonnullRefPtr<Demuxer> const& demuxer, Track const& track, AK::Duration auto_suspend_idle_timeout, NonnullOwnPtr<Audio::AudioConverter>&& converter)
    : m_main_thread_event_loop(main_thread_event_loop)
    , m_demuxer(demuxer)
    , m_track(track)
    , m_converter(move(converter))
    , m_auto_suspend_idle_timeout(auto_suspend_idle_timeout)
{
    set_read_unblocked_handler(nullptr);
}

void DecodedAudioProducer::ThreadData::set_read_unblocked_handler(Function<void()> on_read_unblocked)
{
    m_demuxer->set_read_blocked_change_handler_for_track(m_track, [this, on_read_unblocked = move(on_read_unblocked)](ReadBlocked blocked) {
        m_demuxer_read_is_blocked.store(blocked == ReadBlocked::Yes);
        if (blocked == ReadBlocked::No && on_read_unblocked)
            on_read_unblocked();
        dispatch_wake_later();
    });
}

void DecodedAudioProducer::ThreadData::set_checkpoint(PipelineCheckpoint checkpoint)
{
    m_checkpoint.store(checkpoint);
    dispatch_wake_later();
}

void DecodedAudioProducer::ThreadData::dispatch_wake_later()
{
    m_main_thread_event_loop.deferred_invoke([self = NonnullRefPtr(*this)] {
        auto locker = self->take_lock();
        self->dispatch_wake_if_needed_while_locked();
    });
}

DecodedAudioProducer::ThreadData::~ThreadData()
{
    m_demuxer->set_read_blocked_change_handler_for_track(m_track, nullptr);
}

void DecodedAudioProducer::ThreadData::set_error_handler(ErrorHandler&& handler)
{
    m_error_handler = move(handler);
}

ErrorOr<void> DecodedAudioProducer::ThreadData::set_output_sample_specification(Audio::SampleSpecification sample_specification)
{
    return m_converter.with_locked([&](auto& converter) {
        return converter->set_output_sample_specification(sample_specification);
    });
}

void DecodedAudioProducer::ThreadData::set_wake_handler(PipelineWakeHandler handler)
{
    m_wake_handler.set(move(handler));
}

void DecodedAudioProducer::ThreadData::dispatch_wake_if_needed_while_locked()
{
    if (!m_downstream_needs_wake)
        return;
    auto seek_id = m_seek_id.load();
    invoke_on_main_thread_while_locked([seek_id](auto& self) {
        if (self->m_seek_id != seek_id)
            return;
        self->m_wake_handler.dispatch();
    });
    m_downstream_needs_wake = false;
}

void DecodedAudioProducer::ThreadData::start()
{
    auto locker = take_lock();
    if (m_requested_state != RequestedState::None)
        return;
    m_requested_state = RequestedState::Running;
    m_last_consumer_activity = MonotonicTime::now();
    wake();
}

void DecodedAudioProducer::ThreadData::note_consumer_activity_while_locked() const
{
    m_last_consumer_activity = MonotonicTime::now();
    m_auto_suspend_requested = false;
}

DecodedAudioProducer::ThreadData::WaitResult DecodedAudioProducer::ThreadData::wait_for_queue_space_while_locked()
{
    if (m_requested_state != RequestedState::Running)
        return WaitResult::ExitDecodeLoop;
    if (m_auto_suspend_requested)
        return WaitResult::ExitDecodeLoop;
    if (m_queue.size() < m_queue_max_size)
        return WaitResult::ContinueDecoding;

    auto idle_at = m_last_consumer_activity + m_auto_suspend_idle_timeout;
    auto now = MonotonicTime::now();
    if (now < idle_at) {
        if (m_wait_condition.wait_for(idle_at - now))
            return WaitResult::ContinueDecoding;
        if (MonotonicTime::now() < idle_at)
            return WaitResult::ContinueDecoding;
    }

    m_auto_suspend_requested = true;
    return WaitResult::ExitDecodeLoop;
}

void DecodedAudioProducer::ThreadData::replace_decoder_once_drained(CodedFrame const& frame, Optional<CreatedAudioDecoder> replacement)
{
    m_frame_awaiting_decoder_replacement = frame;
    m_replacement_decoder = move(replacement);
    m_decoder->signal_end_of_stream();
}

DecoderErrorOr<void> DecodedAudioProducer::ThreadData::receive_into_decoder(CodedFrame const& frame)
{
    auto receive_result = m_decoder->receive_coded_data(frame);

    if (receive_result.is_error() && receive_result.error().category() == DecoderErrorCategory::NotImplemented) {
        record_decoder_fallback(receive_result.error());
        m_decoder_that_failed_due_to_missing_features = m_decoder_selection;
        replace_decoder_once_drained(frame);
        return {};
    }

    if (receive_result.is_error() && receive_result.error().category() == DecoderErrorCategory::EndOfStream) {
        dbgln("DecodedAudioProducer: Decoder refused a frame at {} after reaching EOS", frame.presentation_timestamp());
        return {};
    }

    return receive_result;
}

DecoderErrorOr<CreatedAudioDecoder> DecodedAudioProducer::ThreadData::create_decoder_for_frame(CodedFrame const& frame, AudioDecoderSelection after) const
{
    auto codec_initialization_data = frame.new_codec_configuration();
    if (!codec_initialization_data.has_value())
        return DecoderError::with_description(DecoderErrorCategory::Corrupted, "Coded frame starting a decode sequence carries no codec configuration"sv);
    return create_audio_decoder(m_codec, m_track.audio_data().sample_specification, *codec_initialization_data, after);
}

void DecodedAudioProducer::ThreadData::install_decoder(CreatedAudioDecoder created_decoder, CodedFrame const& frame)
{
    m_decoder = move(created_decoder.decoder);
    m_decoder_selection = created_decoder.selection;
    m_decoder_codec_id = frame.codec_id();
    // Reporting starts without going back for anything, so the decoder is named even while it isn't reported on.
    update_decoder_name_in_debug_info();
}

void DecodedAudioProducer::ThreadData::update_decoder_name_in_debug_info()
{
    auto decoder_name = m_decoder->name();
    auto locker = take_lock();
    m_decoding_debug_info.decoder_name = move(decoder_name);
}

void DecodedAudioProducer::ThreadData::record_decoder_fallback(DecoderError const& error)
{
    auto locker = take_lock();
    record_decoder_fallback_while_locked(error);
}

void DecodedAudioProducer::ThreadData::record_decoder_fallback_while_locked(DecoderError const& error)
{
    m_decoding_debug_info.record_fallback(m_decoder->name(), error);
}

void DecodedAudioProducer::ThreadData::note_decoded_sample_specification(Audio::SampleSpecification sample_specification)
{
    if (m_last_decoded_sample_specification == sample_specification)
        return;
    m_last_decoded_sample_specification = sample_specification;
    auto locker = take_lock();
    m_decoded_sample_specification_for_debug_info = sample_specification;
}

AudioTrackDebugInfo DecodedAudioProducer::ThreadData::debug_info() const
{
    auto locker = take_lock();
    return { m_track, m_decoding_debug_info, m_decoded_sample_specification_for_debug_info };
}

DecoderErrorOr<void> DecodedAudioProducer::ThreadData::receive_coded_frame(CodedFrame const& frame)
{
    VERIFY(!m_frame_awaiting_decoder_replacement.has_value());
    if (frame.new_codec_configuration().has_value()) {
        m_codec = parsed_codec_for_coded_frame(frame, m_track.parsed_codec());
        auto locker = take_lock();
        m_decoding_debug_info.codec = m_codec;
    }
    if (m_decoder == nullptr) [[unlikely]] {
        // A decoder that could not decode the stream is passed over for the next one.
        install_decoder(TRY(create_decoder_for_frame(frame, exchange(m_decoder_that_failed_due_to_missing_features, {}))), frame);
        return receive_into_decoder(frame);
    }

    auto codec_changed = m_decoder_codec_id != frame.codec_id();
    if (codec_changed && !frame.new_codec_configuration().has_value()) [[unlikely]] {
        replace_decoder_once_drained(frame);
        return {};
    }
    // A new codec or configuration may suit a higher-priority decoder than the one decoding now, so a decoder is
    // created from the top again, and replaces the current one only if it is a different decoder.
    if (frame.new_codec_configuration().has_value()) [[unlikely]] {
        auto replacement_or_error = create_decoder_for_frame(frame);
        if (replacement_or_error.is_error() && !codec_changed)
            return receive_into_decoder(frame);
        auto replacement = TRY(move(replacement_or_error));
        if (codec_changed || replacement.selection != m_decoder_selection) {
            replace_decoder_once_drained(frame, move(replacement));
            return {};
        }
    }
    return receive_into_decoder(frame);
}

DecoderErrorOr<bool> DecodedAudioProducer::ThreadData::replace_drained_decoder()
{
    if (!m_frame_awaiting_decoder_replacement.has_value())
        return false;
    auto frame = m_frame_awaiting_decoder_replacement.release_value();
    auto replacement = exchange(m_replacement_decoder, {});
    m_converter.with_locked([](auto& converter) { converter->flush(); });
    m_decoder.clear();
    if (!replacement.has_value()) {
        if (!frame.new_codec_configuration().has_value())
            return DecoderError::with_description(DecoderErrorCategory::NeedsResubmission, "The frame awaiting a new decoder carries no codec configuration"sv);
        replacement = TRY(create_decoder_for_frame(frame, exchange(m_decoder_that_failed_due_to_missing_features, {})));
    }
    install_decoder(replacement.release_value(), frame);
    TRY(receive_into_decoder(frame));
    return true;
}

void DecodedAudioProducer::ThreadData::wait_for_another_seek_or_exit(u32 seek_id)
{
    auto locker = take_lock();
    while (m_seek_id == seek_id && !should_thread_exit_while_locked())
        m_wait_condition.wait();
}

bool DecodedAudioProducer::ThreadData::check_if_seek_is_needed_or_allow_demuxer_reads(u32 seek_id)
{
    auto locker = take_lock();
    if (m_seek_id != seek_id || should_thread_exit_while_locked())
        return true;
    m_demuxer->reset_blocking_reads_aborted_for_track(m_track);
    return false;
}

void DecodedAudioProducer::ThreadData::release_decoder()
{
    VERIFY(m_decode_thread_id.is_current_thread());
    auto locker = take_lock();
    m_decoder.clear();
}

void DecodedAudioProducer::ThreadData::exit()
{
    auto locker = take_lock();
    m_requested_state = RequestedState::Exit;
    m_demuxer->set_blocking_reads_aborted_for_track(m_track);
    wake();
}

AudioProducerOutput DecodedAudioProducer::ThreadData::peek()
{
    auto locker = take_lock();
    VERIFY(!m_decode_thread_id.is_current_thread());
    note_consumer_activity_while_locked();
    auto output = peek_while_locked();
    m_downstream_needs_wake = is_waiting_for_data(output.status);
    return output;
}

AudioProducerOutput DecodedAudioProducer::ThreadData::peek_while_locked()
{
    // A read stops being reported as blocked before its unblocked handler sets a checkpoint, so the checkpoint is read
    // first.
    auto checkpoint = m_checkpoint.load();
    auto read_is_blocked = m_demuxer_read_is_blocked.load();
    if (m_last_processed_seek_id != m_seek_id)
        return { nullptr, read_is_blocked ? PipelineStatus::Blocked : PipelineStatus::Pending, checkpoint };
    if (!m_queue.is_empty())
        return { &m_queue.head().block, PipelineStatus::HaveData, checkpoint };
    if (m_current_halting_status == PipelineStatus::Pending && read_is_blocked)
        return { nullptr, PipelineStatus::Blocked, checkpoint };
    return { nullptr, m_current_halting_status, checkpoint };
}

void DecodedAudioProducer::ThreadData::consume()
{
    auto locker = take_lock();
    VERIFY(!m_decode_thread_id.is_current_thread());
    note_consumer_activity_while_locked();
    if (m_queue.is_empty())
        return;
    m_consumed_media_time_end = max(m_consumed_media_time_end, m_queue.head().block.media_time_end());
    m_queue.dequeue();
    wake();
}

void DecodedAudioProducer::ThreadData::enter_halting_state(PipelineStatus status, Optional<DecoderError> error)
{
    VERIFY(!error.has_value() || !is_stream_control_flow(error->category()));

    VERIFY(status == PipelineStatus::EndOfStream || status == PipelineStatus::Error);
    m_current_halting_status = status;
    if (status == PipelineStatus::Error)
        m_replacement_decoder.clear();
    dispatch_wake_if_needed_while_locked();
    if (error.has_value()) {
        invoke_on_main_thread_while_locked([error = error.release_value()](auto const& self) mutable {
            self->dispatch_error(move(error));
        });
    }
}

void DecodedAudioProducer::ThreadData::seek(AK::Duration timestamp)
{
    auto locker = take_lock();
    VERIFY(!m_decode_thread_id.is_current_thread());
    note_consumer_activity_while_locked();
    m_seek_id++;
    m_seek_timestamp = timestamp;
    m_downstream_needs_wake = true;
    m_demuxer->set_blocking_reads_aborted_for_track(m_track);
    // The aborted read reports that it stopped blocking only once the decode thread wakes.
    m_demuxer_read_is_blocked.store(false);
    wake();
}

void DecodedAudioProducer::ThreadData::register_decode_thread()
{
    auto locker = take_lock();
    VERIFY(!m_decode_thread_id.is_valid());
    m_decode_thread_id = AK::ThreadID::current();
}

void DecodedAudioProducer::ThreadData::wait_for_start()
{
    auto locker = take_lock();
    while (m_requested_state == RequestedState::None)
        m_wait_condition.wait();
}

bool DecodedAudioProducer::ThreadData::should_thread_exit_while_locked() const
{
    return m_requested_state == RequestedState::Exit;
}

bool DecodedAudioProducer::ThreadData::should_thread_exit() const
{
    auto locker = take_lock();
    return should_thread_exit_while_locked();
}

bool DecodedAudioProducer::ThreadData::handle_auto_suspension()
{
    VERIFY(m_decode_thread_id.is_current_thread());
    auto locker = take_lock();
    if (!m_auto_suspend_requested)
        return false;

    m_queue.clear();
    m_decoder.clear();
    m_frame_awaiting_decoder_replacement.clear();
    m_replacement_decoder.clear();
    m_decoding_debug_info = {};
    m_decoding_debug_info.is_suspended = true;
    m_last_decoded_sample_specification.clear();
    m_decoded_sample_specification_for_debug_info.clear();
    m_auto_suspend_requested = false;
    m_current_halting_status = PipelineStatus::Suspended;
    // The consumer's last peek predates the suspension, so wake it regardless of what it saw.
    m_downstream_needs_wake = true;
    dispatch_wake_if_needed_while_locked();

    while (true) {
        if (m_requested_state == RequestedState::Exit)
            return true;
        if (m_last_processed_seek_id != m_seek_id.load())
            break;
        m_wait_condition.wait();
    }
    m_current_halting_status = PipelineStatus::Pending;
    m_decoding_debug_info.is_suspended = false;

    return true;
}

template<typename Invokee>
void DecodedAudioProducer::ThreadData::invoke_on_main_thread_while_locked(Invokee invokee)
{
    if (m_requested_state == RequestedState::Exit)
        return;
    m_main_thread_event_loop.deferred_invoke([self = NonnullRefPtr(*this), invokee = move(invokee)] mutable {
        invokee(self);
    });
}

void DecodedAudioProducer::ThreadData::queue_block(AudioBlock const& block)
{
    // FIXME: Specify trailing samples in the demuxer, and drop them here or in the audio decoder implementation.

    VERIFY(!block.is_empty());
    m_queue.enqueue({ block });
    VERIFY(!m_queue.tail().block.is_empty());
    dispatch_wake_if_needed_while_locked();
}

void DecodedAudioProducer::ThreadData::dispatch_error(DecoderError&& error)
{
    if (m_error_handler)
        m_error_handler(move(error));
}

void DecodedAudioProducer::ThreadData::flush_decoder()
{
    if (m_decoder != nullptr)
        m_decoder->flush();
    m_converter.with_locked([](auto& converter) { converter->flush(); });
    m_last_output_frame = NumericLimits<i64>::min();
}

DecoderErrorOr<void> DecodedAudioProducer::ThreadData::retrieve_next_block(AudioBlock& block)
{
    VERIFY(m_decoder);

    while (true) {
        auto retrieve_result = m_converter.with_locked([&](auto& converter) { return converter->retrieve_block(block); });
        if (!retrieve_result.is_error()) {
            if (block.first_frame_index() < m_last_output_frame)
                block.set_first_frame_index(m_last_output_frame);
            m_last_output_frame = block.end_frame_index();
            return {};
        }
        if (retrieve_result.error().category() != DecoderErrorCategory::NeedsMoreInput)
            return retrieve_result.release_error();

        auto write_result = m_decoder->write_next_block(block);
        if (write_result.is_error()) {
            if (write_result.error().category() != DecoderErrorCategory::EndOfStream)
                return write_result.release_error();
            m_converter.with_locked([](auto& converter) { converter->signal_end_of_stream(); });
            continue;
        }

        note_decoded_sample_specification(block.sample_specification());
        if (m_reports_debug_info.load(MemoryOrder::memory_order_relaxed))
            update_decoder_name_in_debug_info();
        auto push_result = m_converter.with_locked([&](auto& converter) { return converter->push_block(block); });
        if (push_result.is_error())
            return DecoderError::format(DecoderErrorCategory::NotImplemented, "Sample specification conversion failed: {}", push_result.error().string_literal());
    }
}

void DecodedAudioProducer::ThreadData::resolve_seek(u32 seek_id)
{
    m_last_processed_seek_id = seek_id;
}

bool DecodedAudioProducer::ThreadData::seek_to_resubmit_if_decoder_lost_its_state(DecoderError const& error)
{
    if (error.category() != DecoderErrorCategory::NeedsResubmission)
        return false;

    auto locker = take_lock();
    seek_to_resubmit_while_locked();
    return true;
}

void DecodedAudioProducer::ThreadData::seek_to_resubmit_while_locked()
{
    m_seek_reason = SeekReason::DecoderResetNeeded;
    auto seek_is_pending = m_last_processed_seek_id != m_seek_id;
    m_seek_id++;
    // Interrupt the decode loop without hiding the held blocks from peek().
    if (!seek_is_pending)
        m_last_processed_seek_id = m_seek_id.load();
    m_downstream_needs_wake = true;
}

void DecodedAudioProducer::ThreadData::handle_seek()
{
    VERIFY(m_decode_thread_id.is_current_thread());

    auto seek_id = m_seek_id.load();
    auto seek_was_externally_requested = seek_id != m_last_processed_seek_id;
    auto seek_reason = m_seek_reason;
    if (!seek_was_externally_requested && seek_reason != SeekReason::DecoderResetNeeded)
        return;

    AK::Duration timestamp;
    AudioBlock last_block;

    auto resolve_handled_seek_while_locked = [&] {
        resolve_seek(seek_id);
        if (m_seek_id == seek_id)
            m_seek_reason = SeekReason::Normal;
    };

    auto handle_error = [&](DecoderError&& error) {
        auto locker = take_lock();
        enter_halting_state(PipelineStatus::Error, move(error));
        resolve_handled_seek_while_locked();
    };

    while (true) {
        {
            auto locker = take_lock();
            seek_id = m_seek_id;
            seek_was_externally_requested = seek_id != m_last_processed_seek_id;
            seek_reason = m_seek_reason;

            timestamp = m_seek_timestamp;
            if (should_thread_exit_while_locked())
                return;
            m_demuxer->reset_blocking_reads_aborted_for_track(m_track);

            if (seek_reason == SeekReason::DecoderResetNeeded && !seek_was_externally_requested) {
                timestamp = m_consumed_media_time_end;
                if (!m_queue.is_empty())
                    timestamp = m_queue.tail().block.media_time_end();
            } else {
                m_queue.clear();
                m_consumed_media_time_end = timestamp;
            }

            m_current_halting_status = PipelineStatus::Pending;
            // A seek makes the drain pointless, and the demuxer has already given us the frame and its configuration, so
            // start over with a new decoder and have the demuxer provide the configuration again.
            if (m_frame_awaiting_decoder_replacement.has_value()) {
                m_frame_awaiting_decoder_replacement.clear();
                m_replacement_decoder.clear();
                m_decoder.clear();
            }
            m_decoder_is_draining_before_unavailable_data = false;
        }

        // All of our audio codecs have independently decodable frames, so always moving the demuxer is cheap.
        auto seek_options = DemuxerSeekOptions::Force;
        if (m_decoder == nullptr)
            seek_options |= DemuxerSeekOptions::NeedCodecConfiguration;
        auto demuxer_seek_result_or_error = m_demuxer->seek_to_most_recent_keyframe(m_track, timestamp, seek_options);
        if (demuxer_seek_result_or_error.is_error() && demuxer_seek_result_or_error.error().category() != DecoderErrorCategory::EndOfStream) {
            if (demuxer_seek_result_or_error.error().category() == DecoderErrorCategory::PermanentlyUnavailable) {
                wait_for_another_seek_or_exit(seek_id);
                return;
            }
            if (demuxer_seek_result_or_error.error().category() == DecoderErrorCategory::Aborted)
                continue;
            handle_error(demuxer_seek_result_or_error.release_error());
            return;
        }

        flush_decoder();
        last_block.clear();

        auto new_seek_id = m_seek_id.load();

        while (new_seek_id == seek_id) {
            if (check_if_seek_is_needed_or_allow_demuxer_reads(seek_id))
                break;

            while (m_decoder != nullptr && new_seek_id == seek_id) {
                AudioBlock current_block;
                auto block_result = retrieve_next_block(current_block);
                if (block_result.is_error()) {
                    if (block_result.error().category() == DecoderErrorCategory::EndOfStream) {
                        if (m_decoder_is_draining_before_unavailable_data) {
                            wait_for_another_seek_or_exit(seek_id);
                            return;
                        }
                        auto error_or_decoder_was_replaced = replace_drained_decoder();
                        if (error_or_decoder_was_replaced.is_error()) {
                            if (seek_to_resubmit_if_decoder_lost_its_state(error_or_decoder_was_replaced.error())) {
                                new_seek_id = m_seek_id;
                                continue;
                            }
                            handle_error(error_or_decoder_was_replaced.release_error());
                            return;
                        }
                        if (error_or_decoder_was_replaced.value())
                            continue;

                        auto locker = take_lock();
                        resolve_handled_seek_while_locked();
                        if (!last_block.is_empty())
                            queue_block(last_block);
                        return;
                    }

                    if (block_result.error().category() == DecoderErrorCategory::NeedsMoreInput)
                        break;

                    if (seek_to_resubmit_if_decoder_lost_its_state(block_result.error())) {
                        new_seek_id = m_seek_id;
                        continue;
                    }
                    handle_error(block_result.release_error());
                    return;
                }

                if (current_block.contains_media_time(timestamp)) {
                    auto locker = take_lock();
                    resolve_handled_seek_while_locked();
                    queue_block(current_block);
                    return;
                }

                if (current_block.media_time_start() > timestamp) {
                    auto locker = take_lock();
                    resolve_handled_seek_while_locked();

                    if (!last_block.is_empty())
                        queue_block(last_block);

                    queue_block(current_block);
                    return;
                }

                last_block = current_block;

                new_seek_id = m_seek_id;
            }
            if (new_seek_id != seek_id)
                break;

            auto coded_frame_result = m_demuxer->get_next_sample_for_track(m_track);
            if (coded_frame_result.is_error()) {
                auto category = coded_frame_result.error().category();
                if (category == DecoderErrorCategory::EndOfStream) {
                    if (m_decoder == nullptr) {
                        auto locker = take_lock();
                        resolve_handled_seek_while_locked();
                        return;
                    }
                    m_decoder->signal_end_of_stream();
                } else if (category == DecoderErrorCategory::PermanentlyUnavailable) {
                    if (m_decoder == nullptr) {
                        wait_for_another_seek_or_exit(seek_id);
                        return;
                    }
                    m_decoder_is_draining_before_unavailable_data = true;
                    m_decoder->signal_end_of_stream();
                } else if (category != DecoderErrorCategory::Aborted) {
                    handle_error(coded_frame_result.release_error());
                    return;
                }
                continue;
            }

            auto coded_frame = coded_frame_result.release_value();
            auto decode_result = receive_coded_frame(coded_frame);
            if (decode_result.is_error()) {
                if (seek_to_resubmit_if_decoder_lost_its_state(decode_result.error())) {
                    new_seek_id = m_seek_id;
                    continue;
                }
                handle_error(decode_result.release_error());
                return;
            }

            new_seek_id = m_seek_id;
        }
    }
}

void DecodedAudioProducer::ThreadData::push_data_and_decode_a_block()
{
    VERIFY(m_decode_thread_id.is_current_thread());

    auto set_halting_status_and_wait_for_seek = [this](PipelineStatus status, Optional<DecoderError> error) {
        auto locker = take_lock();
        enter_halting_state(status, move(error));

        while (m_seek_id == m_last_processed_seek_id && !should_thread_exit_while_locked())
            m_wait_condition.wait();
    };

    // If a prior seek encountered a decoding error, stop here to ensure that the pipeline state stays Error.
    if (m_current_halting_status != PipelineStatus::Pending) {
        set_halting_status_and_wait_for_seek(m_current_halting_status, {});
        return;
    }

    if (check_if_seek_is_needed_or_allow_demuxer_reads(m_last_processed_seek_id))
        return;

    auto seek_is_pending = [&] {
        return m_seek_id.load(AK::MemoryOrder::memory_order_relaxed) != m_last_processed_seek_id;
    };

    while (m_decoder != nullptr) {
        if (seek_is_pending())
            return;

        auto queue_size = [&] {
            auto locker = take_lock();
            return m_queue.size();
        }();

        while (queue_size >= m_queue_max_size) {
            {
                auto locker = take_lock();
                if (seek_is_pending())
                    return;

                queue_size = m_queue.size();
                if (queue_size < m_queue_max_size)
                    continue;
                if (wait_for_queue_space_while_locked() == WaitResult::ExitDecodeLoop)
                    return;
                if (should_thread_exit_while_locked())
                    return;
                queue_size = m_queue.size();
            }
        }

        auto block = AudioBlock();
        auto block_result = retrieve_next_block(block);
        if (block_result.is_error()) {
            if (block_result.error().category() == DecoderErrorCategory::NeedsMoreInput)
                break;
            if (seek_to_resubmit_if_decoder_lost_its_state(block_result.error()))
                return;
            if (block_result.error().category() == DecoderErrorCategory::EndOfStream) {
                if (m_decoder_is_draining_before_unavailable_data) {
                    wait_for_another_seek_or_exit(m_last_processed_seek_id);
                    return;
                }
                auto replaced_result = replace_drained_decoder();
                if (replaced_result.is_error()) {
                    if (seek_to_resubmit_if_decoder_lost_its_state(replaced_result.error()))
                        return;
                    set_halting_status_and_wait_for_seek(PipelineStatus::Error, replaced_result.release_error());
                    return;
                }
                if (replaced_result.value())
                    continue;
                set_halting_status_and_wait_for_seek(PipelineStatus::EndOfStream, {});
                return;
            }
            set_halting_status_and_wait_for_seek(PipelineStatus::Error, block_result.release_error());
            return;
        }

        auto locker = take_lock();
        queue_block(block);
    }

    // A seek can resolve while the decoder drains for a replacement, so the frame awaiting the new decoder is still
    // pending. Only draining further gets it decoded.
    if (m_frame_awaiting_decoder_replacement.has_value())
        return;

    if (seek_is_pending())
        return;

    auto sample_result = m_demuxer->get_next_sample_for_track(m_track);
    if (sample_result.is_error()) {
        auto category = sample_result.error().category();
        if (category == DecoderErrorCategory::EndOfStream) {
            if (m_decoder == nullptr) {
                set_halting_status_and_wait_for_seek(PipelineStatus::EndOfStream, {});
                return;
            }
            m_decoder->signal_end_of_stream();
        } else if (category == DecoderErrorCategory::PermanentlyUnavailable) {
            if (m_decoder == nullptr) {
                wait_for_another_seek_or_exit(m_last_processed_seek_id);
                return;
            }
            m_decoder_is_draining_before_unavailable_data = true;
            m_decoder->signal_end_of_stream();
        } else if (category != DecoderErrorCategory::Aborted) {
            set_halting_status_and_wait_for_seek(PipelineStatus::Error, sample_result.release_error());
        }
        return;
    }

    auto coded_frame = sample_result.release_value();
    auto decode_result = receive_coded_frame(coded_frame);
    if (decode_result.is_error()) {
        if (seek_to_resubmit_if_decoder_lost_its_state(decode_result.error()))
            return;
        set_halting_status_and_wait_for_seek(PipelineStatus::Error, decode_result.release_error());
    }
}

}
