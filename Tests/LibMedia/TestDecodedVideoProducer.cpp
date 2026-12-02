/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/Atomic.h>
#include <AK/ConditionVariable.h>
#include <AK/Mutex.h>
#include <AK/Random.h>
#include <AK/ScopeGuard.h>
#include <LibCore/System.h>
#include <LibMedia/DecoderRegistrations.h>
#include <LibMedia/Producers/DecodedVideoProducer.h>
#include <LibMediaCodecs/FFmpeg/FFmpegVideoDecoder.h>
#include <LibMediaCodecs/VideoFramePool.h>
#include <LibThreading/Thread.h>
#include <Tests/LibMedia/TestMediaCommon.h>
#include <Tests/LibMedia/WithholdingVideoDecoder.h>

TEST_SETUP
{
    Media::install_video_decoders({ WithholdingVideoDecoder::registrations(), Media::hardware_video_decoders(), Media::ffmpeg_video_decoders() });
    Media::install_audio_decoders({ Media::audio_decoders() });
}

namespace {

// Serves a number of a demuxer's samples and then blocks every read until it is aborted, like a stream that has run
// out of data to read.
class BlockingDemuxer final : public Media::Demuxer {
public:
    static NonnullRefPtr<BlockingDemuxer> create(NonnullRefPtr<Media::Demuxer> inner, size_t samples_before_blocking)
    {
        return adopt_ref(*new BlockingDemuxer(move(inner), samples_before_blocking));
    }

    virtual Media::DecoderErrorOr<void> create_context_for_track(Media::Track const& track) override { return m_inner->create_context_for_track(track); }
    virtual Media::DecoderErrorOr<Vector<Media::Track>> get_tracks_for_type(Media::TrackType type) override { return m_inner->get_tracks_for_type(type); }
    virtual Media::DecoderErrorOr<Optional<Media::Track>> get_preferred_track_for_type(Media::TrackType type) override { return m_inner->get_preferred_track_for_type(type); }

    virtual Media::DecoderErrorOr<Media::CodedFrame> get_next_sample_for_track(Media::Track const& track) override
    {
        {
            MutexLocker locker { m_mutex };
            if (m_samples_served >= m_samples_before_blocking) {
                auto read_must_wait = [&] {
                    return m_blocks_reads && !m_reads_are_aborted && !m_blocked_samples_are_permanently_unavailable;
                };
                // Like the real demuxers, a read that was aborted before it started never reports that it blocked.
                if (read_must_wait()) {
                    m_read_is_blocked = true;
                    m_state_changed.broadcast();
                    if (m_read_blocked_change_handler)
                        m_read_blocked_change_handler(Media::ReadBlocked::Yes);
                    while (read_must_wait())
                        m_state_changed.wait();
                    m_read_is_blocked = false;
                    if (m_read_blocked_change_handler)
                        m_read_blocked_change_handler(Media::ReadBlocked::No);
                }
                if (m_reads_are_aborted)
                    return Media::DecoderError::with_description(Media::DecoderErrorCategory::Aborted, "Blocking read was aborted"sv);
                if (m_blocked_samples_are_permanently_unavailable)
                    return Media::DecoderError::with_description(Media::DecoderErrorCategory::PermanentlyUnavailable, "The data will never arrive"sv);
            }
            m_samples_served++;
        }
        if (m_seek_is_expected.load())
            m_reads_before_the_expected_seek++;
        return m_inner->get_next_sample_for_track(track);
    }
    virtual String name() const override { return m_inner->name(); }

    virtual AK::Duration select_fast_seek_target_for_track(Media::Track const& track, AK::Duration target, Media::SeekMode mode) override { return m_inner->select_fast_seek_target_for_track(track, target, mode); }
    virtual Media::DecoderErrorOr<Media::DemuxerSeekResult> seek_to_most_recent_keyframe(Media::Track const& track, AK::Duration timestamp, Media::DemuxerSeekOptions options) override
    {
        m_seek_is_expected.store(false);
        if (has_flag(options, Media::DemuxerSeekOptions::Force))
            m_forced_seek_count++;
        m_seek_count++;
        return m_inner->seek_to_most_recent_keyframe(track, timestamp, options);
    }
    virtual Media::DecoderErrorOr<AK::Duration> duration_of_track(Media::Track const& track) override { return m_inner->duration_of_track(track); }
    virtual Media::DecoderErrorOr<AK::Duration> total_duration() override { return m_inner->total_duration(); }
    virtual Media::DemuxerScanState const& scan_state() const LIFETIME_BOUND override { return m_inner->scan_state(); }
    virtual void set_scan_state_change_handler(ScanStateChangeHandler handler) override { m_inner->set_scan_state_change_handler(move(handler)); }

    virtual void set_blocking_reads_aborted_for_track(Media::Track const& track) override
    {
        {
            MutexLocker locker { m_mutex };
            m_reads_are_aborted = true;
            m_state_changed.broadcast();
        }
        m_inner->set_blocking_reads_aborted_for_track(track);
    }
    virtual void reset_blocking_reads_aborted_for_track(Media::Track const& track) override
    {
        {
            MutexLocker locker { m_mutex };
            m_reads_are_aborted = false;
        }
        m_inner->reset_blocking_reads_aborted_for_track(track);
    }
    virtual void set_read_blocked_change_handler_for_track(Media::Track const&, Media::ReadBlockedChangeHandler handler) override
    {
        MutexLocker locker { m_mutex };
        m_read_blocked_change_handler = move(handler);
    }

    bool wait_until_a_read_blocks(AK::Duration time_limit)
    {
        auto deadline = MonotonicTime::now() + time_limit;
        MutexLocker locker { m_mutex };
        while (!m_read_is_blocked) {
            auto now = MonotonicTime::now();
            if (now >= deadline)
                return false;
            m_state_changed.wait_for(deadline - now);
        }
        return true;
    }

    void stop_blocking_reads()
    {
        MutexLocker locker { m_mutex };
        m_blocks_reads = false;
        m_state_changed.broadcast();
    }

    void make_blocked_samples_permanently_unavailable()
    {
        MutexLocker locker { m_mutex };
        m_blocked_samples_are_permanently_unavailable = true;
        m_state_changed.broadcast();
    }

    size_t samples_served()
    {
        MutexLocker locker { m_mutex };
        return m_samples_served;
    }
    size_t seek_count() const { return m_seek_count; }
    size_t forced_seek_count() const { return m_forced_seek_count; }

    void expect_seek() { m_seek_is_expected.store(true); }
    size_t reads_before_the_expected_seek() const { return m_reads_before_the_expected_seek; }

private:
    BlockingDemuxer(NonnullRefPtr<Media::Demuxer> inner, size_t samples_before_blocking)
        : m_inner(move(inner))
        , m_samples_before_blocking(samples_before_blocking)
    {
    }

    NonnullRefPtr<Media::Demuxer> m_inner;
    size_t const m_samples_before_blocking { 0 };

    Mutex m_mutex;
    ConditionVariable m_state_changed { m_mutex };
    size_t m_samples_served { 0 };
    bool m_blocks_reads { true };
    bool m_reads_are_aborted { false };
    bool m_blocked_samples_are_permanently_unavailable { false };
    bool m_read_is_blocked { false };
    Media::ReadBlockedChangeHandler m_read_blocked_change_handler;
    Atomic<size_t> m_seek_count { 0 };
    Atomic<size_t> m_forced_seek_count { 0 };
    Atomic<bool> m_seek_is_expected { false };
    Atomic<size_t> m_reads_before_the_expected_seek { 0 };
};

// Presents one track whose coded frames come from one demuxer and then another, so that the codec of a track's
// frames changes partway through as it does when a new initialization segment selects a different one.
class SwitchingDemuxer final : public Media::Demuxer {
public:
    static NonnullRefPtr<SwitchingDemuxer> create(NonnullRefPtr<Media::Demuxer> first, Media::Track first_track, NonnullRefPtr<Media::Demuxer> second, Media::Track second_track)
    {
        return adopt_ref(*new SwitchingDemuxer(move(first), first_track, move(second), second_track));
    }

    virtual Media::DecoderErrorOr<void> create_context_for_track(Media::Track const&) override
    {
        TRY(m_first->create_context_for_track(m_first_track));
        return m_second->create_context_for_track(m_second_track);
    }

    virtual Media::DecoderErrorOr<Vector<Media::Track>> get_tracks_for_type(Media::TrackType type) override
    {
        if (type != Media::TrackType::Video)
            return Vector<Media::Track> {};
        return Vector<Media::Track> { m_first_track };
    }

    virtual Media::DecoderErrorOr<Optional<Media::Track>> get_preferred_track_for_type(Media::TrackType type) override
    {
        if (type != Media::TrackType::Video)
            return Optional<Media::Track> {};
        return Optional<Media::Track> { m_first_track };
    }

    virtual Media::DecoderErrorOr<Media::CodedFrame> get_next_sample_for_track(Media::Track const&) override
    {
        if (!m_switched) {
            auto sample_result = m_first->get_next_sample_for_track(m_first_track);
            if (!sample_result.is_error()) {
                auto sample = sample_result.release_value();
                m_switch_timestamp = sample.presentation_timestamp() + sample.duration();
                m_first_frame_count++;
                return sample;
            }
            if (sample_result.error().category() != Media::DecoderErrorCategory::EndOfStream)
                return sample_result.release_error();
            m_switched = true;
        }

        auto sample = TRY(m_second->get_next_sample_for_track(m_second_track));
        m_second_frame_count++;
        // The second demuxer's timestamps restart at zero, so they are shifted to continue after the first's.
        return Media::CodedFrame {
            sample.codec_id(),
            m_switch_timestamp + sample.presentation_timestamp(),
            m_switch_timestamp + sample.decode_timestamp(),
            sample.duration(),
            sample.flags(),
            MUST(FixedArray<u8>::create(sample.data())),
            sample.new_codec_configuration().has_value() ? Optional<FixedArray<u8>> { MUST(FixedArray<u8>::create(*sample.new_codec_configuration())) } : Optional<FixedArray<u8>> {},
        };
    }
    virtual String name() const override { return "Switching test demuxer"_string; }

    virtual AK::Duration select_fast_seek_target_for_track(Media::Track const&, AK::Duration target, Media::SeekMode) override { return target; }
    virtual Media::DecoderErrorOr<Media::DemuxerSeekResult> seek_to_most_recent_keyframe(Media::Track const&, AK::Duration, Media::DemuxerSeekOptions) override
    {
        return Media::DemuxerSeekResult::KeptCurrentPosition;
    }

    virtual Media::DecoderErrorOr<AK::Duration> duration_of_track(Media::Track const&) override { return AK::Duration::zero(); }
    virtual Media::DecoderErrorOr<AK::Duration> total_duration() override { return AK::Duration::zero(); }

    virtual Media::DemuxerScanState const& scan_state() const LIFETIME_BOUND override { return m_scan_state; }
    virtual void set_scan_state_change_handler(ScanStateChangeHandler) override { }

