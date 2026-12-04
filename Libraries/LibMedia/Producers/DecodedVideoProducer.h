/*
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Atomic.h>
#include <AK/ConditionVariable.h>
#include <AK/Forward.h>
#include <AK/Mutex.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Queue.h>
#include <AK/ThreadID.h>
#include <AK/Time.h>
#include <LibCore/Forward.h>
#include <LibMedia/Demuxer.h>
#include <LibMedia/Export.h>
#include <LibMedia/Forward.h>
#include <LibMedia/IncrementallyPopulatedStream.h>
#include <LibMedia/PlaybackDebugInfo.h>
#include <LibMedia/Producers/VideoProducer.h>
#include <LibMedia/SeekMode.h>
#include <LibMedia/SynchronizedWakeHandler.h>
#include <LibMedia/TimeRanges.h>
#include <LibMedia/Track.h>
#include <LibMediaCodecs/Codecs/StreamFormatTracker.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibMediaCodecs/DecoderError.h>
#include <LibMediaCodecs/NonReferenceFrameDetector.h>
#include <LibMediaCodecs/VideoDecoder.h>
#include <LibMediaCodecs/VideoDecoderRegistry.h>

namespace Media {

// Retrieves coded data from a demuxer and decodes it asynchronously into video frames ready for display.
class MEDIA_API DecodedVideoProducer : public VideoProducer {
    class ThreadData;

public:
    struct QueuedFrame {
        NonnullRefPtr<VideoFrame> frame;
    };
    using FrameQueue = Queue<QueuedFrame>;

    using ErrorHandler = Function<void(DecoderError&&)>;

    static constexpr AK::Duration DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT = AK::Duration::from_milliseconds(5'000);

    static DecoderErrorOr<NonnullRefPtr<DecodedVideoProducer>> try_create(Core::EventLoop& main_thread_event_loop, NonnullRefPtr<Demuxer> const&, Track const&, AK::Duration auto_suspend_idle_timeout = DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT);

    DecodedVideoProducer(NonnullRefPtr<ThreadData> const&);
    ~DecodedVideoProducer();

    void set_error_handler(ErrorHandler&&);

    virtual void start() override;
    virtual void suspend() override;

    virtual VideoProducerOutput peek() override;
    virtual void consume() override;
    virtual void set_wake_handler(PipelineWakeHandler) override;

    // Called once a blocked read is able to continue, after the producer has stopped reporting Blocked. It runs on the
    // thread that delivered the data, under the demuxer's lock, so it must not block or take other locks.
    void set_read_unblocked_handler(Function<void()>);
    // Callable from any thread.
    void set_checkpoint(PipelineCheckpoint);

    AK::Duration select_fast_seek_target(AK::Duration timestamp, SeekMode);
    virtual void seek(AK::Duration timestamp, InvalidateHeldData = InvalidateHeldData::No) override;

    // While the producer reports debug info, it reads the parameters of the codec from each coded frame's headers, and
    // describes each frame it decodes and the decoder that decoded it. Starting to report goes back to the last keyframe
    // to read what came before.
    void set_reports_debug_info(bool);
    // Callable from any thread.
    VideoTrackDebugInfo debug_info() const;

private:
    class ThreadData final : public AtomicRefCounted<ThreadData> {
    public:
        ThreadData(Core::EventLoop& main_thread_event_loop, NonnullRefPtr<Demuxer> const&, Track const&, AK::Duration auto_suspend_idle_timeout);
        ~ThreadData();

        void set_error_handler(ErrorHandler&&);
        void set_wake_handler(PipelineWakeHandler);

        void start();
        void suspend();
        void replace_decoder_once_drained(CodedFrame const&, DecodeIntent, Optional<CreatedVideoDecoder> replacement = {});
        DecoderErrorOr<void> receive_into_decoder(CodedFrame const&, DecodeIntent);
        DecoderErrorOr<CreatedVideoDecoder> create_decoder_for_frame(CodedFrame const&, VideoDecoderSelection after = {}) const;
        void install_decoder(CreatedVideoDecoder, CodedFrame const&);
        void update_decoder_name_in_debug_info();
        void set_reports_debug_info(bool);
        void update_codec_in_debug_info(CodedFrame const&);
        void record_decoder_fallback(DecoderError const&);
        void record_decoder_fallback_while_locked(DecoderError const&);
        VideoTrackDebugInfo debug_info() const;
        DecoderErrorOr<void> receive_coded_frame(CodedFrame const&, DecodeIntent);
        DecoderErrorOr<bool> replace_drained_decoder();
        bool check_if_seek_is_needed_or_allow_demuxer_reads(u32 seek_id);
        void note_whether_decoder_has_decode_in_progress();
        void wait_for_another_seek_or_exit(u32 seek_id);
        void release_decoder();
        void exit();

        FrameQueue& queue();

        VideoProducerOutput peek();
        VideoProducerOutput peek_while_locked();
        void consume();

        void seek(AK::Duration timestamp, InvalidateHeldData);
        AK::Duration select_fast_seek_target(AK::Duration target, SeekMode) const;
        void set_read_unblocked_handler(Function<void()>);
        void set_checkpoint(PipelineCheckpoint);

        void register_decode_thread();
        void wait_for_start();
        bool should_break_out_of_loop_while_locked() const;
        bool should_thread_exit() const;
        bool handle_auto_suspension();
        template<typename Invokee>
        void invoke_on_main_thread_while_locked(Invokee);
        void queue_frame(NonnullRefPtr<VideoFrame> const&);
        void dispatch_error(DecoderError&&);
        void handle_seek();
        void resolve_seek(u32 seek_id);
        bool seek_to_resubmit_if_decoder_lost_its_state(DecoderError const&);
        bool seek_to_replace_decoder_if_it_cannot_decode_the_stream(DecoderError const&);
        void seek_to_resubmit_while_locked();
        bool is_within_available_range_while_locked(AK::Duration) const;
        void re_emit_last_frame_if_at_end_of_stream_while_locked();
        void note_frame_passed_by_decoder(AK::Duration timestamp, AK::Duration earliest_target_reachable_without_moving_demuxer);
        bool decoder_has_passed_a_frame_needed_for(AK::Duration target) const;
        void push_data_and_decode_some_frames();

        void enter_halting_state(PipelineStatus, Optional<DecoderError>);

        void dispatch_wake_if_needed_while_locked();
        void dispatch_wake_later();

        [[nodiscard]] MutexLocker<Mutex> take_lock() const { return MutexLocker(m_wait_state->mutex); }
        void wake() const { m_wait_state->condition.broadcast(); }

    private:
        enum class RequestedState : u8 {
            None,
            Running,
            Exit,
        };

        void note_consumer_activity_while_locked() const;
        enum class WaitResult : u8 {
            ContinueDecoding,
            ExitDecodeLoop,
        };
        WaitResult wait_for_frame_storage_while_locked();
        bool read_is_blocked_while_locked() const;

        Core::EventLoop& m_main_thread_event_loop;

        // Shared with the decoder's storage-freed callback, which can outlive this ThreadData through frames still
        // held downstream. The flag records a wake that arrived while the decode thread was outside the mutex,
        // between an unsuccessful attempt to take output and the wait that follows it.
        struct WaitState : public AtomicRefCounted<WaitState> {
            Mutex mutex;
            ConditionVariable condition { mutex };
            bool frame_storage_was_freed { false };
            Atomic<bool> output_should_interrupt_demuxer_reads { false };
        };
        NonnullRefPtr<WaitState> m_wait_state { make_ref_counted<WaitState>() };
        RequestedState m_requested_state { RequestedState::None };

        AK::ThreadID m_decode_thread_id;
        NonnullRefPtr<Demuxer> m_demuxer;
        Track m_track;
        CodecID m_decoder_codec_id { CodecID::Unknown };
        bool m_decoder_was_created_for_alpha_coded_beside_pictures { false };
        // As described by the latest frame received that carries a codec configuration.
        ParsedCodec m_codec { CodecID::Unknown };
        VideoDecoderSelection m_decoder_selection;
        VideoDecoderSelection m_decoder_that_failed_due_to_missing_features;
        Optional<CodedFrame> m_frame_awaiting_decoder_replacement;
        DecodeIntent m_intent_awaiting_decoder_replacement { DecodeIntent::Output };
        // Created ahead of the drain, when the frame awaiting it is already known to suit another decoder.
        Optional<CreatedVideoDecoder> m_replacement_decoder;
        Atomic<bool> m_reports_debug_info { false };
        // Only the decode thread uses this, and only while reporting.
        OwnPtr<Codecs::StreamFormatTracker> m_format_tracker;
        // Guarded by the lock.
        bool m_codec_configuration_needed_for_debug_info { false };
        TrackDecodingDebugInfo m_decoding_debug_info;
        Optional<VideoFrameDebugInfo> m_last_frame_debug_info;
        OwnPtr<VideoDecoder> m_decoder;
        NonReferenceFrameDetector m_non_reference_frame_detector;
        bool m_decoder_needs_keyframe_next_seek { false };
        bool m_decoder_is_draining_before_unavailable_data { false };
        struct FramePassedByDecoder {
            AK::Duration timestamp;
            AK::Duration earliest_target_reachable_without_moving_demuxer;
        };
        Optional<FramePassedByDecoder> m_latest_frame_passed_by_decoder;

        FrameQueue m_queue;
        RefPtr<VideoFrame> m_last_queued_frame;
        ErrorHandler m_error_handler;
        PipelineStatus m_current_halting_status { PipelineStatus::Pending };
        // Set by the demuxer under its own lock, which may be taken while ours is held.
        Atomic<bool> m_demuxer_read_is_blocked { false };
        Atomic<PipelineCheckpoint> m_checkpoint { 0 };
        bool m_decoder_has_decode_in_progress { false };

        enum class SeekReason : u8 {
            Normal,
            DecoderResetNeeded,
            DataInvalidated,
        };

        Atomic<u32> m_last_processed_seek_id { 0 };
        Atomic<u32> m_seek_id { 0 };
        AK::Duration m_seek_timestamp;
        Atomic<SeekReason> m_seek_reason { SeekReason::Normal };

        SynchronizedWakeHandler m_wake_handler;
        mutable bool m_downstream_needs_wake { true };

        AK::Duration const m_auto_suspend_idle_timeout;
        mutable MonotonicTime m_last_consumer_activity { MonotonicTime::now() };
        enum class SuspensionRequest : u8 {
            None,
            Automatic,
            FromConsumer,
        };
        mutable SuspensionRequest m_suspension_request { SuspensionRequest::None };
    };

    NonnullRefPtr<ThreadData> m_thread_data;
};

}
