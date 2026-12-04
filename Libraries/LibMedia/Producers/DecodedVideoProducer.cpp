/*
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibMedia/Demuxer.h>
#include <LibMedia/PipelineStatus.h>
#include <LibMedia/Sinks/VideoSink.h>
#include <LibMediaCodecs/VideoDecoder.h>
#include <LibMediaCodecs/VideoDecoderRegistry.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibMediaCodecs/VideoSurface.h>
#include <LibThreading/Thread.h>

#include "DecodedVideoProducer.h"

namespace Media {

DecoderErrorOr<NonnullRefPtr<DecodedVideoProducer>> DecodedVideoProducer::try_create(Core::EventLoop& main_thread_event_loop, NonnullRefPtr<Demuxer> const& demuxer, Track const& track, AK::Duration auto_suspend_idle_timeout)
{
    TRY(demuxer->create_context_for_track(track));
    auto thread_data = DECODER_TRY_ALLOC(try_make_ref_counted<DecodedVideoProducer::ThreadData>(main_thread_event_loop, demuxer, track, auto_suspend_idle_timeout));
    auto producer = DECODER_TRY_ALLOC(try_make_ref_counted<DecodedVideoProducer>(thread_data));

    auto thread = DECODER_TRY_ALLOC(Threading::Thread::try_create("Video Decoder"sv, [thread_data]() -> int {
        thread_data->register_decode_thread();
        thread_data->wait_for_start();
        while (!thread_data->should_thread_exit()) {
            if (thread_data->handle_auto_suspension())
                continue;
            thread_data->handle_seek();
            thread_data->push_data_and_decode_some_frames();
        }
        thread_data->release_decoder();
        return 0;
    }));
    thread->start();
    thread->detach();

    return producer;
}

DecodedVideoProducer::DecodedVideoProducer(NonnullRefPtr<ThreadData> const& thread_state)
    : m_thread_data(thread_state)
{
}

DecodedVideoProducer::~DecodedVideoProducer()
{
    m_thread_data->set_read_unblocked_handler(nullptr);
    m_thread_data->exit();
}

void DecodedVideoProducer::set_error_handler(ErrorHandler&& handler)
{
    m_thread_data->set_error_handler(move(handler));
}

void DecodedVideoProducer::start()
{
    m_thread_data->start();
}

void DecodedVideoProducer::suspend()
{
    m_thread_data->suspend();
}

VideoProducerOutput DecodedVideoProducer::peek()
{
    return m_thread_data->peek();
}

void DecodedVideoProducer::consume()
{
    m_thread_data->consume();
}

void DecodedVideoProducer::set_wake_handler(PipelineWakeHandler handler)
{
    m_thread_data->set_wake_handler(move(handler));
}

void DecodedVideoProducer::set_read_unblocked_handler(Function<void()> handler)
{
    m_thread_data->set_read_unblocked_handler(move(handler));
}

void DecodedVideoProducer::set_checkpoint(PipelineCheckpoint checkpoint)
{
    m_thread_data->set_checkpoint(checkpoint);
}

VideoProducerOutput DecodedVideoProducer::ThreadData::peek()
{
    auto locker = take_lock();
    VERIFY(!m_decode_thread_id.is_current_thread());
    note_consumer_activity_while_locked();
    auto output = peek_while_locked();
    m_downstream_needs_wake = is_waiting_for_data(output.status);
    return output;
}

bool DecodedVideoProducer::ThreadData::read_is_blocked_while_locked() const
{
    return m_demuxer_read_is_blocked.load() && !m_decoder_has_decode_in_progress;
}

VideoProducerOutput DecodedVideoProducer::ThreadData::peek_while_locked()
{
    // A read stops being reported as blocked before its unblocked handler sets a checkpoint, so the checkpoint is read
    // first.
    auto checkpoint = m_checkpoint.load();
    if (m_suspension_request == SuspensionRequest::FromConsumer)
        return { nullptr, PipelineStatus::Suspended, checkpoint };
    auto read_is_blocked = read_is_blocked_while_locked();
    if (m_last_processed_seek_id != m_seek_id)
        return { nullptr, read_is_blocked ? PipelineStatus::Blocked : PipelineStatus::Pending, checkpoint };
    if (!m_queue.is_empty())
        return { m_queue.head().frame, PipelineStatus::HaveData, checkpoint };
    if (m_current_halting_status == PipelineStatus::Pending && read_is_blocked)
        return { nullptr, PipelineStatus::Blocked, checkpoint };
    return { nullptr, m_current_halting_status, checkpoint };
}

void DecodedVideoProducer::ThreadData::consume()
{
    // Hold the frame until after the mutex is unlocked, or our pool slot freed callback may reentrantly lock.
    RefPtr<VideoFrame> frame;

    auto locker = take_lock();
    VERIFY(!m_decode_thread_id.is_current_thread());
    note_consumer_activity_while_locked();
    if (m_queue.is_empty())
        return;
    frame = m_queue.dequeue().frame;
    wake();
}

void DecodedVideoProducer::ThreadData::enter_halting_state(PipelineStatus status, Optional<DecoderError> error)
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

void DecodedVideoProducer::ThreadData::set_wake_handler(PipelineWakeHandler handler)
{
    m_wake_handler.set(move(handler));
}

void DecodedVideoProducer::ThreadData::dispatch_wake_if_needed_while_locked()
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

void DecodedVideoProducer::set_reports_debug_info(bool reports)
{
    m_thread_data->set_reports_debug_info(reports);
}

VideoTrackDebugInfo DecodedVideoProducer::debug_info() const
{
    return m_thread_data->debug_info();
}

AK::Duration DecodedVideoProducer::select_fast_seek_target(AK::Duration timestamp, SeekMode mode)
{
    return m_thread_data->select_fast_seek_target(timestamp, mode);
}

void DecodedVideoProducer::seek(AK::Duration timestamp, InvalidateHeldData invalidate_held_data)
{
    m_thread_data->seek(timestamp, invalidate_held_data);
}

DecodedVideoProducer::ThreadData::ThreadData(Core::EventLoop& main_thread_event_loop, NonnullRefPtr<Demuxer> const& demuxer, Track const& track, AK::Duration auto_suspend_idle_timeout)
    : m_main_thread_event_loop(main_thread_event_loop)
    , m_demuxer(demuxer)
    , m_track(track)
    , m_auto_suspend_idle_timeout(auto_suspend_idle_timeout)
{
    set_read_unblocked_handler(nullptr);
}

void DecodedVideoProducer::ThreadData::set_read_unblocked_handler(Function<void()> on_read_unblocked)
{
    m_demuxer->set_read_blocked_change_handler_for_track(m_track, [this, on_read_unblocked = move(on_read_unblocked)](ReadBlocked blocked) {
        m_demuxer_read_is_blocked.store(blocked == ReadBlocked::Yes);
        if (blocked == ReadBlocked::No && on_read_unblocked)
            on_read_unblocked();
        dispatch_wake_later();
    });
}

void DecodedVideoProducer::ThreadData::set_checkpoint(PipelineCheckpoint checkpoint)
{
    m_checkpoint.store(checkpoint);
    dispatch_wake_later();
}

void DecodedVideoProducer::ThreadData::dispatch_wake_later()
{
    m_main_thread_event_loop.deferred_invoke([self = NonnullRefPtr(*this)] {
        auto locker = self->take_lock();
        self->dispatch_wake_if_needed_while_locked();
    });
}

void DecodedVideoProducer::ThreadData::replace_decoder_once_drained(CodedFrame const& frame, DecodeIntent intent, Optional<CreatedVideoDecoder> replacement)
{
    m_frame_awaiting_decoder_replacement = frame;
    m_intent_awaiting_decoder_replacement = intent;
    m_replacement_decoder = move(replacement);
    m_decoder->signal_end_of_stream();
}

DecoderErrorOr<void> DecodedVideoProducer::ThreadData::receive_into_decoder(CodedFrame const& frame, DecodeIntent intent)
{
    if (m_non_reference_frame_detector.frame_is_non_reference(frame) && intent == DecodeIntent::Reference)
        return {};

    auto receive_result = m_decoder->receive_coded_data(frame, intent);

    if (receive_result.is_error() && receive_result.error().category() == DecoderErrorCategory::NotImplemented) {
        record_decoder_fallback(receive_result.error());
        m_decoder_that_failed_due_to_missing_features = m_decoder_selection;
        replace_decoder_once_drained(frame, intent);
        return {};
    }

    if (receive_result.is_error() && receive_result.error().category() == DecoderErrorCategory::EndOfStream) {
        dbgln("DecodedVideoProducer: Decoder refused a frame at {} after reaching EOS", frame.presentation_timestamp());
        return {};
    }

    return receive_result;
}

DecoderErrorOr<CreatedVideoDecoder> DecodedVideoProducer::ThreadData::create_decoder_for_frame(CodedFrame const& frame, VideoDecoderSelection after) const
{
    auto codec_initialization_data = frame.new_codec_configuration();
    if (!codec_initialization_data.has_value())
        return DecoderError::with_description(DecoderErrorCategory::Corrupted, "Coded frame starting a decode sequence carries no codec configuration"sv);
    VideoStreamTraits traits { .has_alpha_coded_beside_pictures = has_flag(frame.flags(), FrameFlags::AlphaIsCodedBesidePictures) };
    return create_video_decoder(m_codec, *codec_initialization_data, after, traits);
}

void DecodedVideoProducer::ThreadData::install_decoder(CreatedVideoDecoder created_decoder, CodedFrame const& frame)
{
    m_decoder = move(created_decoder.decoder);
    m_decoder_selection = created_decoder.selection;
    // Only the decode thread waits for storage, so a release on the decode thread itself never needs a wake:
    // its next attempt to take output comes after this release in program order.
    m_decoder->set_storage_freed_callback([wait_state = m_wait_state, decode_thread_id = m_decode_thread_id] {
        if (decode_thread_id.is_current_thread())
            return;
        MutexLocker locker { wait_state->mutex };
        wait_state->frame_storage_was_freed = true;
        wait_state->condition.broadcast();
    });
    // A decode that finishes while the decode thread reads coded data is handled as soon as the read returns, either
    // to take its output or to report that the read has become blocked when output runs out.
    m_decoder->set_decode_completed_callback([wait_state = m_wait_state, demuxer = m_demuxer, track = m_track](DecodeCompletion) {
        if (wait_state->output_should_interrupt_demuxer_reads.load(MemoryOrder::memory_order_relaxed))
            demuxer->set_blocking_reads_aborted_for_track(track);
    });
    m_decoder_codec_id = frame.codec_id();
    m_decoder_was_created_for_alpha_coded_beside_pictures = has_flag(frame.flags(), FrameFlags::AlphaIsCodedBesidePictures);
    update_decoder_name_in_debug_info();
}

void DecodedVideoProducer::ThreadData::update_decoder_name_in_debug_info()
{
    auto decoder_name = m_decoder->name();
    auto locker = take_lock();
    m_decoding_debug_info.decoder_name = move(decoder_name);
}

void DecodedVideoProducer::ThreadData::record_decoder_fallback(DecoderError const& error)
{
    auto locker = take_lock();
    record_decoder_fallback_while_locked(error);
}

void DecodedVideoProducer::ThreadData::record_decoder_fallback_while_locked(DecoderError const& error)
{
    m_decoding_debug_info.record_fallback(m_decoder->name(), error);
}

void DecodedVideoProducer::ThreadData::set_reports_debug_info(bool reports)
{
    if (m_reports_debug_info.exchange(reports) == reports || !reports)
        return;

    // A producer that hasn't started, or that has suspended itself, reads its configuration from a keyframe when it next
    // decodes. One that is decoding has already passed the headers that describe what it decodes, so it goes back to read them.
    auto locker = take_lock();
    if (m_requested_state != RequestedState::Running || m_suspension_request != SuspensionRequest::None)
        return;
    if (m_current_halting_status == PipelineStatus::Error)
        return;
    m_codec_configuration_needed_for_debug_info = true;
    seek_to_resubmit_while_locked();
    m_demuxer->set_blocking_reads_aborted_for_track(m_track);
    wake();
}

void DecodedVideoProducer::ThreadData::update_codec_in_debug_info(CodedFrame const& frame)
{
    VERIFY(m_decode_thread_id.is_current_thread());
    if (!m_reports_debug_info.load(MemoryOrder::memory_order_relaxed))
        return;

    auto changed = false;
    if (m_format_tracker == nullptr || m_format_tracker->codec_id() != frame.codec_id()) {
        auto configured_codec = m_codec.codec_id() == frame.codec_id() ? m_codec : ParsedCodec { frame.codec_id() };
        auto tracker = Codecs::StreamFormatTracker::create(configured_codec, {});
        if (tracker.is_error())
            return;
        m_format_tracker = tracker.release_value();
        changed = true;
    }
    // A frame the tracker cannot read says nothing new about the stream.
    if (auto applied = m_format_tracker->apply_coded_frame(frame); !applied.is_error() && applied.value())
        changed = true;
    if (!changed)
        return;

    auto locker = take_lock();
    m_decoding_debug_info.codec = m_format_tracker->parsed_codec();
}

VideoTrackDebugInfo DecodedVideoProducer::ThreadData::debug_info() const
{
    auto locker = take_lock();
    return { m_track, m_decoding_debug_info, m_last_frame_debug_info };
}

void DecodedVideoProducer::ThreadData::wait_for_another_seek_or_exit(u32 seek_id)
{
    auto locker = take_lock();
    while (m_seek_id == seek_id && !should_break_out_of_loop_while_locked())
        m_wait_state->condition.wait();
}

bool DecodedVideoProducer::ThreadData::check_if_seek_is_needed_or_allow_demuxer_reads(u32 seek_id)
{
    auto locker = take_lock();
    if (m_seek_id != seek_id || should_break_out_of_loop_while_locked())
        return true;
    m_demuxer->reset_blocking_reads_aborted_for_track(m_track);
    m_wait_state->output_should_interrupt_demuxer_reads.store(true, MemoryOrder::memory_order_relaxed);
    return false;
}

void DecodedVideoProducer::ThreadData::note_whether_decoder_has_decode_in_progress()
{
    VERIFY(m_decode_thread_id.is_current_thread());
    auto locker = take_lock();
    m_decoder_has_decode_in_progress = m_decoder != nullptr && m_decoder->has_any_decode_in_progress();
}

DecoderErrorOr<void> DecodedVideoProducer::ThreadData::receive_coded_frame(CodedFrame const& frame, DecodeIntent intent)
{
    VERIFY(!m_frame_awaiting_decoder_replacement.has_value());
    if (frame.new_codec_configuration().has_value())
        m_codec = parsed_codec_for_coded_frame(frame, m_track.parsed_codec());
    update_codec_in_debug_info(frame);
    // A stream that gains or loses alpha coded beside its pictures needs another decoder, as one of another codec does.
    auto stream_kind_changed = m_decoder_codec_id != frame.codec_id()
        || m_decoder_was_created_for_alpha_coded_beside_pictures != has_flag(frame.flags(), FrameFlags::AlphaIsCodedBesidePictures);
    if (m_decoder == nullptr) [[unlikely]] {
        // A decoder that could not decode the stream is passed over for the next one. A stream of another kind is
        // offered every decoder again.
        auto decoder_to_pass_over = exchange(m_decoder_that_failed_due_to_missing_features, {});
        if (stream_kind_changed)
            decoder_to_pass_over = {};
        install_decoder(TRY(create_decoder_for_frame(frame, decoder_to_pass_over)), frame);
        return receive_into_decoder(frame, intent);
    }

    if (stream_kind_changed && !frame.new_codec_configuration().has_value()) [[unlikely]] {
        replace_decoder_once_drained(frame, intent);
        return {};
    }
    // A new kind of stream or configuration may suit a higher-priority decoder than the one decoding now, so a decoder is
    // created from the top again, and replaces the current one only if it is a different decoder.
    if (frame.new_codec_configuration().has_value()) [[unlikely]] {
        auto replacement_or_error = create_decoder_for_frame(frame);
        if (replacement_or_error.is_error() && !stream_kind_changed)
            return receive_into_decoder(frame, intent);
        auto replacement = TRY(move(replacement_or_error));
        if (stream_kind_changed || replacement.selection != m_decoder_selection) {
            replace_decoder_once_drained(frame, intent, move(replacement));
            return {};
        }
    }
    return receive_into_decoder(frame, intent);
}

DecoderErrorOr<bool> DecodedVideoProducer::ThreadData::replace_drained_decoder()
{
    if (!m_frame_awaiting_decoder_replacement.has_value())
        return false;
    auto frame = m_frame_awaiting_decoder_replacement.release_value();
    auto intent = m_intent_awaiting_decoder_replacement;
    auto replacement = exchange(m_replacement_decoder, {});
    m_decoder.clear();
    if (!replacement.has_value()) {
        if (!frame.new_codec_configuration().has_value())
            return DecoderError::with_description(DecoderErrorCategory::NeedsResubmission, "The frame awaiting a new decoder carries no codec configuration"sv);
        replacement = TRY(create_decoder_for_frame(frame, exchange(m_decoder_that_failed_due_to_missing_features, {})));
    }
    install_decoder(replacement.release_value(), frame);
    TRY(receive_into_decoder(frame, intent));
    return true;
}

void DecodedVideoProducer::ThreadData::release_decoder()
{
    VERIFY(m_decode_thread_id.is_current_thread());
    auto locker = take_lock();
    m_decoder.clear();
}

DecodedVideoProducer::ThreadData::~ThreadData()
{
    m_demuxer->set_read_blocked_change_handler_for_track(m_track, nullptr);
}

void DecodedVideoProducer::ThreadData::set_error_handler(ErrorHandler&& handler)
{
    m_error_handler = move(handler);
}

void DecodedVideoProducer::ThreadData::start()
{
    auto locker = take_lock();
    if (m_requested_state != RequestedState::None)
        return;
    m_requested_state = RequestedState::Running;
    m_last_consumer_activity = MonotonicTime::now();
    wake();
}

void DecodedVideoProducer::ThreadData::suspend()
{
    auto locker = take_lock();
    VERIFY(!m_decode_thread_id.is_current_thread());
    if (m_requested_state == RequestedState::Exit)
        return;
    if (m_requested_state == RequestedState::None) {
        m_requested_state = RequestedState::Running;
        m_last_consumer_activity = MonotonicTime::now();
    }
    m_suspension_request = SuspensionRequest::FromConsumer;
    m_demuxer->set_blocking_reads_aborted_for_track(m_track);
    m_demuxer_read_is_blocked.store(false);
    m_downstream_needs_wake = true;
    dispatch_wake_if_needed_while_locked();
    wake();
}

void DecodedVideoProducer::ThreadData::exit()
{
    auto locker = take_lock();
    m_requested_state = RequestedState::Exit;
    m_demuxer->set_blocking_reads_aborted_for_track(m_track);
    wake();
}

void DecodedVideoProducer::ThreadData::note_consumer_activity_while_locked() const
{
    m_last_consumer_activity = MonotonicTime::now();
    if (m_suspension_request == SuspensionRequest::Automatic)
        m_suspension_request = SuspensionRequest::None;
}

DecodedVideoProducer::ThreadData::WaitResult DecodedVideoProducer::ThreadData::wait_for_frame_storage_while_locked()
{
    if (m_requested_state != RequestedState::Running || m_suspension_request != SuspensionRequest::None)
        return WaitResult::ExitDecodeLoop;

    auto idle_at = m_last_consumer_activity + m_auto_suspend_idle_timeout;
    auto now = MonotonicTime::now();
    if (now < idle_at) {
        if (m_wait_state->condition.wait_for(idle_at - now))
            return WaitResult::ContinueDecoding;
        if (MonotonicTime::now() < idle_at)
            return WaitResult::ContinueDecoding;
    }

    if (m_suspension_request == SuspensionRequest::None)
        m_suspension_request = SuspensionRequest::Automatic;
    return WaitResult::ExitDecodeLoop;
}

DecodedVideoProducer::FrameQueue& DecodedVideoProducer::ThreadData::queue()
{
    return m_queue;
}

void DecodedVideoProducer::ThreadData::seek(AK::Duration timestamp, InvalidateHeldData invalidate_held_data)
{
    auto locker = take_lock();
    VERIFY(!m_decode_thread_id.is_current_thread());
    note_consumer_activity_while_locked();
    m_suspension_request = SuspensionRequest::None;
    m_downstream_needs_wake = true;

    auto seek_behavior = m_seek_reason.load(MemoryOrder::memory_order_relaxed);

    if (invalidate_held_data == InvalidateHeldData::Yes) {
        seek_behavior = SeekReason::DataInvalidated;
        m_seek_reason.store(seek_behavior, MemoryOrder::memory_order_relaxed);
    }

    if (seek_behavior != SeekReason::DataInvalidated && is_within_available_range_while_locked(timestamp)) {
        re_emit_last_frame_if_at_end_of_stream_while_locked();
        if (m_last_processed_seek_id != m_seek_id)
            resolve_seek(m_seek_id.load());
        dispatch_wake_if_needed_while_locked();
        return;
    }

    m_seek_id++;
    m_seek_timestamp = timestamp;
    m_demuxer->set_blocking_reads_aborted_for_track(m_track);
    // The aborted read reports that it stopped blocking only once the decode thread wakes.
    m_demuxer_read_is_blocked.store(false);
    wake();
}

AK::Duration DecodedVideoProducer::ThreadData::select_fast_seek_target(AK::Duration target, SeekMode mode) const
{
    return m_demuxer->select_fast_seek_target_for_track(m_track, target, mode);
}

void DecodedVideoProducer::ThreadData::register_decode_thread()
{
    VERIFY(!m_decode_thread_id.is_valid());
    m_decode_thread_id = AK::ThreadID::current();
}

void DecodedVideoProducer::ThreadData::wait_for_start()
{
    auto locker = take_lock();
    while (m_requested_state == RequestedState::None)
        m_wait_state->condition.wait();
}

bool DecodedVideoProducer::ThreadData::should_break_out_of_loop_while_locked() const
{
    return m_requested_state == RequestedState::Exit || m_suspension_request == SuspensionRequest::FromConsumer;
}

bool DecodedVideoProducer::ThreadData::should_thread_exit() const
{
    auto locker = take_lock();
    return m_requested_state == RequestedState::Exit;
}

template<typename Invokee>
void DecodedVideoProducer::ThreadData::invoke_on_main_thread_while_locked(Invokee invokee)
{
    if (m_requested_state == RequestedState::Exit)
        return;
    m_main_thread_event_loop.deferred_invoke([self = NonnullRefPtr(*this), invokee = move(invokee)] mutable {
        invokee(self);
    });
}

bool DecodedVideoProducer::ThreadData::handle_auto_suspension()
{
    VERIFY(m_decode_thread_id.is_current_thread());
    auto locker = take_lock();
    if (m_suspension_request == SuspensionRequest::None)
        return false;
    m_queue.clear();
    m_last_queued_frame = nullptr;
    m_decoder.clear();
    m_frame_awaiting_decoder_replacement.clear();
    m_replacement_decoder.clear();
    m_format_tracker.clear();
    m_decoding_debug_info = {};
    m_decoding_debug_info.is_suspended = true;
    m_last_frame_debug_info.clear();
    // A seek requested before the consumer suspended us is one that no consumer waits for anymore.
    if (exchange(m_suspension_request, SuspensionRequest::None) == SuspensionRequest::FromConsumer)
        resolve_seek(m_seek_id);
    m_current_halting_status = PipelineStatus::Suspended;
    // The consumer's last peek predates the suspension, so wake it regardless of what it saw.
    m_downstream_needs_wake = true;
    dispatch_wake_if_needed_while_locked();

    while (true) {
        if (m_requested_state == RequestedState::Exit)
            return true;
        if (m_last_processed_seek_id != m_seek_id)
            break;
        m_wait_state->condition.wait();
    }
    m_current_halting_status = PipelineStatus::Pending;
    m_decoding_debug_info.is_suspended = false;

    return true;
}

static VideoFrameDebugInfo debug_info_of_frame(VideoFrame const& frame)
{
    VideoFrameDebugInfo info;
    info.metadata = VideoFrameMetadata::for_frame(frame);
    if (auto surface = frame.surface(); surface != nullptr)
        info.surface_format = surface->describe_format();
    return info;
}

void DecodedVideoProducer::ThreadData::queue_frame(NonnullRefPtr<VideoFrame> const& frame)
{
    m_queue.enqueue({ frame });
    m_last_queued_frame = frame;
    if (m_reports_debug_info.load(MemoryOrder::memory_order_relaxed))
        m_last_frame_debug_info = debug_info_of_frame(frame);
    dispatch_wake_if_needed_while_locked();
}

void DecodedVideoProducer::ThreadData::dispatch_error(DecoderError&& error)
{
    if (m_error_handler)
        m_error_handler(move(error));
}

bool DecodedVideoProducer::ThreadData::is_within_available_range_while_locked(AK::Duration timestamp) const
{
    auto is_at_end_of_stream = m_current_halting_status == PipelineStatus::EndOfStream;
    if (m_queue.is_empty())
        return is_at_end_of_stream && m_last_queued_frame != nullptr && timestamp >= m_last_queued_frame->timestamp();
    if (timestamp < m_queue.head().frame->timestamp())
        return false;
    return is_at_end_of_stream || timestamp < m_queue.tail().frame->end();
}

void DecodedVideoProducer::ThreadData::re_emit_last_frame_if_at_end_of_stream_while_locked()
{
    if (m_current_halting_status != PipelineStatus::EndOfStream || !m_queue.is_empty() || m_last_queued_frame == nullptr)
        return;
    queue_frame(*m_last_queued_frame);
}

void DecodedVideoProducer::ThreadData::note_frame_passed_by_decoder(AK::Duration timestamp, AK::Duration earliest_target_reachable_without_moving_demuxer)
{
    VERIFY(m_decode_thread_id.is_current_thread());
    if (m_latest_frame_passed_by_decoder.has_value() && timestamp < m_latest_frame_passed_by_decoder->timestamp)
        return;
    m_latest_frame_passed_by_decoder = FramePassedByDecoder { timestamp, earliest_target_reachable_without_moving_demuxer };
}

bool DecodedVideoProducer::ThreadData::decoder_has_passed_a_frame_needed_for(AK::Duration target) const
{
    VERIFY(m_decode_thread_id.is_current_thread());
    if (!m_latest_frame_passed_by_decoder.has_value())
        return false;
    return target < m_latest_frame_passed_by_decoder->earliest_target_reachable_without_moving_demuxer;
}

void DecodedVideoProducer::ThreadData::resolve_seek(u32 seek_id)
{
    m_last_processed_seek_id = seek_id;
}

bool DecodedVideoProducer::ThreadData::seek_to_resubmit_if_decoder_lost_its_state(DecoderError const& error)
{
    if (error.category() != DecoderErrorCategory::NeedsResubmission)
        return false;

    auto locker = take_lock();
    seek_to_resubmit_while_locked();
    return true;
}

bool DecodedVideoProducer::ThreadData::seek_to_replace_decoder_if_it_cannot_decode_the_stream(DecoderError const& error)
{
    if (error.category() != DecoderErrorCategory::NotImplemented)
        return false;

    auto locker = take_lock();
    record_decoder_fallback_while_locked(error);
    m_decoder_that_failed_due_to_missing_features = m_decoder_selection;
    m_decoder.clear();
    seek_to_resubmit_while_locked();
    return true;
}

void DecodedVideoProducer::ThreadData::seek_to_resubmit_while_locked()
{
    if (m_seek_reason.load(MemoryOrder::memory_order_relaxed) == SeekReason::Normal)
        m_seek_reason.store(SeekReason::DecoderResetNeeded, MemoryOrder::memory_order_relaxed);
    auto seek_is_pending = m_last_processed_seek_id != m_seek_id;
    m_seek_id++;
    // Interrupt the decode loop without hiding the held frames from peek().
    if (!seek_is_pending)
        m_last_processed_seek_id = m_seek_id.load();
    m_downstream_needs_wake = true;
}

void DecodedVideoProducer::ThreadData::handle_seek()
{
    VERIFY(m_decode_thread_id.is_current_thread());

    auto seek_id = m_seek_id.load(MemoryOrder::memory_order_relaxed);
    auto seek_was_externally_requested = seek_id != m_last_processed_seek_id.load(MemoryOrder::memory_order_relaxed);
    auto seek_reason = m_seek_reason.load(MemoryOrder::memory_order_relaxed);
    if (!seek_was_externally_requested && seek_reason != SeekReason::DecoderResetNeeded)
        return;

    AK::Duration timestamp;
    RefPtr<VideoFrame> last_frame;

    auto resolve_handled_seek_while_locked = [&] {
        resolve_seek(seek_id);
        if (m_seek_id == seek_id)
            m_seek_reason.store(SeekReason::Normal, MemoryOrder::memory_order_relaxed);
    };

    auto handle_error = [&](DecoderError&& error) {
        auto locker = take_lock();
        m_decoder_needs_keyframe_next_seek = true;
        enter_halting_state(PipelineStatus::Error, move(error));
        resolve_handled_seek_while_locked();
    };

    auto has_clamped_target = false;
    auto codec_configuration_needed_for_debug_info = false;
    while (true) {
        auto decoder_has_passed_the_target = false;
        {
            auto locker = take_lock();
            seek_id = m_seek_id.load(MemoryOrder::memory_order_relaxed);
            seek_was_externally_requested = seek_id != m_last_processed_seek_id;
            seek_reason = m_seek_reason.load(MemoryOrder::memory_order_relaxed);

            timestamp = m_seek_timestamp;
            if (should_break_out_of_loop_while_locked())
                return;
            m_demuxer->reset_blocking_reads_aborted_for_track(m_track);
            m_wait_state->output_should_interrupt_demuxer_reads.store(false, MemoryOrder::memory_order_relaxed);
            // Whatever the decoder is still decoding precedes the seek, so it doesn't keep the seek from blocking.
            m_decoder_has_decode_in_progress = false;

            if (seek_reason == SeekReason::Normal) {
                if (is_within_available_range_while_locked(timestamp)) {
                    re_emit_last_frame_if_at_end_of_stream_while_locked();
                    resolve_handled_seek_while_locked();
                    dispatch_wake_if_needed_while_locked();
                    return;
                }
            } else {
                m_decoder_needs_keyframe_next_seek = true;
            }

            if (seek_reason == SeekReason::DecoderResetNeeded && !seek_was_externally_requested && !has_clamped_target) {
                if (m_last_queued_frame != nullptr)
                    timestamp = m_last_queued_frame->end();
            } else {
                decoder_has_passed_the_target = decoder_has_passed_a_frame_needed_for(timestamp);
                // If the demuxer keeps its position, the decoder won't output this frame again.
                if (!m_decoder_needs_keyframe_next_seek && m_last_queued_frame != nullptr && m_last_queued_frame->timestamp() <= timestamp)
                    last_frame = m_last_queued_frame;

                m_queue.clear();
                m_last_queued_frame = nullptr;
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
            if (m_decoder != nullptr)
                m_decoder_that_failed_due_to_missing_features = {};
            codec_configuration_needed_for_debug_info |= exchange(m_codec_configuration_needed_for_debug_info, false);
            // Catching up keeps the held frames, so the latest of them is described instead of one decoded again.
            if (codec_configuration_needed_for_debug_info && m_last_queued_frame != nullptr)
                m_last_frame_debug_info = debug_info_of_frame(*m_last_queued_frame);
        }
        if (codec_configuration_needed_for_debug_info && m_decoder != nullptr)
            update_decoder_name_in_debug_info();

        auto seek_options = DemuxerSeekOptions::None;
        if (m_decoder == nullptr || codec_configuration_needed_for_debug_info)
            seek_options |= DemuxerSeekOptions::NeedCodecConfiguration | DemuxerSeekOptions::Force;
        // The stream's format is followed again from its configuration, since frames went unread while not reporting.
        if (codec_configuration_needed_for_debug_info)
            m_format_tracker.clear();
        if (m_decoder_needs_keyframe_next_seek || decoder_has_passed_the_target)
            seek_options |= DemuxerSeekOptions::Force;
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

        codec_configuration_needed_for_debug_info = false;
        m_decoder_needs_keyframe_next_seek = false;

        auto demuxer_seek_result = demuxer_seek_result_or_error.value_or(DemuxerSeekResult::MovedPosition);

        if (demuxer_seek_result == DemuxerSeekResult::MovedPosition) {
            if (m_decoder != nullptr)
                m_decoder->flush();
            m_latest_frame_passed_by_decoder.clear();
            last_frame.clear();
        }

        auto new_seek_id = m_seek_id.load();
        auto decoding_for_output = false;
        auto greatest_coded_timestamp = AK::Duration::zero();

        while (new_seek_id == seek_id) {
            if (check_if_seek_is_needed_or_allow_demuxer_reads(seek_id))
                break;

            while (m_decoder != nullptr && new_seek_id == seek_id) {
                auto frame_result = m_decoder->take_next_output(m_track.video_data().color_metadata, timestamp);
                if (frame_result.is_error()) {
                    if (frame_result.error().category() == DecoderErrorCategory::EndOfStream) {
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

                        // If we've reached EOS without producing any output, restart the seek targeting the last frame
                        // we saw to produce just that last frame.
                        if (!has_clamped_target && !decoding_for_output && greatest_coded_timestamp > AK::Duration::zero()) {
                            auto locker = take_lock();
                            if (m_seek_id == seek_id) {
                                has_clamped_target = true;
                                m_seek_timestamp = greatest_coded_timestamp;
                                m_seek_id++;
                                m_decoder_needs_keyframe_next_seek = true;
                                new_seek_id = m_seek_id;
                                break;
                            }
                        }

                        auto locker = take_lock();
                        resolve_handled_seek_while_locked();
                        if (last_frame != nullptr)
                            queue_frame(last_frame.release_nonnull());
                        return;
                    }

                    if (frame_result.error().category() == DecoderErrorCategory::NeedsMoreInput)
                        break;

                    if (frame_result.error().category() == DecoderErrorCategory::TryAgain) {
                        auto locker = take_lock();
                        if (should_break_out_of_loop_while_locked())
                            return;
                        if (m_seek_id != seek_id) {
                            new_seek_id = m_seek_id;
                            continue;
                        }
                        if (!m_wait_state->frame_storage_was_freed)
                            m_wait_state->condition.wait();
                        m_wait_state->frame_storage_was_freed = false;
                        continue;
                    }

                    if (seek_to_resubmit_if_decoder_lost_its_state(frame_result.error())) {
                        new_seek_id = m_seek_id;
                        continue;
                    }
                    if (seek_to_replace_decoder_if_it_cannot_decode_the_stream(frame_result.error())) {
                        new_seek_id = m_seek_id;
                        continue;
                    }
                    handle_error(frame_result.release_error());
                    return;
                }

                auto current_frame = frame_result.release_value();
                note_frame_passed_by_decoder(current_frame->timestamp(), current_frame->timestamp());
                if (m_reports_debug_info.load(MemoryOrder::memory_order_relaxed))
                    update_decoder_name_in_debug_info();

                if (current_frame->contains_timestamp(timestamp)) {
                    auto locker = take_lock();
                    resolve_handled_seek_while_locked();
                    queue_frame(current_frame);
                    return;
                }

                if (current_frame->timestamp() > timestamp) {
                    auto locker = take_lock();
                    resolve_handled_seek_while_locked();

                    if (last_frame != nullptr)
                        queue_frame(last_frame.release_nonnull());

                    queue_frame(current_frame);
                    return;
                }

                last_frame = move(current_frame);

                new_seek_id = m_seek_id;
            }
            if (new_seek_id != seek_id)
                break;

            note_whether_decoder_has_decode_in_progress();
            auto coded_frame_result = m_demuxer->get_next_sample_for_track(m_track);
            m_wait_state->output_should_interrupt_demuxer_reads.store(false, MemoryOrder::memory_order_relaxed);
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
                    m_decoder_needs_keyframe_next_seek = true;
                    m_decoder->signal_end_of_stream();
                } else if (category != DecoderErrorCategory::Aborted) {
                    handle_error(coded_frame_result.release_error());
                    return;
                }
                continue;
            }

            auto coded_frame = coded_frame_result.release_value();

            // Request output for any frames that end after the seek target, indicating that they will need to
            // be displayed (eventually, in reordered codecs).
            auto conservative_end_of_coded_frame = VideoFrame::conservative_end_of(coded_frame.presentation_timestamp(), coded_frame.duration());
            if (conservative_end_of_coded_frame >= timestamp)
                decoding_for_output = true;
            // Frames decoded for reference aren't output, so we need to ensure that we re-decode when seeking back into them.
            if (!decoding_for_output)
                note_frame_passed_by_decoder(coded_frame.presentation_timestamp(), conservative_end_of_coded_frame);
            greatest_coded_timestamp = max(greatest_coded_timestamp, coded_frame.presentation_timestamp());

            auto decode_result = receive_coded_frame(coded_frame, decoding_for_output ? DecodeIntent::Output : DecodeIntent::Reference);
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

void DecodedVideoProducer::ThreadData::push_data_and_decode_some_frames()
{
    VERIFY(m_decode_thread_id.is_current_thread());

    // FIXME: Check if the PlaybackManager's current time is ahead of the next keyframe, and seek to it if so.
    //        Demuxers currently can't report the next keyframe in a convenient way, so that will need implementing
    //        before this functionality can exist.

    // A resubmission leaves the held frames visible by marking itself processed, so the seek ID is compared with the
    // one this pass started from to see it.
    auto pass_seek_id = m_last_processed_seek_id.load(MemoryOrder::memory_order_relaxed);
    auto seek_is_pending = [&] {
        return m_seek_id.load(MemoryOrder::memory_order_relaxed) != pass_seek_id
            || m_seek_reason.load(MemoryOrder::memory_order_relaxed) == SeekReason::DecoderResetNeeded;
    };

    auto set_halting_status_and_wait_for_seek = [&](PipelineStatus status, Optional<DecoderError> error) {
        auto locker = take_lock();
        enter_halting_state(status, move(error));

        while (!seek_is_pending() && !should_break_out_of_loop_while_locked())
            m_wait_state->condition.wait();
    };

    // If a prior seek encountered a decoding error, stop here to ensure that the pipeline state stays Error.
    if (m_current_halting_status != PipelineStatus::Pending) {
        set_halting_status_and_wait_for_seek(m_current_halting_status, {});
        return;
    }

    if (check_if_seek_is_needed_or_allow_demuxer_reads(pass_seek_id))
        return;

    while (m_decoder != nullptr) {
        if (seek_is_pending())
            return;

        auto frame_result = m_decoder->take_next_output(m_track.video_data().color_metadata);
        if (frame_result.is_error()) {
            if (frame_result.error().category() == DecoderErrorCategory::NeedsMoreInput)
                break;
            if (frame_result.error().category() == DecoderErrorCategory::TryAgain) {
                auto locker = take_lock();
                if (seek_is_pending())
                    return;
                if (!m_wait_state->frame_storage_was_freed && wait_for_frame_storage_while_locked() == WaitResult::ExitDecodeLoop)
                    return;
                m_wait_state->frame_storage_was_freed = false;
                if (should_break_out_of_loop_while_locked())
                    return;
                continue;
            }
            if (seek_to_resubmit_if_decoder_lost_its_state(frame_result.error()))
                return;
            if (seek_to_replace_decoder_if_it_cannot_decode_the_stream(frame_result.error()))
                return;
            if (frame_result.error().category() == DecoderErrorCategory::EndOfStream) {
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
            set_halting_status_and_wait_for_seek(PipelineStatus::Error, frame_result.release_error());
            return;
        }
        auto frame = frame_result.release_value();
        note_frame_passed_by_decoder(frame->timestamp(), frame->timestamp());
        if (m_reports_debug_info.load(MemoryOrder::memory_order_relaxed))
            update_decoder_name_in_debug_info();

        auto locker = take_lock();
        queue_frame(frame);
    }

    // A seek can resolve while the decoder drains for a replacement, so the frame awaiting the new decoder is still
    // pending. Only draining further gets it decoded.
    if (m_frame_awaiting_decoder_replacement.has_value())
        return;

    if (seek_is_pending())
        return;

    note_whether_decoder_has_decode_in_progress();
    auto sample_result = m_demuxer->get_next_sample_for_track(m_track);
    m_wait_state->output_should_interrupt_demuxer_reads.store(false, MemoryOrder::memory_order_relaxed);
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
            m_decoder_needs_keyframe_next_seek = true;
            m_decoder->signal_end_of_stream();
        } else if (category != DecoderErrorCategory::Aborted) {
            set_halting_status_and_wait_for_seek(PipelineStatus::Error, sample_result.release_error());
        }
        return;
    }

    auto coded_frame = sample_result.release_value();
    auto decode_result = receive_coded_frame(coded_frame, DecodeIntent::Output);
    if (decode_result.is_error()) {
        if (seek_to_resubmit_if_decoder_lost_its_state(decode_result.error()))
            return;
        set_halting_status_and_wait_for_seek(PipelineStatus::Error, decode_result.release_error());
    }
}

}