    virtual void set_blocking_reads_aborted_for_track(Media::Track const&) override { }
    virtual void reset_blocking_reads_aborted_for_track(Media::Track const&) override { }
    virtual void set_read_blocked_change_handler_for_track(Media::Track const&, Media::ReadBlockedChangeHandler) override { }

    size_t first_frame_count() const { return m_first_frame_count; }
    size_t second_frame_count() const { return m_second_frame_count; }

private:
    SwitchingDemuxer(NonnullRefPtr<Media::Demuxer> first, Media::Track first_track, NonnullRefPtr<Media::Demuxer> second, Media::Track second_track)
        : m_first(move(first))
        , m_first_track(first_track)
        , m_second(move(second))
        , m_second_track(second_track)
    {
    }

    NonnullRefPtr<Media::Demuxer> m_first;
    Media::Track m_first_track;
    NonnullRefPtr<Media::Demuxer> m_second;
    Media::Track m_second_track;

    bool m_switched { false };
    AK::Duration m_switch_timestamp;
    size_t m_first_frame_count { 0 };
    size_t m_second_frame_count { 0 };
    Media::DemuxerScanState m_scan_state;
};

// Serves a demuxer's samples again after its first end of stream, like a stream that grew after its end was read.
class ResumingDemuxer final : public Media::Demuxer {
public:
    static NonnullRefPtr<ResumingDemuxer> create(NonnullRefPtr<Media::Demuxer> inner)
    {
        return adopt_ref(*new ResumingDemuxer(move(inner)));
    }

    virtual Media::DecoderErrorOr<void> create_context_for_track(Media::Track const& track) override { return m_inner->create_context_for_track(track); }
    virtual Media::DecoderErrorOr<Vector<Media::Track>> get_tracks_for_type(Media::TrackType type) override { return m_inner->get_tracks_for_type(type); }
    virtual Media::DecoderErrorOr<Optional<Media::Track>> get_preferred_track_for_type(Media::TrackType type) override { return m_inner->get_preferred_track_for_type(type); }

    virtual Media::DecoderErrorOr<Media::CodedFrame> get_next_sample_for_track(Media::Track const& track) override
    {
        auto sample = m_inner->get_next_sample_for_track(track);
        if (!sample.is_error()) {
            if (m_resumed)
                m_resumed_sample_count++;
            return sample;
        }
        if (m_resumed || sample.error().category() != Media::DecoderErrorCategory::EndOfStream)
            return sample.release_error();
        m_resumed = true;
        TRY(m_inner->seek_to_most_recent_keyframe(track, AK::Duration::zero(), Media::DemuxerSeekOptions::Force));
        return sample.release_error();
    }
    virtual String name() const override { return m_inner->name(); }

    virtual AK::Duration select_fast_seek_target_for_track(Media::Track const& track, AK::Duration target, Media::SeekMode mode) override { return m_inner->select_fast_seek_target_for_track(track, target, mode); }
    virtual Media::DecoderErrorOr<Media::DemuxerSeekResult> seek_to_most_recent_keyframe(Media::Track const& track, AK::Duration timestamp, Media::DemuxerSeekOptions options) override { return m_inner->seek_to_most_recent_keyframe(track, timestamp, options); }
    virtual Media::DecoderErrorOr<AK::Duration> duration_of_track(Media::Track const& track) override { return m_inner->duration_of_track(track); }
    virtual Media::DecoderErrorOr<AK::Duration> total_duration() override { return m_inner->total_duration(); }
    virtual Media::DemuxerScanState const& scan_state() const LIFETIME_BOUND override { return m_inner->scan_state(); }
    virtual void set_scan_state_change_handler(ScanStateChangeHandler handler) override { m_inner->set_scan_state_change_handler(move(handler)); }
    virtual void set_blocking_reads_aborted_for_track(Media::Track const& track) override { m_inner->set_blocking_reads_aborted_for_track(track); }
    virtual void reset_blocking_reads_aborted_for_track(Media::Track const& track) override { m_inner->reset_blocking_reads_aborted_for_track(track); }
    virtual void set_read_blocked_change_handler_for_track(Media::Track const& track, Media::ReadBlockedChangeHandler handler) override { m_inner->set_read_blocked_change_handler_for_track(track, move(handler)); }

    size_t resumed_sample_count() const { return m_resumed_sample_count; }

private:
    explicit ResumingDemuxer(NonnullRefPtr<Media::Demuxer> inner)
        : m_inner(move(inner))
    {
    }

    NonnullRefPtr<Media::Demuxer> m_inner;
    bool m_resumed { false };
    Atomic<size_t> m_resumed_sample_count { 0 };
};

struct DemuxerAndTrack {
    NonnullRefPtr<Media::Demuxer> demuxer;
    Media::Track track;
};

DemuxerAndTrack demuxer_and_video_track_for(StringView path)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
    auto demuxer = MUST(Media::create_demuxer(stream));
    auto tracks = MUST(demuxer->get_tracks_for_type(Media::TrackType::Video));
    VERIFY(!tracks.is_empty());
    return { move(demuxer), tracks[0] };
}

NonnullRefPtr<Media::DecodedVideoProducer> create_started_producer(Core::EventLoop& loop, StringView path)
{
    auto [demuxer, track] = demuxer_and_video_track_for(path);
    auto producer = MUST(Media::DecodedVideoProducer::try_create(loop, demuxer, track));
    producer->set_error_handler([](Media::DecoderError&& error) {
        FAIL(ByteString::formatted("An error occurred while decoding: {}", error.description()));
    });
    producer->start();
    return producer;
}

Vector<AK::Duration> presentation_timestamps_of_first_samples(StringView path, size_t sample_count)
{
    auto [demuxer, track] = demuxer_and_video_track_for(path);
    MUST(demuxer->create_context_for_track(track));
    Vector<AK::Duration> timestamps;
    for (size_t sample_index = 0; sample_index < sample_count; sample_index++) {
        auto sample = demuxer->get_next_sample_for_track(track);
        if (sample.is_error())
            break;
        timestamps.append(sample.value().presentation_timestamp());
    }
    return timestamps;
}

// Releases withheld outputs from another thread up to a millisecond after they arrive, the way a media engine finishes
// frames on threads of its own.
class AsynchronousOutputReleaser {
public:
    explicit AsynchronousOutputReleaser(NonnullRefPtr<WithheldOutputs> withheld_outputs)
        : m_withheld_outputs(move(withheld_outputs))
    {
        m_thread = MUST(Threading::Thread::try_create("Release"sv, [this]() -> intptr_t {
            while (!m_stop.load()) {
                // Spin, since not every platform can sleep for less than a millisecond.
                auto release_time = MonotonicTime::now() + AK::Duration::from_microseconds(get_random_uniform(1000));
                while (MonotonicTime::now() < release_time && !m_stop.load()) { }
                m_withheld_outputs->release_next();
            }
            return 0;
        }));
        m_thread->start();
    }

    ~AsynchronousOutputReleaser()
    {
        m_stop.store(true);
        (void)m_thread->join();
    }

private:
    NonnullRefPtr<WithheldOutputs> m_withheld_outputs;
    Atomic<bool> m_stop { false };
    RefPtr<Threading::Thread> m_thread;
};

Atomic<u32> s_counted_decoders_created { 0 };
Atomic<u32> s_counted_decoders_used { 0 };
Atomic<u32> s_streams_refused { 0 };

// Decodes through FFmpeg, counting the decoders created and those that were given any frame.
class CountingVideoDecoder final : public Media::VideoDecoder {
public:
    AK_ALLOC_WITH_KMALLOC;

    static Media::DecoderErrorOr<NonnullOwnPtr<Media::VideoDecoder>> create(Media::CodecID codec_id, ReadonlyBytes codec_initialization_data, Media::DecoderLatency latency)
    {
        auto inner = TRY(Media::FFmpeg::FFmpegVideoDecoder::try_create(codec_id, codec_initialization_data, latency));
        s_counted_decoders_created++;
        return NonnullOwnPtr<Media::VideoDecoder> { adopt_own(*new CountingVideoDecoder(move(inner))) };
    }

    virtual void set_storage_freed_callback(Function<void()> callback) override { m_inner->set_storage_freed_callback(move(callback)); }
    virtual void set_decode_completed_callback(Function<void(Media::DecodeCompletion)> callback) override { m_inner->set_decode_completed_callback(move(callback)); }
    virtual bool has_any_decode_in_progress() const override { return m_inner->has_any_decode_in_progress(); }
    virtual Media::DecoderErrorOr<void> receive_coded_data(Media::CodedFrame const& frame, Media::DecodeIntent intent) override
    {
        if (!exchange(m_was_used, true))
            s_counted_decoders_used++;
        return m_inner->receive_coded_data(frame, intent);
    }
    virtual void signal_end_of_stream() override { m_inner->signal_end_of_stream(); }
    virtual Media::DecoderErrorOr<NonnullRefPtr<Media::VideoFrame>> take_next_output(Media::ColorMetadata const& container_color_metadata, Optional<AK::Duration> target) override
    {
        return m_inner->take_next_output(container_color_metadata, target);
    }
    virtual void flush() override { m_inner->flush(); }
    virtual String name() const override { return "Counting test decoder"_string; }

private:
    explicit CountingVideoDecoder(NonnullOwnPtr<Media::VideoDecoder> inner)
        : m_inner(move(inner))
    {
    }

    NonnullOwnPtr<Media::VideoDecoder> m_inner;
    bool m_was_used { false };
};

// Refuses the first frame of every stream, as a hardware decoder refuses a stream it finds it cannot decode only once
// it sees the frame.
class RefusingVideoDecoder final : public Media::VideoDecoder {
public:
    AK_ALLOC_WITH_KMALLOC;

    static Media::DecoderErrorOr<NonnullOwnPtr<Media::VideoDecoder>> create(Media::CodecID, ReadonlyBytes, Media::DecoderLatency)
    {
        return NonnullOwnPtr<Media::VideoDecoder> { adopt_own(*new RefusingVideoDecoder) };
    }

    virtual void set_storage_freed_callback(Function<void()>) override { }
    virtual void set_decode_completed_callback(Function<void(Media::DecodeCompletion)>) override { }
    virtual bool has_any_decode_in_progress() const override { return false; }
    virtual Media::DecoderErrorOr<void> receive_coded_data(Media::CodedFrame const&, Media::DecodeIntent) override
    {
        s_streams_refused++;
        return Media::DecoderError::with_description(Media::DecoderErrorCategory::NotImplemented, "The decoder refuses every stream"sv);
    }
    virtual void signal_end_of_stream() override { }
    virtual Media::DecoderErrorOr<NonnullRefPtr<Media::VideoFrame>> take_next_output(Media::ColorMetadata const&, Optional<AK::Duration>) override
    {
        return Media::DecoderError::with_description(Media::DecoderErrorCategory::EndOfStream, "The decoder refuses every stream"sv);
    }
    virtual void flush() override { }
    virtual String name() const override { return "Refusing test decoder"_string; }
};

