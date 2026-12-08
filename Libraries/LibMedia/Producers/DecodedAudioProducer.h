/*
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ConditionVariable.h>
#include <AK/Mutex.h>
#include <AK/MutexProtected.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Queue.h>
#include <AK/ThreadID.h>
#include <AK/Time.h>
#include <LibCore/Forward.h>
#include <LibMedia/Audio/AudioConverter.h>
#include <LibMedia/Export.h>
#include <LibMedia/Forward.h>
#include <LibMedia/IncrementallyPopulatedStream.h>
#include <LibMedia/PlaybackDebugInfo.h>
#include <LibMedia/Producers/AudioProducer.h>
#include <LibMedia/SynchronizedWakeHandler.h>
#include <LibMedia/TimeRanges.h>
#include <LibMedia/Track.h>
#include <LibMediaCodecs/AudioBlock.h>
#include <LibMediaCodecs/AudioDecoderRegistry.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibMediaCodecs/DecoderError.h>
#include <LibThreading/Forward.h>

namespace Media {

// Retrieves coded data from a demuxer and decodes it asynchronously into audio samples to push to an AudioSink.
class MEDIA_API DecodedAudioProducer final : public AudioProducer {
    class ThreadData;

public:
    static constexpr size_t QUEUE_CAPACITY = 16;
    struct QueuedBlock {
        AudioBlock block;
    };
    using AudioQueue = Queue<QueuedBlock, QUEUE_CAPACITY>;

    using ErrorHandler = Function<void(DecoderError&&)>;

    static constexpr AK::Duration DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT = AK::Duration::from_milliseconds(5'000);

    static DecoderErrorOr<NonnullRefPtr<DecodedAudioProducer>> try_create(Core::EventLoop& main_thread_event_loop, NonnullRefPtr<Demuxer> const& demuxer, Track const& track, AK::Duration auto_suspend_idle_timeout = DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT);
    static DecoderErrorOr<NonnullRefPtr<DecodedAudioProducer>> try_create_with_converter(Core::EventLoop& main_thread_event_loop, NonnullRefPtr<Demuxer> const& demuxer, Track const& track, NonnullOwnPtr<Audio::AudioConverter>&&, AK::Duration auto_suspend_idle_timeout = DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT);
    DecodedAudioProducer(NonnullRefPtr<ThreadData> const&);
    ~DecodedAudioProducer();

    void set_error_handler(ErrorHandler&&);
    virtual ErrorOr<void> set_output_sample_specification(Audio::SampleSpecification) override;

    virtual void start() override;

    virtual AudioProducerOutput peek() override;
    virtual void consume() override;
    virtual void set_wake_handler(PipelineWakeHandler) override;

    // Called once a blocked read is able to continue, after the producer has stopped reporting Blocked. It runs on the
    // thread that delivered the data, under the demuxer's lock, so it must not block or take other locks.
    void set_read_unblocked_handler(Function<void()>);
    // Callable from any thread.
    void set_checkpoint(PipelineCheckpoint);

    virtual void seek(AK::Duration timestamp) override;

    // While the producer reports debug info, it describes the decoder that decodes each block.
    void set_reports_debug_info(bool);
    // Callable from any thread.
    AudioTrackDebugInfo debug_info() const;

private:
    class ThreadData final : public AtomicRefCounted<ThreadData> {
    public:
        ThreadData(Core::EventLoop& main_thread_event_loop, NonnullRefPtr<Demuxer> const&, Track const&, AK::Duration auto_suspend_idle_timeout, NonnullOwnPtr<Audio::AudioConverter>&&);
        ~ThreadData();

        void set_error_handler(ErrorHandler&&);
        ErrorOr<void> set_output_sample_specification(Audio::SampleSpecification);
        void set_wake_handler(PipelineWakeHandler);

        void start();
        DecoderErrorOr<CreatedAudioDecoder> create_decoder_for_frame(CodedFrame const&, AudioDecoderSelection after = {}) const;
        void install_decoder(CreatedAudioDecoder, CodedFrame const&);
        void update_decoder_name_in_debug_info();
        void set_reports_debug_info(bool reports) { m_reports_debug_info.store(reports, MemoryOrder::memory_order_relaxed); }
        void record_decoder_fallback(DecoderError const&);
        void record_decoder_fallback_while_locked(DecoderError const&);
        void note_decoded_sample_specification(Audio::SampleSpecification);
        AudioTrackDebugInfo debug_info() const;
        void replace_decoder_once_drained(CodedFrame const&, Optional<CreatedAudioDecoder> replacement = {});
        DecoderErrorOr<void> receive_into_decoder(CodedFrame const&);
        DecoderErrorOr<void> receive_coded_frame(CodedFrame const&);
        DecoderErrorOr<bool> replace_drained_decoder();
        bool check_if_seek_is_needed_or_allow_demuxer_reads(u32 seek_id);
        void wait_for_another_seek_or_exit(u32 seek_id);
        void release_decoder();
        void exit();

        void register_decode_thread();
        void wait_for_start();
        bool should_thread_exit_while_locked() const;
        bool should_thread_exit() const;
        bool handle_auto_suspension();
        template<typename Invokee>
        void invoke_on_main_thread_while_locked(Invokee);
        void queue_block(AudioBlock const&);
        void dispatch_error(DecoderError&&);
        void flush_decoder();
        DecoderErrorOr<void> retrieve_next_block(AudioBlock&);
        void handle_seek();
        void resolve_seek(u32 seek_id);
        bool seek_to_resubmit_if_decoder_lost_its_state(DecoderError const&);
        void seek_to_resubmit_while_locked();
        void push_data_and_decode_a_block();

        AudioProducerOutput peek();
        AudioProducerOutput peek_while_locked();
        void consume();

        void seek(AK::Duration timestamp);
        void set_read_unblocked_handler(Function<void()>);
        void set_checkpoint(PipelineCheckpoint);

        [[nodiscard]] MutexLocker<Mutex> take_lock() const { return MutexLocker(m_mutex); }
        void wake() const { m_wait_condition.broadcast(); }

        AudioDecoder const& decoder() const { return *m_decoder; }

        void dispatch_wake_if_needed_while_locked();
        void dispatch_wake_later();

        void enter_halting_state(PipelineStatus, Optional<DecoderError>);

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
        WaitResult wait_for_queue_space_while_locked();

        Core::EventLoop& m_main_thread_event_loop;

        mutable Mutex m_mutex;
        mutable ConditionVariable m_wait_condition { m_mutex };
        RequestedState m_requested_state { RequestedState::None };

        AK::ThreadID m_decode_thread_id;
        NonnullRefPtr<Demuxer> m_demuxer;
        Track m_track;
        CodecID m_decoder_codec_id { CodecID::Unknown };
        // As described by the latest frame received that carries a codec configuration.
        ParsedCodec m_codec { CodecID::Unknown };
        AudioDecoderSelection m_decoder_selection;
        AudioDecoderSelection m_decoder_that_failed_due_to_missing_features;
        Optional<CodedFrame> m_frame_awaiting_decoder_replacement;
        // Created ahead of the drain, when the frame awaiting it is already known to suit another decoder.
        Optional<CreatedAudioDecoder> m_replacement_decoder;
        // Only the decode thread uses these, the first to update the guarded copy below only when the format changes.
        Optional<Audio::SampleSpecification> m_last_decoded_sample_specification;
        Atomic<bool> m_reports_debug_info { false };
        // Guarded by the lock.
        TrackDecodingDebugInfo m_decoding_debug_info;
        Optional<Audio::SampleSpecification> m_decoded_sample_specification_for_debug_info;
        bool m_decoder_is_draining_before_unavailable_data { false };
        OwnPtr<AudioDecoder> m_decoder;
        MutexProtected<NonnullOwnPtr<Audio::AudioConverter>> m_converter;
        i64 m_last_output_frame { NumericLimits<i64>::min() };

        size_t m_queue_max_size { 8 };
        AudioQueue m_queue;
        AK::Duration m_consumed_media_time_end;
        ErrorHandler m_error_handler;
        PipelineStatus m_current_halting_status { PipelineStatus::Pending };
        // Set by the demuxer under its own lock, which may be taken while ours is held.
        Atomic<bool> m_demuxer_read_is_blocked { false };
        Atomic<PipelineCheckpoint> m_checkpoint { 0 };

        enum class SeekReason : u8 {
            Normal,
            DecoderResetNeeded,
        };

        u32 m_last_processed_seek_id { 0 };
        Atomic<u32> m_seek_id { 0 };
        AK::Duration m_seek_timestamp;
        SeekReason m_seek_reason { SeekReason::Normal };

        SynchronizedWakeHandler m_wake_handler;
        mutable bool m_downstream_needs_wake { true };

        AK::Duration const m_auto_suspend_idle_timeout;
        mutable MonotonicTime m_last_consumer_activity { MonotonicTime::now() };
        mutable bool m_auto_suspend_requested { false };
    };

    NonnullRefPtr<ThreadData> m_thread_data;
};

}