struct DecodedFrameCounts {
    size_t decoded { 0 };
    size_t demuxed { 0 };
};

// Decodes VP9, then a second VP9 stream whose first frame carries a configuration of its own.
DecodedFrameCounts decode_two_vp9_streams_in_sequence()
{
    auto& loop = never_destroyed_event_loop();
    auto [first_demuxer, first_track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
    auto [second_demuxer, second_track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
    auto switching_demuxer = SwitchingDemuxer::create(first_demuxer, first_track, second_demuxer, second_track);
    auto producer = MUST(Media::DecodedVideoProducer::try_create(loop, switching_demuxer, first_track));
    producer->set_error_handler([&](Media::DecoderError&& error) {
        FAIL(ByteString::formatted("An error occurred while decoding: {}", error.description()));
    });
    producer->start();

    DecodedFrameCounts counts;
    auto reached_the_end = false;
    auto deadline = MonotonicTime::now_coarse() + AK::Duration::from_seconds(10);
    while (MonotonicTime::now_coarse() < deadline) {
        auto output = producer->peek();
        if (output.status == Media::PipelineStatus::HaveData) {
            counts.decoded++;
            producer->consume();
        } else if (output.status == Media::PipelineStatus::EndOfStream) {
            reached_the_end = true;
            break;
        } else if (output.status == Media::PipelineStatus::Error) {
            FAIL("Decoding the streams failed");
            return counts;
        }
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    }
    if (!reached_the_end)
        FAIL("Timed out before both streams were decoded");
    counts.demuxed = switching_demuxer->first_frame_count() + switching_demuxer->second_frame_count();
    return counts;
}

void restore_test_video_decoders()
{
    Media::install_video_decoders({ WithholdingVideoDecoder::registrations(), Media::hardware_video_decoders(), Media::ffmpeg_video_decoders() });
}

bool has_h264_decoder()
{
    if (Media::video_decoder_capabilities(Media::ParsedCodec { Media::CodecID::H264 }).has_value())
        return true;
    warnln("No decoder for H.264, skipping");
    return false;
}

RefPtr<Media::VideoFrame> peek_frame_within_time_limit(Media::VideoProducer& producer, Core::EventLoop& loop, AK::Duration time_limit)
{
    auto start_time = MonotonicTime::now_coarse();
    while (MonotonicTime::now_coarse() - start_time < time_limit) {
        auto output = producer.peek();
        if (output.status == Media::PipelineStatus::HaveData)
            return output.frame;
        if (output.status == Media::PipelineStatus::EndOfStream)
            return nullptr;
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    }
    return nullptr;
}

RefPtr<Media::VideoFrame> take_frame_within_time_limit(Media::VideoProducer& producer, Core::EventLoop& loop, AK::Duration time_limit)
{
    auto start_time = MonotonicTime::now_coarse();
    while (MonotonicTime::now_coarse() - start_time < time_limit) {
        auto output = producer.peek();
        if (output.status == Media::PipelineStatus::HaveData) {
            producer.consume();
            return output.frame;
        }
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    }
    return nullptr;
}

}

TEST_CASE(decoding_resumes_when_a_held_frame_releases_its_storage)
{
    auto& loop = never_destroyed_event_loop();

    auto [demuxer, track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, track));
    producer->set_error_handler([&](Media::DecoderError&& error) {
        FAIL(ByteString::formatted("An error occurred while decoding: {}", error.description()));
    });
    producer->start();

    auto time_limit = AK::Duration::from_seconds(3);

    // Holding a frame from every slot the pool can allocate leaves the decoder with nowhere to put its next one.
    Vector<NonnullRefPtr<Media::VideoFrame>> held_frames;
    auto previous_frame_time = MonotonicTime::now();
    AK::Duration longest_frame_interval;
    for (u32 index = 0; index < Media::VideoFramePool::MAX_SLOT_COUNT; index++) {
        auto frame = take_frame_within_time_limit(*producer, loop, time_limit);
        if (frame == nullptr) {
            FAIL(ByteString::formatted("Timed out waiting for frame {}", index));
            return;
        }
        held_frames.append(frame.release_nonnull());

        // The first frame's wait includes creating the decoder.
        auto frame_time = MonotonicTime::now();
        if (index > 0)
            longest_frame_interval = max(longest_frame_interval, frame_time - previous_frame_time);
        previous_frame_time = frame_time;
    }

    // No further frame can exist while every slot is held, though one would have arrived well within twice the longest
    // time any frame took while the pool filled.
    auto backpressure_deadline = MonotonicTime::now() + AK::Duration::from_microseconds(longest_frame_interval.to_microseconds() * 2);
    while (MonotonicTime::now() < backpressure_deadline) {
        EXPECT_NE(producer->peek().status, Media::PipelineStatus::HaveData);
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    }

    (void)held_frames.take_first();

    if (take_frame_within_time_limit(*producer, loop, time_limit) == nullptr)
        FAIL("Timed out waiting for decoding to resume after a frame was released");
}

// Once the last frame has been consumed, nothing downstream is guaranteed to still hold it, so a seek past it must
// re-emit that same frame rather than resolve with none, however many times it is asked.
TEST_CASE(a_seek_past_the_consumed_last_frame_re_emits_it)
{
    auto& loop = never_destroyed_event_loop();
    auto producer = create_started_producer(loop, "./vp9_in_webm.webm"sv);
    auto time_limit = AK::Duration::from_seconds(10);

    auto start_time = MonotonicTime::now_coarse();
    RefPtr<Media::VideoFrame> last_frame;
    while (true) {
        auto output = producer->peek();
        if (output.status == Media::PipelineStatus::HaveData) {
            last_frame = output.frame;
            producer->consume();
        } else if (output.status == Media::PipelineStatus::EndOfStream) {
            break;
        }
        if (MonotonicTime::now_coarse() - start_time >= time_limit) {
            FAIL("Timed out decoding to the end of the stream");
            return;
        }
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    }
    EXPECT(last_frame != nullptr);

    for (int attempt = 0; attempt < 2; attempt++) {
        producer->seek(last_frame->timestamp() + AK::Duration::from_seconds(1 + attempt));
        auto output = producer->peek();
        EXPECT_EQ(output.status, Media::PipelineStatus::HaveData);
        EXPECT(output.frame.ptr() == last_frame.ptr());
        producer->consume();
        EXPECT_EQ(producer->peek().status, Media::PipelineStatus::EndOfStream);
    }
}

// A decoder keeps frames meant for output across a seek that leaves the demuxer where it was, and a seek past the
// end has none of its own to offer instead, so those must not pass for the last frame.
TEST_CASE(a_seek_past_the_end_during_playback_lands_on_the_last_frame)
{
    auto& loop = never_destroyed_event_loop();

    AK::Duration last_sample_timestamp;
    {
        auto [demuxer, track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
        TRY_OR_FAIL(demuxer->create_context_for_track(track));
        while (true) {
            auto sample = demuxer->get_next_sample_for_track(track);
            if (sample.is_error())
                break;
            last_sample_timestamp = sample.value().presentation_timestamp();
        }
    }

    auto producer = create_started_producer(loop, "./vp9_in_webm.webm"sv);
    auto time_limit = AK::Duration::from_seconds(5);
    // Decoding has to be underway for the decoder to hold frames meant for output when the seek arrives.
    for (size_t frame_count = 0; frame_count < 3; frame_count++) {
        if (take_frame_within_time_limit(*producer, loop, time_limit) == nullptr) {
            FAIL(ByteString::formatted("Timed out waiting for frame {}", frame_count));
            return;
        }
    }

    producer->seek(last_sample_timestamp + AK::Duration::from_seconds(10));
    auto frame = take_frame_within_time_limit(*producer, loop, time_limit);
    if (frame == nullptr)
        FAIL("Timed out waiting for the seek past the end to resolve");
    else
        EXPECT_EQ(frame->timestamp(), last_sample_timestamp);
}

TEST_CASE(a_codec_change_drains_the_previous_decoder)
{
    auto& loop = never_destroyed_event_loop();

    auto [av1_demuxer, av1_track] = demuxer_and_video_track_for("./av1_in_webm.webm"sv);
    auto [vp9_demuxer, vp9_track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);

    auto switching_demuxer = SwitchingDemuxer::create(av1_demuxer, av1_track, vp9_demuxer, vp9_track);
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, switching_demuxer, av1_track));
    producer->set_error_handler([&](Media::DecoderError&& error) {
        FAIL(ByteString::formatted("An error occurred while decoding: {}", error.description()));
    });
    producer->start();

    auto time_limit = AK::Duration::from_seconds(10);
    auto start_time = MonotonicTime::now_coarse();
    size_t decoded_frame_count = 0;

    while (true) {
        auto output = producer->peek();
        if (output.status == Media::PipelineStatus::HaveData) {
            decoded_frame_count++;
            producer->consume();
        } else if (output.status == Media::PipelineStatus::EndOfStream) {
            break;
        }

        if (MonotonicTime::now_coarse() - start_time >= time_limit) {
            FAIL("Decoding timed out.");
            return;
        }

        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    }

    // Both codecs' frames are decoded, so none of the frames the first decoder still held when the codec
    // changed were dropped along with it.
    EXPECT(switching_demuxer->first_frame_count() > 0);
    EXPECT(switching_demuxer->second_frame_count() > 0);
    EXPECT_EQ(decoded_frame_count, switching_demuxer->first_frame_count() + switching_demuxer->second_frame_count());
}

// A seek can resolve on a frame that the previous decoder outputs while it drains for a codec change. The frame that
// changed the codec has to wait for that drain to finish before decoding continues.
TEST_CASE(a_seek_that_resolves_while_the_decoder_drains_for_a_codec_change_keeps_decoding)
{
    auto& loop = never_destroyed_event_loop();

    auto [av1_demuxer, av1_track] = demuxer_and_video_track_for("./av1_in_webm.webm"sv);
    auto [vp9_demuxer, vp9_track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
    auto av1_duration = TRY_OR_FAIL(av1_demuxer->duration_of_track(av1_track));

    auto switching_demuxer = SwitchingDemuxer::create(av1_demuxer, av1_track, vp9_demuxer, vp9_track);
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, switching_demuxer, av1_track));
    producer->set_error_handler([&](Media::DecoderError&& error) {
        FAIL(ByteString::formatted("An error occurred while decoding: {}", error.description()));
    });
    producer->seek(av1_duration - AK::Duration::from_milliseconds(1));
    producer->start();

    auto time_limit = AK::Duration::from_seconds(10);
    for (size_t frame_count = 0; frame_count < 3; frame_count++) {
        if (take_frame_within_time_limit(*producer, loop, time_limit) == nullptr) {
            FAIL(ByteString::formatted("Timed out waiting for frame {}", frame_count));
            return;
        }
    }
    EXPECT(switching_demuxer->second_frame_count() > 0);
}

// A stream can move to a format the decoder in use has no support for, and only the first frame after a seek carries
// a codec configuration, so replacing that decoder means asking the demuxer for one again.
TEST_CASE(a_decoder_that_cannot_be_created_is_passed_over_for_the_next_one)
{
    // Like a remote decoder that was chosen for its cached capabilities, but whose server cannot be launched.
    static constexpr Media::VideoDecoderRegistration uncreatable_decoder {
        .capabilities = [](Media::ParsedCodec const&) -> Optional<Media::DecoderCapabilities> {
            return Media::DecoderCapabilities { .smooth = true, .power_efficient = true };
        },
        .create = [](Media::CodecID, ReadonlyBytes, Media::DecoderLatency) -> Media::DecoderErrorOr<NonnullOwnPtr<Media::VideoDecoder>> {
            return Media::DecoderError::with_description(Media::DecoderErrorCategory::NotImplemented, "This decoder can never be created"sv);
        },
    };
    Media::install_video_decoders({ ReadonlySpan<Media::VideoDecoderRegistration> { &uncreatable_decoder, 1 }, Media::ffmpeg_video_decoders() });
    ScopeGuard restore_decoders = [] {
        Media::install_video_decoders({ WithholdingVideoDecoder::registrations(), Media::hardware_video_decoders(), Media::ffmpeg_video_decoders() });
    };

    auto& loop = never_destroyed_event_loop();
    auto producer = create_started_producer(loop, "./vp9_in_webm.webm"sv);
    for (size_t frame_count = 0; frame_count < 10; frame_count++) {
        if (take_frame_within_time_limit(*producer, loop, AK::Duration::from_seconds(5)) == nullptr) {
            FAIL(ByteString::formatted("Timed out waiting for frame {}", frame_count));
            return;
        }
    }
}

TEST_CASE(a_decoder_that_cannot_decode_a_later_format_is_replaced)
{
    auto& loop = never_destroyed_event_loop();
    auto producer = create_started_producer(loop, "./vp9_profile_change.webm"sv);

    auto time_limit = AK::Duration::from_seconds(5);
    size_t frame_count = 0;
    while (frame_count < 10) {
        auto frame = take_frame_within_time_limit(*producer, loop, time_limit);
        if (frame == nullptr) {
            FAIL(ByteString::formatted("Timed out waiting for frame {}", frame_count));
            return;
        }
        frame_count++;
    }
}

TEST_CASE(a_new_configuration_that_creates_the_same_decoder_keeps_the_current_one)
{
    static Array const counting_decoders {
        Media::VideoDecoderRegistration { Media::FFmpeg::FFmpegVideoDecoder::capabilities, CountingVideoDecoder::create },
    };
    Media::install_video_decoders({ counting_decoders.span() });
    ScopeGuard restore_decoders = [] { restore_test_video_decoders(); };
    auto created_before = s_counted_decoders_created.load();
    auto used_before = s_counted_decoders_used.load();

    auto counts = decode_two_vp9_streams_in_sequence();
    EXPECT_EQ(counts.decoded, counts.demuxed);

    // The second stream's configuration creates a decoder to compare with, which is the same one and is discarded.
    EXPECT_EQ(s_counted_decoders_created.load() - created_before, 2u);
    EXPECT_EQ(s_counted_decoders_used.load() - used_before, 1u);
}

TEST_CASE(a_decoder_that_refused_the_stream_is_tried_again_for_a_new_configuration)
{
    static Array const refusing_then_counting_decoders {
        Media::VideoDecoderRegistration { Media::FFmpeg::FFmpegVideoDecoder::capabilities, RefusingVideoDecoder::create },
        Media::VideoDecoderRegistration { Media::FFmpeg::FFmpegVideoDecoder::capabilities, CountingVideoDecoder::create },
    };
    Media::install_video_decoders({ refusing_then_counting_decoders.span() });
    ScopeGuard restore_decoders = [] { restore_test_video_decoders(); };
    auto refused_before = s_streams_refused.load();
    auto used_before = s_counted_decoders_used.load();

    auto counts = decode_two_vp9_streams_in_sequence();
    EXPECT_EQ(counts.decoded, counts.demuxed);

    // Each stream is refused once, and the decoder after the refusing one decodes it.
    EXPECT_EQ(s_streams_refused.load() - refused_before, 2u);
    EXPECT_EQ(s_counted_decoders_used.load() - used_before, 2u);
}

// A decoder that finishes its output on threads of its own can do so while the decode thread waits for the demuxer,
// as it does at the end of the data appended so far. That output has to reach the queue without another coded frame.
TEST_CASE(output_that_arrives_while_the_demuxer_blocks_is_delivered)
{
    auto& loop = never_destroyed_event_loop();
    auto withheld_outputs = make_ref_counted<WithheldOutputs>();
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(withheld_outputs);
    ScopeGuard stop_withholding = [] { WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(nullptr); };

    auto sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm"sv, 3);
    auto [inner_demuxer, track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
    auto demuxer = BlockingDemuxer::create(inner_demuxer, sample_timestamps.size());
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, track));
    producer->set_error_handler([&](Media::DecoderError&& error) {
        FAIL(ByteString::formatted("An error occurred while decoding: {}", error.description()));
    });
    producer->start();

    auto time_limit = AK::Duration::from_seconds(5);
    if (!demuxer->wait_until_a_read_blocks(time_limit)) {
        FAIL("Timed out waiting for the decode thread to block on the demuxer");
        return;
    }
    EXPECT_EQ(withheld_outputs->withheld_count(), sample_timestamps.size());
    EXPECT_NE(producer->peek().status, Media::PipelineStatus::HaveData);

    EXPECT(withheld_outputs->release_next());
    auto frame = take_frame_within_time_limit(*producer, loop, time_limit);
    if (frame == nullptr)
        FAIL("The output that arrived while the demuxer blocked was not delivered");
    else
        EXPECT_EQ(frame->timestamp(), sample_timestamps[0]);

    demuxer->stop_blocking_reads();
}

// Output that is still being decoded can arrive without another coded frame, so the producer is only blocked once the
// decoder has nothing left in progress.
TEST_CASE(a_blocked_read_reports_blocked_only_once_no_decode_is_in_progress)
{
    auto& loop = never_destroyed_event_loop();
    auto withheld_outputs = make_ref_counted<WithheldOutputs>();
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(withheld_outputs);
    ScopeGuard stop_withholding = [] { WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(nullptr); };

    auto sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm"sv, 3);
    auto [inner_demuxer, track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
    auto demuxer = BlockingDemuxer::create(inner_demuxer, sample_timestamps.size());
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, track));
    producer->set_error_handler([&](Media::DecoderError&& error) {
        FAIL(ByteString::formatted("An error occurred while decoding: {}", error.description()));
    });
    producer->start();

    auto time_limit = AK::Duration::from_seconds(5);
    if (!demuxer->wait_until_a_read_blocks(time_limit)) {
        FAIL("Timed out waiting for the decode thread to block on the demuxer");
        return;
    }
    loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(producer->peek().status, Media::PipelineStatus::Pending);

    for (size_t index = 0; index < sample_timestamps.size(); index++) {
        EXPECT_EQ(producer->peek().status, Media::PipelineStatus::Pending);
        EXPECT(withheld_outputs->release_next());
        auto frame = take_frame_within_time_limit(*producer, loop, time_limit);
        if (frame == nullptr) {
            FAIL("A withheld output was not delivered");
            return;
        }
    }

    auto deadline = MonotonicTime::now_coarse() + time_limit;
    while (producer->peek().status != Media::PipelineStatus::Blocked && MonotonicTime::now_coarse() < deadline)
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(producer->peek().status, Media::PipelineStatus::Blocked);

    demuxer->stop_blocking_reads();
}

// The frame a seek resolves on can arrive the same way, and must resolve the seek without decoding from its keyframe
// again.
TEST_CASE(a_seek_resolves_on_output_that_arrives_while_the_demuxer_blocks)
{
    auto& loop = never_destroyed_event_loop();
    auto withheld_outputs = make_ref_counted<WithheldOutputs>();
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(withheld_outputs);
    ScopeGuard stop_withholding = [] { WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(nullptr); };

    auto sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm"sv, 3);
    auto target_sample_timestamp = sample_timestamps.last();
    auto [inner_demuxer, track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
    auto demuxer = BlockingDemuxer::create(inner_demuxer, sample_timestamps.size());
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, track));
    producer->set_error_handler([&](Media::DecoderError&& error) {
        FAIL(ByteString::formatted("An error occurred while decoding: {}", error.description()));
    });
    producer->seek(target_sample_timestamp + AK::Duration::from_milliseconds(1));
    producer->start();

    auto time_limit = AK::Duration::from_seconds(5);
    if (!demuxer->wait_until_a_read_blocks(time_limit)) {
        FAIL("Timed out waiting for the decode thread to block on the demuxer");
        return;
    }
    EXPECT_EQ(producer->peek().status, Media::PipelineStatus::Pending);

    // The samples before the block cover the target, so releasing their outputs is all the seek needs.
    auto deadline = MonotonicTime::now_coarse() + time_limit;
    RefPtr<Media::VideoFrame> frame;
    while (frame == nullptr && MonotonicTime::now_coarse() < deadline) {
        auto output = producer->peek();
        if (output.status == Media::PipelineStatus::HaveData) {
            frame = output.frame;
            break;
        }
        if (!withheld_outputs->release_next())
            loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    }
    if (frame == nullptr)
        FAIL("The seek did not resolve on the output that arrived while the demuxer blocked");
    else
        EXPECT_EQ(frame->timestamp(), target_sample_timestamp);
    EXPECT_EQ(demuxer->seek_count(), 1u);

    demuxer->stop_blocking_reads();
}

TEST_CASE(a_seek_resolves_on_held_output_when_data_becomes_permanently_unavailable)
{
    auto& loop = never_destroyed_event_loop();
    auto withheld_outputs = make_ref_counted<WithheldOutputs>();
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(withheld_outputs);
    ScopeGuard stop_withholding = [] { WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(nullptr); };

    auto sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm"sv, 3);
    auto target_sample_timestamp = sample_timestamps.last();
    auto [inner_demuxer, track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
    auto demuxer = BlockingDemuxer::create(inner_demuxer, sample_timestamps.size());
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, track));
    producer->set_error_handler([&](Media::DecoderError&& error) {
        FAIL(ByteString::formatted("An error occurred while decoding: {}", error.description()));
    });
    producer->seek(target_sample_timestamp + AK::Duration::from_milliseconds(1));
    producer->start();

    auto time_limit = AK::Duration::from_seconds(5);
    if (!demuxer->wait_until_a_read_blocks(time_limit)) {
        FAIL("Timed out waiting for the decode thread to block on the demuxer");
        return;
    }

    // The decoder holds the target's output, so the seek resolves on it once the decoder is drained.
    demuxer->make_blocked_samples_permanently_unavailable();
    if (!withheld_outputs->wait_until_the_caller_waits_for_output(time_limit)) {
        FAIL("Timed out waiting for the decode thread to drain the decoder");
        return;
    }
    while (withheld_outputs->release_next()) { }

    auto deadline = MonotonicTime::now_coarse() + time_limit;
    RefPtr<Media::VideoFrame> frame;
    while (frame == nullptr && MonotonicTime::now_coarse() < deadline) {
        auto output = producer->peek();
        if (output.status == Media::PipelineStatus::HaveData) {
            frame = output.frame;
            continue;
        }
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
        if (output.status != Media::PipelineStatus::Pending) {
            FAIL(ByteString::formatted("Unexpected status {}", output.status));
            return;
        }
    }
    if (frame == nullptr)
        FAIL("The seek did not resolve on the output held by the decoder");
    else
        EXPECT_EQ(frame->timestamp(), target_sample_timestamp);
}

// Output finishing while a seek is requested wakes the decode thread between taking output and reading the next
// sample. It must not read, and so submit, another sample of the old position before it seeks.
TEST_CASE(no_further_sample_is_read_once_a_seek_is_requested)
{
    auto& loop = never_destroyed_event_loop();
    auto withheld_outputs = make_ref_counted<WithheldOutputs>();
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(withheld_outputs);
    ScopeGuard stop_withholding = [] { WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(nullptr); };

    auto [inner_demuxer, track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
    auto demuxer = BlockingDemuxer::create(inner_demuxer, NumericLimits<size_t>::max());
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, track));
    producer->set_error_handler([&](Media::DecoderError&& error) {
        FAIL(ByteString::formatted("An error occurred while decoding: {}", error.description()));
    });
    producer->start();

    // Once as many outputs are withheld as the decoder decodes at once, the decode thread waits in it for one.
    auto time_limit = AK::Duration::from_seconds(5);
    if (!withheld_outputs->wait_until_the_caller_waits_for_output(time_limit)) {
        FAIL("Timed out waiting for the decode thread to wait for output");
        return;
    }
    EXPECT_EQ(withheld_outputs->withheld_count(), WithholdingVideoDecoder::MAXIMUM_WITHHELD_OUTPUTS);

    demuxer->expect_seek();
    producer->seek(AK::Duration::from_milliseconds(500));
    EXPECT(withheld_outputs->release_next());

    auto deadline = MonotonicTime::now_coarse() + time_limit;
    while (demuxer->seek_count() == 0 && MonotonicTime::now_coarse() < deadline)
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(demuxer->seek_count(), 1u);
    EXPECT_EQ(demuxer->reads_before_the_expected_seek(), 0u);
}

// Output can finish after a seek is requested but before the decode thread handles it. If that output covers the target,
// the seek resolves on it without moving the demuxer.
TEST_CASE(a_seek_resolves_on_output_queued_before_the_decode_thread_handles_it)
{
    auto& loop = never_destroyed_event_loop();
    auto withheld_outputs = make_ref_counted<WithheldOutputs>();
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(withheld_outputs);
    ScopeGuard stop_withholding = [] { WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(nullptr); };

    auto sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm"sv, 1);
    VERIFY(sample_timestamps.size() == 1);
    auto [inner_demuxer, track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
    auto demuxer = BlockingDemuxer::create(inner_demuxer, NumericLimits<size_t>::max());
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, track));
    producer->set_error_handler([&](Media::DecoderError&& error) {
        FAIL(ByteString::formatted("An error occurred while decoding: {}", error.description()));
    });
    producer->start();

    auto time_limit = AK::Duration::from_seconds(5);
    if (!withheld_outputs->wait_until_the_caller_waits_for_output(time_limit)) {
        FAIL("Timed out waiting for the decode thread to wait for output");
        return;
    }

    // Nothing is queued yet, so the seek can't resolve when it is requested.
    producer->seek(sample_timestamps[0]);
    EXPECT_EQ(producer->peek().status, Media::PipelineStatus::Pending);

    // The decode thread is waiting in the decoder, so it queues this output before it handles the seek.
    EXPECT(withheld_outputs->release_next());

    auto deadline = MonotonicTime::now_coarse() + time_limit;
    RefPtr<Media::VideoFrame> frame;
    while (frame == nullptr && demuxer->seek_count() == 0 && MonotonicTime::now_coarse() < deadline) {
        auto output = producer->peek();
        if (output.status == Media::PipelineStatus::HaveData)
            frame = output.frame;
        else
            loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    }
    EXPECT_EQ(demuxer->seek_count(), 0u);
    if (frame == nullptr) {
        FAIL("The seek did not resolve on the queued output");
        return;
    }
    EXPECT_EQ(frame->timestamp(), sample_timestamps[0]);
}

// A decoder finishing output on its own threads wakes the decode thread at arbitrary points of its loops. Seeking back
// and forth through such a decoder must land on the frame covering each target every time, and never report the end
// of the stream or stop answering.
TEST_CASE(seeks_land_on_the_right_frame_while_output_arrives_asynchronously)
{
    auto& loop = never_destroyed_event_loop();
    auto withheld_outputs = make_ref_counted<WithheldOutputs>();
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(withheld_outputs);
    ScopeGuard stop_withholding = [] { WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(nullptr); };

    auto sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm"sv, NumericLimits<size_t>::max());
    VERIFY(sample_timestamps.size() > 10);
    auto expected_frame_timestamp_for = [&](AK::Duration target) {
        auto expected = sample_timestamps.first();
        for (auto timestamp : sample_timestamps) {
            if (timestamp <= target)
                expected = timestamp;
        }
        return expected;
    };

    auto producer = create_started_producer(loop, "./vp9_in_webm.webm"sv);
    AsynchronousOutputReleaser releaser { withheld_outputs };

    auto time_limit = AK::Duration::from_seconds(5);
    auto first_timestamp = sample_timestamps.first();
    auto last_timestamp = sample_timestamps.last();
    for (size_t seek_index = 0; seek_index < 100; seek_index++) {
        auto target = first_timestamp + AK::Duration::from_milliseconds(get_random_uniform((last_timestamp - first_timestamp).to_milliseconds()));
        producer->seek(target);

        // Like a sink, consume the frames that end before the target and show the first that does not.
        auto deadline = MonotonicTime::now_coarse() + time_limit;
        RefPtr<Media::VideoFrame> frame;
        while (MonotonicTime::now_coarse() < deadline) {
            auto output = producer->peek();
            if (output.status == Media::PipelineStatus::HaveData) {
                if (output.frame->end() > target) {
                    frame = output.frame;
                    break;
                }
                producer->consume();
                continue;
            }
            if (output.status == Media::PipelineStatus::Error) {
                FAIL(ByteString::formatted("Seek {} to {}ms ended in an error", seek_index, target.to_milliseconds()));
                return;
            }
            loop.pump(Core::EventLoop::WaitMode::PollForEvents);
        }
        if (frame == nullptr) {
            FAIL(ByteString::formatted("Seek {} to {}ms did not resolve", seek_index, target.to_milliseconds()));
            return;
        }
        if (frame->timestamp() != expected_frame_timestamp_for(target)) {
            FAIL(ByteString::formatted("Seek {} to {}ms resolved on the frame at {}ms instead of {}ms", seek_index, target.to_milliseconds(), frame->timestamp().to_milliseconds(), expected_frame_timestamp_for(target).to_milliseconds()));
            return;
        }
    }
}

// Seeking back to an earlier time within the frame of the last sample the demuxer read lets the demuxer keep its
// position, so the decoder will not output that frame again. The seek must still land on it.
TEST_CASE(a_seek_back_within_the_last_decoded_frame_lands_on_it)
{
    auto& loop = never_destroyed_event_loop();
    // A decoder that delays its output would hold back the last frame read before the demuxer blocks.
    auto withheld_outputs = make_ref_counted<WithheldOutputs>();
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(withheld_outputs);
    ScopeGuard stop_withholding = [] { WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(nullptr); };

    auto sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm"sv, 4);
    VERIFY(sample_timestamps.size() == 4);
    auto last_read_sample_timestamp = sample_timestamps[2];
    auto frame_interval_in_milliseconds = (sample_timestamps[3] - last_read_sample_timestamp).to_milliseconds();

    auto [inner_demuxer, track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
    auto demuxer = BlockingDemuxer::create(inner_demuxer, 3);
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, track));
    producer->set_error_handler([&](Media::DecoderError&& error) {
        FAIL(ByteString::formatted("An error occurred while decoding: {}", error.description()));
    });
    producer->seek(last_read_sample_timestamp + AK::Duration::from_milliseconds(frame_interval_in_milliseconds * 3 / 4));
    producer->start();
    AsynchronousOutputReleaser releaser { withheld_outputs };

    auto time_limit = AK::Duration::from_seconds(5);
    auto peek_frame = [&] -> RefPtr<Media::VideoFrame> {
        auto deadline = MonotonicTime::now_coarse() + time_limit;
        while (MonotonicTime::now_coarse() < deadline) {
            auto output = producer->peek();
            if (output.status == Media::PipelineStatus::HaveData)
                return output.frame;
            loop.pump(Core::EventLoop::WaitMode::PollForEvents);
        }
        return nullptr;
    };

    auto frame = peek_frame();
    if (frame == nullptr) {
        FAIL("The first seek did not resolve");
        return;
    }
    EXPECT_EQ(frame->timestamp(), last_read_sample_timestamp);
    if (!demuxer->wait_until_a_read_blocks(time_limit)) {
        FAIL("Timed out waiting for the decode thread to block on the demuxer");
        return;
    }

    producer->seek(last_read_sample_timestamp + AK::Duration::from_milliseconds(frame_interval_in_milliseconds / 4));
    demuxer->stop_blocking_reads();
    frame = peek_frame();
    if (frame == nullptr) {
        FAIL("The second seek did not resolve");
        return;
    }
    EXPECT_EQ(frame->timestamp(), last_read_sample_timestamp);
}

// The last sample of a reordered stream precedes its last frame, so after draining the decoder at the end, the
// demuxer's position is still before a seek back into the frame between them. The decoder already output that frame.
TEST_CASE(a_seek_back_into_a_frame_output_after_the_last_sample_lands_on_it)
{
    if (!has_h264_decoder())
        return;
    auto& loop = never_destroyed_event_loop();

    AK::Duration last_sample_timestamp;
    {
        auto [demuxer, track] = demuxer_and_video_track_for("./avc.mp4"sv);
        TRY_OR_FAIL(demuxer->create_context_for_track(track));
        while (true) {
            auto sample = demuxer->get_next_sample_for_track(track);
            if (sample.is_error())
                break;
            last_sample_timestamp = sample.value().presentation_timestamp();
        }
    }

    auto producer = create_started_producer(loop, "./avc.mp4"sv);
    auto time_limit = AK::Duration::from_seconds(10);
    auto start_time = MonotonicTime::now_coarse();
    RefPtr<Media::VideoFrame> last_frame;
    while (true) {
        auto output = producer->peek();
        if (output.status == Media::PipelineStatus::HaveData) {
            last_frame = output.frame;
            producer->consume();
        } else if (output.status == Media::PipelineStatus::EndOfStream) {
            break;
        }
        if (MonotonicTime::now_coarse() - start_time >= time_limit) {
            FAIL("Timed out decoding to the end of the stream");
            return;
        }
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    }
    VERIFY(last_frame != nullptr);
    VERIFY(last_frame->timestamp() > last_sample_timestamp);

    producer->seek(last_sample_timestamp + AK::Duration::from_milliseconds(10));
    auto frame = peek_frame_within_time_limit(*producer, loop, time_limit);
    if (frame == nullptr)
        FAIL("The seek did not resolve with a frame");
    else
        EXPECT_EQ(frame->timestamp(), last_sample_timestamp);
}

// A seek decodes the samples before its target only as references, so the decoder outputs none of them, and it skips
// those that nothing references. The demuxer's position is still before a second seek back to one of them.
TEST_CASE(a_seek_back_into_a_frame_decoded_only_as_a_reference_lands_on_it)
{
    if (!has_h264_decoder())
        return;
    auto& loop = never_destroyed_event_loop();

    // The first five samples in decode order are at 0, 160, 80, 40 and 120 ms, and those at 40 and 120 are not
    // referenced.
    auto [inner_demuxer, track] = demuxer_and_video_track_for("./avc.mp4"sv);
    auto demuxer = BlockingDemuxer::create(inner_demuxer, 5);
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, track));
    producer->set_error_handler([&](Media::DecoderError&& error) {
        FAIL(ByteString::formatted("An error occurred while decoding: {}", error.description()));
    });
    producer->seek(AK::Duration::from_milliseconds(330));
    producer->start();

    auto time_limit = AK::Duration::from_seconds(5);
    if (!demuxer->wait_until_a_read_blocks(time_limit)) {
        FAIL("Timed out waiting for the decode thread to block on the demuxer");
        return;
    }

    producer->seek(AK::Duration::from_milliseconds(130));
    demuxer->stop_blocking_reads();
    auto frame = peek_frame_within_time_limit(*producer, loop, time_limit);
    if (frame == nullptr)
        FAIL("The seek did not resolve with a frame");
    else
        EXPECT_EQ(frame->timestamp(), AK::Duration::from_milliseconds(120));
}

// A stream can grow after the demuxer reported its end, by which point the decoder was drained on that report.
// Nothing can be decoded from the samples that follow, so they are ignored rather than ending playback in an error.
// The decoder's references were made from the data that a seek invalidates, so it cannot continue from the demuxer's
// position even when the target is ahead of it.
TEST_CASE(a_seek_that_invalidates_held_data_moves_the_demuxer)
{
    auto& loop = never_destroyed_event_loop();
    auto sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm"sv, 4);
    VERIFY(sample_timestamps.size() == 4);

    auto [inner_demuxer, track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
    auto demuxer = BlockingDemuxer::create(inner_demuxer, 3);
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, track));
    producer->set_error_handler([&](Media::DecoderError&& error) {
        FAIL(ByteString::formatted("An error occurred while decoding: {}", error.description()));
    });
    producer->start();

    auto time_limit = AK::Duration::from_seconds(5);
    if (!demuxer->wait_until_a_read_blocks(time_limit)) {
        FAIL("Timed out waiting for the demuxer to block");
        return;
    }

    auto forced_seek_count_before_invalidation = demuxer->forced_seek_count();
    producer->seek(sample_timestamps[3], Media::InvalidateHeldData::Yes);
    demuxer->stop_blocking_reads();
    auto frame = take_frame_within_time_limit(*producer, loop, time_limit);
    if (frame == nullptr) {
        FAIL("Timed out waiting for the seek to resolve");
        return;
    }
    EXPECT_EQ(frame->timestamp(), sample_timestamps[3]);
    EXPECT_EQ(demuxer->forced_seek_count(), forced_seek_count_before_invalidation + 1);
}

// A suspended producer has released its decoder, so the decoder it creates to resume has to start from a keyframe, even
// when the demuxer could otherwise keep its position for the target.
TEST_CASE(resuming_from_suspension_partway_into_a_group_of_pictures_moves_the_demuxer)
{
    auto& loop = never_destroyed_event_loop();

    struct Sample {
        AK::Duration timestamp;
        bool is_keyframe;
    };
    Vector<Sample> samples;
    {
        auto [demuxer, track] = demuxer_and_video_track_for("./big_buck_bunny_5s.webm"sv);
        TRY_OR_FAIL(demuxer->create_context_for_track(track));
        while (true) {
            auto sample = demuxer->get_next_sample_for_track(track);
            if (sample.is_error())
                break;
            samples.append({ sample.value().presentation_timestamp(), sample.value().is_keyframe() });
        }
    }

    auto [inner_demuxer, track] = demuxer_and_video_track_for("./big_buck_bunny_5s.webm"sv);
    auto demuxer = BlockingDemuxer::create(inner_demuxer, NumericLimits<size_t>::max());
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, track, AK::Duration::from_milliseconds(20)));
    producer->set_error_handler([&](Media::DecoderError&& error) {
        FAIL(ByteString::formatted("An error occurred while decoding: {}", error.description()));
    });
    auto woken = false;
    producer->set_wake_handler([&] { woken = true; });
    // A wake can still be queued on the shared event loop once this test returns.
    ScopeGuard stop_handling_wakes = [&] { producer->set_wake_handler({}); };
    producer->start();

    // Left idle with its frame storage full, the producer suspends and wakes the consumer. Peeking counts as activity,
    // so only peek when woken.
    auto time_limit = AK::Duration::from_seconds(5);
    auto deadline = MonotonicTime::now_coarse() + time_limit;
    while (true) {
        while (!woken) {
            if (MonotonicTime::now_coarse() >= deadline) {
                FAIL("Timed out waiting for the producer to suspend");
                return;
            }
            loop.pump(Core::EventLoop::WaitMode::PollForEvents);
        }
        woken = false;
        if (producer->peek().status == Media::PipelineStatus::Suspended)
            break;
    }

    // Seek into the last sample of the group of pictures that the demuxer is partway into. Aim for the middle of it, since
    // the millisecond timestamps let the frame before it claim its first moment.
    auto next_sample_index = demuxer->samples_served();
    if (next_sample_index >= samples.size() || samples[next_sample_index].is_keyframe) {
        FAIL(ByteString::formatted("The producer suspended at sample {}, which doesn't continue a group of pictures", next_sample_index));
        return;
    }
    auto target_index = next_sample_index;
    while (target_index + 1 < samples.size() && !samples[target_index + 1].is_keyframe)
        target_index++;
    VERIFY(target_index + 1 < samples.size());
    auto target_sample_start = samples[target_index].timestamp.to_microseconds();
    auto target_sample_end = samples[target_index + 1].timestamp.to_microseconds();
    auto target = AK::Duration::from_microseconds((target_sample_start + target_sample_end) / 2);

    auto forced_seek_count_before_resuming = demuxer->forced_seek_count();
    size_t seek_count = 0;
    auto output = seek_to_resume_and_pump_until_woken_with_data(loop, *producer, target, seek_count);
    if (!output.has_value()) {
        FAIL("Timed out waiting for the seek to resolve");
        return;
    }
    producer->consume();
    EXPECT_EQ(output->frame->timestamp(), samples[target_index].timestamp);
    // The producer can suspend again before the test peeks, so each seek that resumes it forces one demuxer seek.
    EXPECT_EQ(demuxer->forced_seek_count(), forced_seek_count_before_resuming + seek_count);
}

// The frames a decoder produced before it lost its state are still good, so they stay available while decoding
// restarts from a keyframe, and decoding continues right after them.
TEST_CASE(frames_held_when_the_decoder_loses_its_state_stay_available)
{
    auto& loop = never_destroyed_event_loop();
    auto withheld_outputs = make_ref_counted<WithheldOutputs>();
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(withheld_outputs);
    ScopeGuard stop_withholding = [] { WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(nullptr); };

    auto sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm"sv, 6);
    VERIFY(sample_timestamps.size() == 6);
    size_t const samples_before_the_loss = 3;
    withheld_outputs->lose_state_instead_of_handing_out_output(samples_before_the_loss);

    auto [inner_demuxer, track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
    auto demuxer = BlockingDemuxer::create(inner_demuxer, samples_before_the_loss);
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, track));
    producer->set_error_handler([&](Media::DecoderError&& error) {
        FAIL(ByteString::formatted("An error occurred while decoding: {}", error.description()));
    });
    producer->start();
    AsynchronousOutputReleaser releaser { withheld_outputs };

    // The output that loses the state can't arrive until the demuxer has more to read.
    auto time_limit = AK::Duration::from_seconds(5);
    RefPtr<Media::VideoFrame> first_held_frame;
    auto start_time = MonotonicTime::now_coarse();
    while (MonotonicTime::now_coarse() - start_time < time_limit) {
        auto output = producer->peek();
        if (output.status == Media::PipelineStatus::HaveData) {
            first_held_frame = output.frame;
            break;
        }
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    }
    if (first_held_frame == nullptr) {
        FAIL("Timed out waiting for the first frame");
        return;
    }
    demuxer->stop_blocking_reads();
    start_time = MonotonicTime::now_coarse();
    while (!withheld_outputs->state_was_lost()) {
        if (MonotonicTime::now_coarse() - start_time >= time_limit) {
            FAIL("Timed out waiting for the decoder to lose its state");
            return;
        }
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    }

    for (size_t frame_index = 0; frame_index < sample_timestamps.size(); frame_index++) {
        auto frame = take_frame_within_time_limit(*producer, loop, time_limit);
        if (frame == nullptr) {
            FAIL(ByteString::formatted("Timed out waiting for frame {}", frame_index));
            return;
        }
        if (frame_index == 0)
            EXPECT(frame.ptr() == first_held_frame.ptr());
        EXPECT_EQ(frame->timestamp(), sample_timestamps[frame_index]);
    }
}

// When the decoder loses its state during a seek past the end, the seek is retried. Once the retry reaches the end
// without any output, the seek still has to clamp to the last frame.
TEST_CASE(a_seek_past_the_end_lands_on_the_last_frame_when_the_decoder_loses_its_state)
{
    auto& loop = never_destroyed_event_loop();
    auto withheld_outputs = make_ref_counted<WithheldOutputs>();
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(withheld_outputs);
    ScopeGuard stop_withholding = [] { WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(nullptr); };
    withheld_outputs->lose_state_at_end_of_stream();

    auto sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm"sv, NumericLimits<size_t>::max());
    VERIFY(!sample_timestamps.is_empty());
    auto [demuxer, track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, track));
    producer->set_error_handler([&](Media::DecoderError&& error) {
        FAIL(ByteString::formatted("An error occurred while decoding: {}", error.description()));
    });
    producer->seek(sample_timestamps.last() + AK::Duration::from_seconds(10));
    producer->start();
    AsynchronousOutputReleaser releaser { withheld_outputs };

    auto time_limit = AK::Duration::from_seconds(5);
    auto deadline = MonotonicTime::now_coarse() + time_limit;
    auto output = producer->peek();
    while (output.status != Media::PipelineStatus::HaveData && output.status != Media::PipelineStatus::EndOfStream) {
        if (MonotonicTime::now_coarse() >= deadline) {
            FAIL("Timed out waiting for the seek past the end to resolve");
            return;
        }
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
        output = producer->peek();
    }
    EXPECT(withheld_outputs->state_was_lost());
    EXPECT_EQ(output.status, Media::PipelineStatus::HaveData);
    if (output.frame != nullptr)
        EXPECT_EQ(output.frame->timestamp(), sample_timestamps.last());
}

// Leaves the producer holding the first frame while it restarts decoding after the decoder loses its state. The
// restart waits in the decoder until an output is released, which a seek can't interrupt.
static bool hold_the_first_frame_through_a_restart(WithheldOutputs& withheld_outputs, AK::Duration time_limit)
{
    withheld_outputs.lose_state_instead_of_handing_out_output(1);
    if (!withheld_outputs.wait_until_the_caller_waits_for_output(time_limit))
        return false;
    EXPECT(withheld_outputs.release_next());
    if (!withheld_outputs.wait_until_withheld_count_reaches(WithholdingVideoDecoder::MAXIMUM_WITHHELD_OUTPUTS, time_limit))
        return false;
    if (!withheld_outputs.wait_until_the_caller_waits_for_output(time_limit))
        return false;

    // The restart's keyframe seek flushes the decoder, which then fills back up.
    EXPECT(withheld_outputs.release_next());
    if (!withheld_outputs.wait_until_withheld_count_reaches(WithholdingVideoDecoder::MAXIMUM_WITHHELD_OUTPUTS, time_limit))
        return false;
    if (!withheld_outputs.wait_until_the_caller_waits_for_output(time_limit))
        return false;
    return withheld_outputs.state_was_lost();
}

TEST_CASE(a_seek_during_a_restart_lands_on_its_own_target)
{
    auto& loop = never_destroyed_event_loop();
    auto withheld_outputs = make_ref_counted<WithheldOutputs>();
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(withheld_outputs);
    ScopeGuard stop_withholding = [] { WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(nullptr); };

    auto sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm"sv, 11);
    VERIFY(sample_timestamps.size() == 11);
    auto producer = create_started_producer(loop, "./vp9_in_webm.webm"sv);

    auto time_limit = AK::Duration::from_seconds(5);
    if (!hold_the_first_frame_through_a_restart(withheld_outputs, time_limit)) {
        FAIL("Timed out waiting for a restart to wait in the decoder");
        return;
    }
    auto output = producer->peek();
    EXPECT_EQ(output.status, Media::PipelineStatus::HaveData);
    if (output.frame != nullptr)
        EXPECT_EQ(output.frame->timestamp(), sample_timestamps[0]);

    producer->seek(sample_timestamps[10]);
    AsynchronousOutputReleaser releaser { withheld_outputs };
    auto frame = take_frame_within_time_limit(*producer, loop, time_limit);
    if (frame == nullptr) {
        FAIL("Timed out waiting for the seek to resolve");
        return;
    }
    EXPECT_EQ(frame->timestamp(), sample_timestamps[10]);
}

// A seek that the main thread resolves from the held frames must not cancel a restart that the decoder still needs.
TEST_CASE(a_seek_resolved_from_held_frames_keeps_a_pending_restart)
{
    auto& loop = never_destroyed_event_loop();
    auto withheld_outputs = make_ref_counted<WithheldOutputs>();
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(withheld_outputs);
    ScopeGuard stop_withholding = [] { WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(nullptr); };

    auto sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm"sv, 11);
    VERIFY(sample_timestamps.size() == 11);
    auto producer = create_started_producer(loop, "./vp9_in_webm.webm"sv);

    auto time_limit = AK::Duration::from_seconds(5);
    if (!hold_the_first_frame_through_a_restart(withheld_outputs, time_limit)) {
        FAIL("Timed out waiting for a restart to wait in the decoder");
        return;
    }

    // The first seek can't resolve from the held frames, so it's pending when the second one resolves from them.
    producer->seek(sample_timestamps[10]);
    producer->seek(sample_timestamps[0]);
    auto frame = take_frame_within_time_limit(*producer, loop, time_limit);
    if (frame == nullptr) {
        FAIL("Timed out waiting for the held frame");
        return;
    }
    EXPECT_EQ(frame->timestamp(), sample_timestamps[0]);

    AsynchronousOutputReleaser releaser { withheld_outputs };
    for (size_t frame_index = 1; frame_index < 4; frame_index++) {
        frame = take_frame_within_time_limit(*producer, loop, time_limit);
        if (frame == nullptr) {
            FAIL(ByteString::formatted("Timed out waiting for frame {}", frame_index));
            return;
        }
        EXPECT_EQ(frame->timestamp(), sample_timestamps[frame_index]);
    }
}

TEST_CASE(samples_that_follow_a_transient_end_of_stream_are_ignored)
{
    auto& loop = never_destroyed_event_loop();
    auto [inner_demuxer, track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
    auto demuxer = ResumingDemuxer::create(inner_demuxer);
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, track));
    producer->set_error_handler([&](Media::DecoderError&& error) {
        FAIL(ByteString::formatted("An error occurred while decoding: {}", error.description()));
    });

    // A seek past the end reads the whole stream first, so the decoder is drained on the end of stream and the
    // demuxer has resumed by the time the seek settles on the last frame.
    producer->seek(AK::Duration::from_seconds(60));
    producer->start();

    auto time_limit = AK::Duration::from_seconds(10);
    auto frame = take_frame_within_time_limit(*producer, loop, time_limit);
    if (frame == nullptr) {
        FAIL("Timed out waiting for the last frame");
        return;
    }
    EXPECT(demuxer->resumed_sample_count() > 0);

    auto start_time = MonotonicTime::now_coarse();
    while (producer->peek().status != Media::PipelineStatus::EndOfStream) {
        if (MonotonicTime::now_coarse() - start_time >= time_limit) {
            FAIL("Timed out waiting for the end of the stream");
            return;
        }
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    }
}

// Frames the decoder still holds when the data runs out for good are drained out, without ending the stream.
TEST_CASE(frames_held_by_the_decoder_are_delivered_when_data_becomes_permanently_unavailable)
{
    auto& loop = never_destroyed_event_loop();
    auto withheld_outputs = make_ref_counted<WithheldOutputs>();
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(withheld_outputs);
    ScopeGuard stop_withholding = [] { WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(nullptr); };

    auto sample_timestamps = presentation_timestamps_of_first_samples("./vp9_in_webm.webm"sv, 3);
    auto [inner_demuxer, track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
    auto demuxer = BlockingDemuxer::create(inner_demuxer, sample_timestamps.size());
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, track));
    producer->set_error_handler([&](Media::DecoderError&& error) {
        FAIL(ByteString::formatted("An error occurred while decoding: {}", error.description()));
    });
    producer->start();

    auto time_limit = AK::Duration::from_seconds(5);
    if (!demuxer->wait_until_a_read_blocks(time_limit)) {
        FAIL("Timed out waiting for the decode thread to block on the demuxer");
        return;
    }
    EXPECT_EQ(withheld_outputs->withheld_count(), sample_timestamps.size());

    demuxer->make_blocked_samples_permanently_unavailable();
    if (!withheld_outputs->wait_until_the_caller_waits_for_output(time_limit)) {
        FAIL("Timed out waiting for the decode thread to drain the decoder");
        return;
    }
    while (withheld_outputs->release_next()) { }

    for (auto timestamp : sample_timestamps) {
        auto frame = take_frame_within_time_limit(*producer, loop, time_limit);
        if (frame == nullptr) {
            FAIL("Timed out waiting for a frame drained from the decoder");
            return;
        }
        EXPECT_EQ(frame->timestamp(), timestamp);
    }

    auto deadline = MonotonicTime::now() + AK::Duration::from_milliseconds(200);
    while (MonotonicTime::now() < deadline) {
        auto status = producer->peek().status;
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
        if (status != Media::PipelineStatus::Pending) {
            FAIL(ByteString::formatted("Unexpected status {}", status));
            break;
        }
    }

    // The drained decoder has to start over, so the next seek moves the demuxer.
    auto seek_count = demuxer->seek_count();
    auto forced_seek_count = demuxer->forced_seek_count();
    producer->seek(sample_timestamps.last() + AK::Duration::from_seconds(10));
    auto seek_deadline = MonotonicTime::now() + time_limit;
    while (demuxer->seek_count() == seek_count && MonotonicTime::now() < seek_deadline)
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT(demuxer->seek_count() > seek_count);
    EXPECT(demuxer->forced_seek_count() > forced_seek_count);
}

TEST_CASE(video_producer_seeks_while_frames_are_held)
{
    auto& loop = never_destroyed_event_loop();

    auto stream = load_test_file("vp9_oob_blocks.webm"sv);
    auto demuxer = create_demuxer(stream);
    auto tracks = TRY_OR_FAIL(demuxer->get_tracks_for_type(Media::TrackType::Video));
    VERIFY(!tracks.is_empty());

    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, tracks[0]));
    producer->start();

    auto pull_next_frame = [&]() -> RefPtr<Media::VideoFrame> {
        auto time_limit = AK::Duration::from_seconds(10);
        auto start_time = MonotonicTime::now_coarse();
        while (MonotonicTime::now_coarse() - start_time < time_limit) {
            if (auto output = producer->peek(); output.frame != nullptr) {
                producer->consume();
                return output.frame;
            }
            loop.pump(Core::EventLoop::WaitMode::PollForEvents);
        }
        return nullptr;
    };

    // Hold a displaying sink's worth of frames plus a lagging media element reference, so the
    // seek below must decode towards its target while these frame pool slots stay occupied.
    Vector<NonnullRefPtr<Media::VideoFrame>> held_frames;
    for (int i = 0; i < 3; i++) {
        auto frame = pull_next_frame();
        if (frame == nullptr) {
            FAIL("Timed out pulling the initial frames");
            return;
        }
        held_frames.append(frame.release_nonnull());
    }

    // Give the producer time to fill its decode-ahead queue behind the held frames.
    auto fill_until = MonotonicTime::now_coarse() + AK::Duration::from_milliseconds(250);
    while (MonotonicTime::now_coarse() < fill_until)
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);

    producer->seek(AK::Duration::from_seconds(2));

    if (pull_next_frame() == nullptr)
        FAIL("The seek did not resolve; the producer is likely starved of frame pool slots");
}

TEST_CASE(video_producer_seeks_past_the_end_resolve_within_queued_data)
{
    auto& loop = never_destroyed_event_loop();

    auto stream = load_test_file("vp9_oob_blocks.webm"sv);
    auto demuxer = create_demuxer(stream);
    auto tracks = TRY_OR_FAIL(demuxer->get_tracks_for_type(Media::TrackType::Video));
    VERIFY(!tracks.is_empty());

    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, tracks[0]));
    producer->start();

    auto pump_until = [&](auto condition) {
        auto deadline = MonotonicTime::now_coarse() + AK::Duration::from_seconds(5);
        while (MonotonicTime::now_coarse() < deadline) {
            if (condition())
                return true;
            loop.pump(Core::EventLoop::WaitMode::PollForEvents);
        }
        return false;
    };

    auto past_end = AK::Duration::from_seconds(100);
    producer->seek(past_end);
    EXPECT(pump_until([&] { return producer->peek().status == Media::PipelineStatus::HaveData; }));

    // Give the decode loop time to observe the demuxer's end of stream behind the queued final frame.
    auto fill_until = MonotonicTime::now_coarse() + AK::Duration::from_milliseconds(250);
    while (MonotonicTime::now_coarse() < fill_until)
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);

    // Nothing exists beyond the queued final frame for the demuxer to re-emit, so a further seek past
    // the end must resolve with the queued frame instead of discarding it.
    producer->seek(past_end + AK::Duration::from_seconds(1));
    auto output = producer->peek();
    EXPECT_EQ(output.status, Media::PipelineStatus::HaveData);
    EXPECT(output.frame != nullptr);
    producer->consume();
    EXPECT(pump_until([&] { return producer->peek().status == Media::PipelineStatus::EndOfStream; }));

    // With the final frame consumed, nothing downstream is guaranteed to still hold it, so a later seek past the
    // end re-emits that same frame before reporting end of stream again.
    producer->seek(past_end + AK::Duration::from_seconds(2));
    auto re_emitted = producer->peek();
    EXPECT_EQ(re_emitted.status, Media::PipelineStatus::HaveData);
    EXPECT(re_emitted.frame.ptr() == output.frame.ptr());
    producer->consume();
    EXPECT_EQ(producer->peek().status, Media::PipelineStatus::EndOfStream);
}

TEST_CASE(video_producer_auto_suspends_and_resumes_only_from_a_seek)
{
    auto& loop = never_destroyed_event_loop();

    auto stream = load_test_file("big_buck_bunny_5s.webm"sv);
    auto demuxer = create_demuxer(stream);
    auto tracks = TRY_OR_FAIL(demuxer->get_tracks_for_type(Media::TrackType::Video));
    VERIFY(!tracks.is_empty());

    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, tracks[0], SHORT_AUTO_SUSPEND_TIMEOUT));
    producer->start();

    EXPECT(pump_until(loop, [&] { return has_data_or_already_suspended(producer->peek().status); }));

    // Left idle, the producer suspends. The checking peeks are spaced wider than the idle timeout
    // so they cannot defer it indefinitely.
    EXPECT(pump_until(loop, [&] {
        sleep_past_the_idle_timeout();
        return producer->peek().status == Media::PipelineStatus::Suspended;
    }));

    // Peeking and consuming must not resume a suspended producer.
    for (int i = 0; i < 5; i++) {
        EXPECT_EQ(producer->peek().status, Media::PipelineStatus::Suspended);
        producer->consume();
    }
    sleep_past_the_idle_timeout();
    loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(producer->peek().status, Media::PipelineStatus::Suspended);

    // A seek resumes decoding and wakes the waiting consumer.
    EXPECT(seek_to_resume_and_pump_until_woken_with_data(loop, *producer, AK::Duration::zero()).has_value());
}

TEST_CASE(video_producer_suspended_before_starting_reads_nothing_until_a_seek)
{
    auto& loop = never_destroyed_event_loop();

    auto [inner_demuxer, track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
    auto demuxer = BlockingDemuxer::create(inner_demuxer, NumericLimits<size_t>::max());
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, track, SHORT_AUTO_SUSPEND_TIMEOUT));

    bool woken = false;
    producer->set_wake_handler([&] { woken = true; });
    // A wake can still be queued on the shared event loop once this test returns.
    ScopeGuard stop_handling_wakes = [&] { producer->set_wake_handler({}); };
    producer->suspend();
    EXPECT_EQ(producer->peek().status, Media::PipelineStatus::Suspended);
    EXPECT(pump_until(loop, [&] { return woken; }));

    sleep_past_the_idle_timeout();
    loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(producer->peek().status, Media::PipelineStatus::Suspended);
    EXPECT_EQ(demuxer->samples_served(), 0u);

    EXPECT(seek_to_resume_and_pump_until_woken_with_data(loop, *producer, AK::Duration::zero()).has_value());
    EXPECT(demuxer->samples_served() > 0);
}

// A producer suspended at the end of its stream no longer reports that end, which may be stale for a new consumer.
TEST_CASE(video_producer_suspended_at_the_end_of_its_stream_waits_for_a_seek)
{
    auto& loop = never_destroyed_event_loop();

    auto [demuxer, track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, track));
    producer->start();
    EXPECT(pump_until(loop, [&] {
        auto output = producer->peek();
        if (output.frame != nullptr)
            producer->consume();
        return output.status == Media::PipelineStatus::EndOfStream;
    }));

    bool woken = false;
    producer->set_wake_handler([&] { woken = true; });
    ScopeGuard stop_handling_wakes = [&] { producer->set_wake_handler({}); };
    producer->suspend();
    EXPECT_EQ(producer->peek().status, Media::PipelineStatus::Suspended);
    EXPECT(pump_until(loop, [&] { return woken; }));
    sleep_past_the_idle_timeout();
    loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(producer->peek().status, Media::PipelineStatus::Suspended);

    EXPECT(seek_to_resume_and_pump_until_woken_with_data(loop, *producer, AK::Duration::zero()).has_value());
}

TEST_CASE(video_producer_suspended_during_a_blocked_read_stops_reading)
{
    auto& loop = never_destroyed_event_loop();

    auto [inner_demuxer, track] = demuxer_and_video_track_for("./vp9_in_webm.webm"sv);
    auto demuxer = BlockingDemuxer::create(inner_demuxer, 3);
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, track));
    producer->start();
    EXPECT(demuxer->wait_until_a_read_blocks(AK::Duration::from_seconds(5)));

    producer->suspend();
    EXPECT_EQ(producer->peek().status, Media::PipelineStatus::Suspended);
    auto samples_served = demuxer->samples_served();
    demuxer->stop_blocking_reads();
    sleep_past_the_idle_timeout();
    loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(demuxer->samples_served(), samples_served);
    EXPECT_EQ(producer->peek().status, Media::PipelineStatus::Suspended);
}

// A seek requested before the suspension is not one that the consumer is still waiting for.
TEST_CASE(video_producer_suspended_with_a_seek_pending_drops_that_seek)
{
    auto& loop = never_destroyed_event_loop();

    auto stream = load_test_file("big_buck_bunny_5s.webm"sv);
    auto demuxer = create_demuxer(stream);
    auto tracks = TRY_OR_FAIL(demuxer->get_tracks_for_type(Media::TrackType::Video));
    VERIFY(!tracks.is_empty());
    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, tracks[0]));
    producer->start();
    EXPECT(pump_until(loop, [&] { return producer->peek().status == Media::PipelineStatus::HaveData; }));

    producer->seek(AK::Duration::from_seconds(3));
    producer->suspend();
    EXPECT_EQ(producer->peek().status, Media::PipelineStatus::Suspended);
    sleep_past_the_idle_timeout();
    loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(producer->peek().status, Media::PipelineStatus::Suspended);

    auto output = seek_to_resume_and_pump_until_woken_with_data(loop, *producer, AK::Duration::zero());
    if (!output.has_value()) {
        FAIL("Expected data after seeking");
        return;
    }
    EXPECT(output->frame->timestamp() < AK::Duration::from_seconds(1));
}

TEST_CASE(video_producer_suspends_while_frames_are_held_and_wakes_the_consumer)
{
    auto& loop = never_destroyed_event_loop();

    auto stream = load_test_file("big_buck_bunny_5s.webm"sv);
    auto demuxer = create_demuxer(stream);
    auto tracks = TRY_OR_FAIL(demuxer->get_tracks_for_type(Media::TrackType::Video));
    VERIFY(!tracks.is_empty());

    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, tracks[0], SHORT_AUTO_SUSPEND_TIMEOUT));
    producer->start();

    // Hold every frame pool slot so the decoder parks waiting for a free slot, as it would behind
    // a paused sink holding frames downstream.
    Vector<NonnullRefPtr<Media::VideoFrame>> held_frames;
    EXPECT(pump_until(loop, [&] {
        auto output = producer->peek();
        if (output.frame != nullptr) {
            held_frames.append(output.frame.release_nonnull());
            producer->consume();
        }
        return held_frames.size() == Media::VideoFramePool::MAX_SLOT_COUNT;
    }));

    // The queue is drained, so the last observed status is a waiting one and entering suspension
    // must dispatch a wake.
    EXPECT_EQ(producer->peek().status, Media::PipelineStatus::Pending);
    // Run any wake dispatch still queued from draining the frames above, so the wait below only
    // observes the wake dispatched by entering suspension.
    loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    bool woken = false;
    producer->set_wake_handler([&] { woken = true; });
    // A wake can still be queued on the shared event loop once this test returns.
    ScopeGuard stop_handling_wakes = [&] { producer->set_wake_handler({}); };
    EXPECT(pump_until(loop, [&] { return woken; }));
    EXPECT_EQ(producer->peek().status, Media::PipelineStatus::Suspended);
}

TEST_CASE(a_suspended_video_producer_describes_no_decoder_until_it_resumes)
{
    auto& loop = never_destroyed_event_loop();

    auto stream = load_test_file("big_buck_bunny_5s.webm"sv);
    auto demuxer = create_demuxer(stream);
    auto tracks = TRY_OR_FAIL(demuxer->get_tracks_for_type(Media::TrackType::Video));
    VERIFY(!tracks.is_empty());

    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, tracks[0]));
    producer->set_reports_debug_info(true);
    producer->start();

    auto expect_decoding_described = [&] {
        auto info = producer->debug_info();
        EXPECT(!info.decoding.is_suspended);
        EXPECT(info.decoding.decoder_name.has_value());
        EXPECT(info.decoding.codec.has_value());
        EXPECT(info.last_frame.has_value());
    };

    EXPECT(pump_until(loop, [&] { return producer->peek().status == Media::PipelineStatus::HaveData; }));
    expect_decoding_described();

    // The producer reports itself suspended at once, but releases its decoder once its decode thread gets to it.
    producer->suspend();
    EXPECT(pump_until(loop, [&] { return producer->debug_info().decoding.is_suspended; }));
    auto info = producer->debug_info();
    EXPECT(info.decoding.is_suspended);
    EXPECT(!info.decoding.decoder_name.has_value());
    EXPECT(!info.decoding.codec.has_value());
    EXPECT(!info.last_frame.has_value());

    EXPECT(seek_to_resume_and_pump_until_woken_with_data(loop, *producer, AK::Duration::zero()).has_value());
    expect_decoding_described();
}
