/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/GenericShorthands.h>
#include <AK/ScopeGuard.h>
#include <LibMedia/LiveDemuxer.h>
#include <LibMediaCodecs/Codecs/NALUnit.h>
#include <LibMediaCodecs/Codecs/RawYUV.h>

namespace Media {

static constexpr AK::Duration AUDIO_BLOCK_DURATION = AK::Duration::from_milliseconds(10);
static constexpr AK::Duration DEFAULT_VIDEO_FRAME_DURATION = AK::Duration::from_milliseconds(33);
static constexpr AK::Duration MAXIMUM_VIDEO_FRAME_DURATION = AK::Duration::from_milliseconds(200);

NonnullRefPtr<LiveDemuxer> LiveDemuxer::create_for_audio(u64 track_identifier, Audio::SampleSpecification sample_specification, Utf16String const& label)
{
    VERIFY(sample_specification.is_valid());
    Track track { TrackType::Audio, track_identifier, Track::Kind::Main, label, {} };
    track.set_audio_data({ .sample_specification = sample_specification });
    return adopt_ref(*new LiveDemuxer(move(track)));
}

NonnullRefPtr<LiveDemuxer> LiveDemuxer::create_for_video(u64 track_identifier, Utf16String const& label)
{
    Track track { TrackType::Video, track_identifier, Track::Kind::Main, label, {} };
    return adopt_ref(*new LiveDemuxer(move(track)));
}

LiveDemuxer::LiveDemuxer(Track track)
    : m_track(move(track))
    , m_event_loop(Core::EventLoop::current_weak())
{
    // A live track's duration is unknown until it ends. Nothing of it is buffered, as only its present is played.
    m_scan_state.duration = AK::Duration::max();
    m_scan_state.track_buffered_ranges.append({ .track_identifier = m_track.identifier(), .time_ranges = {}, .reached_end_of_stream = false });
}

LiveDemuxer::~LiveDemuxer() = default;

void LiveDemuxer::set_time_reader(MediaTimeReader time_reader)
{
    MutexLocker locker { m_mutex };
    m_time_reader = move(time_reader);
    m_clock_anchor.clear();
    m_data_changed.broadcast();
}

AK::Duration LiveDemuxer::timestamp_of_while_locked(MonotonicTime captured_at)
{
    // The anchor is taken again until the clock is seen advancing, since a stopped clock says nothing of where it will
    // be when it starts.
    if (!m_clock_anchor.has_value() || !m_clock_anchor->is_advancing) {
        auto now = MonotonicTime::now();
        auto time_state = m_time_reader.has_value() ? m_time_reader->time_state(now) : MediaTimeReader::TimeState {};
        m_clock_anchor = ClockAnchor { .monotonic_time = now, .time = time_state.time, .is_advancing = time_state.is_advancing };
    }
    auto timestamp = m_clock_anchor->time + (captured_at - m_clock_anchor->monotonic_time) + PLAYBACK_DELAY;
    return max(timestamp, AK::Duration::zero());
}

i64 LiveDemuxer::frame_index_at(AK::Duration time) const
{
    return time.to_time_units(1, m_track.audio_data().sample_specification.sample_rate());
}

AK::Duration LiveDemuxer::time_at_frame_index(i64 frame_index) const
{
    return AK::Duration::from_time_units(frame_index, 1, m_track.audio_data().sample_specification.sample_rate());
}

bool LiveDemuxer::is_too_far_past_the_live_position(MonotonicTime captured_at)
{
    auto live_position = MonotonicTime::now() - PLAYBACK_DELAY;
    return captured_at > live_position + MAXIMUM_TIME_PAST_THE_LIVE_POSITION;
}

void LiveDemuxer::drop_media_before_the_live_position_while_locked()
{
    // What was captured before the live position can no longer be shown, except to decode the frames after it. So
    // everything before the last keyframe captured by then is let go of. For audio, every block is a keyframe.
    auto live_position = MonotonicTime::now() - PLAYBACK_DELAY;
    if (m_track.type() == TrackType::Audio) {
        while (m_pending_audio.size() >= 2 && m_pending_audio[1].captured_at <= live_position)
            m_pending_audio.take_first();
        return;
    }

    Optional<size_t> last_keyframe_index;
    for (size_t i = 0; i < m_video_frames.size(); i++) {
        if (m_video_frames[i].captured_at > live_position)
            break;
        if (has_flag(m_video_frames[i].flags, FrameFlags::Keyframe))
            last_keyframe_index = i;
    }
    if (last_keyframe_index.has_value() && last_keyframe_index.value() > 0)
        m_video_frames.remove(0, last_keyframe_index.value());
}

void LiveDemuxer::set_read_is_blocked_while_locked(bool blocked)
{
    if (m_read_is_blocked == blocked)
        return;
    m_read_is_blocked = blocked;
    if (m_read_blocked_change_handler)
        m_read_blocked_change_handler(blocked ? ReadBlocked::Yes : ReadBlocked::No);
}

void LiveDemuxer::push_audio(ReadonlyBytes interleaved_samples, MonotonicTime captured_at)
{
    VERIFY(m_track.type() == TrackType::Audio);
    auto channel_count = m_track.audio_data().sample_specification.channel_count();
    auto frame_count = interleaved_samples.size() / (sizeof(float) * channel_count);
    if (frame_count == 0)
        return;

    MutexLocker locker { m_mutex };
    if (m_ended || is_too_far_past_the_live_position(captured_at))
        return;

    m_given_media_captured_until = captured_at + AK::Duration::from_time_units(frame_count, 1, m_track.audio_data().sample_specification.sample_rate());
    PendingAudio pending { .captured_at = captured_at, .samples = {}, .frames_taken = 0 };
    pending.samples.resize(frame_count * channel_count);
    __builtin_memcpy(pending.samples.data(), interleaved_samples.data(), pending.samples.size() * sizeof(float));
    m_pending_audio.append(move(pending));
    drop_media_before_the_live_position_while_locked();
    set_read_is_blocked_while_locked(false);
    m_data_changed.broadcast();
}

void LiveDemuxer::request_keyframe_again_while_locked()
{
    // Each frame that arrives while a keyframe is awaited asks again, in case the request went nowhere, so these are
    // spaced out.
    if (m_last_keyframe_request_time.has_value() && MonotonicTime::now() - m_last_keyframe_request_time.value() < KEYFRAME_REQUEST_INTERVAL)
        return;
    request_keyframe_while_locked();
}

void LiveDemuxer::request_keyframe_while_locked()
{
    if (m_keyframe_request_is_pending)
        return;
    auto event_loop = m_event_loop->take();
    if (!event_loop)
        return;
    m_keyframe_request_is_pending = true;
    m_last_keyframe_request_time = MonotonicTime::now();
    event_loop->deferred_invoke([self = NonnullRefPtr { *this }] {
        {
            MutexLocker locker { self->m_mutex };
            self->m_keyframe_request_is_pending = false;
            if (!self->m_waiting_for_keyframe)
                return;
        }
        if (self->on_keyframe_needed)
            self->on_keyframe_needed();
    });
}

void LiveDemuxer::push_video_frame(CodecID codec_id, FrameFlags flags, MonotonicTime captured_at, FixedArray<u8> data)
{
    VERIFY(m_track.type() == TrackType::Video);
    VERIFY(track_type_from_codec_id(codec_id) == TrackType::Video);
    MutexLocker locker { m_mutex };
    if (m_ended)
        return;
    if (is_too_far_past_the_live_position(captured_at)) {
        // The frames after this one can't be decoded without it.
        m_waiting_for_keyframe = true;
        request_keyframe_again_while_locked();
        return;
    }

    if (first_is_one_of(codec_id, CodecID::H264, CodecID::H265))
        data = Codecs::length_prefixed_frame_from_annex_b(data.span());
    follow_video_format_while_locked(codec_id, data.span());
    auto codec_configuration = m_video_codec_configuration;

    auto is_keyframe = has_flag(flags, FrameFlags::Keyframe);
    Optional<Gfx::IntSize> keyframe_size;
    if (is_keyframe)
        keyframe_size = m_video_format_tracker->picture_size();

    if (!m_enabled) {
        // A disabled track shows black, at the size that its keyframes say its pictures are.
        if (keyframe_size.has_value()) {
            note_video_size_while_locked(keyframe_size.value());
            if (keyframe_size != m_black_frame_size)
                queue_black_frame_while_locked(captured_at);
        }
        return;
    }

    if (m_waiting_for_keyframe) {
        // Decoding starts from a keyframe whose headers have said what the decoder needs to know, such as the
        // parameter sets that it refers to.
        if (!is_keyframe || !codec_configuration) {
            request_keyframe_again_while_locked();
            return;
        }
        m_waiting_for_keyframe = false;
        // The keyframe answered the requests so far, so the next time one is needed, it is asked for at once.
        m_last_keyframe_request_time.clear();
    }

    if (keyframe_size.has_value())
        note_video_size_while_locked(keyframe_size.value());
    if (!m_video_track_is_known) {
        VERIFY(is_keyframe);
        m_video_track_is_known = true;
    }
    queue_video_frame_while_locked({ .codec_id = codec_id, .flags = flags, .captured_at = captured_at, .duration = {}, .data = move(data), .codec_configuration = move(codec_configuration) });
}

void LiveDemuxer::note_video_size_while_locked(Gfx::IntSize size)
{
    if (!m_video_track_is_known)
        m_track.set_video_data({ .pixel_width = static_cast<u64>(size.width()), .pixel_height = static_cast<u64>(size.height()), .color_metadata = {}, .has_alpha_coded_beside_pictures = false });
    m_video_track_is_known = true;
    m_video_size = size;
}

void LiveDemuxer::queue_video_frame_while_locked(PendingVideoFrame frame)
{
    frame.duration = DEFAULT_VIDEO_FRAME_DURATION;
    if (m_last_video_captured_at.has_value() && frame.captured_at > m_last_video_captured_at.value())
        frame.duration = min(frame.captured_at - m_last_video_captured_at.value(), MAXIMUM_VIDEO_FRAME_DURATION);
    auto captured_at = frame.captured_at;
    auto duration = frame.duration;
    if (!append_video_frame_while_locked(move(frame)))
        return;
    m_last_video_captured_at = captured_at;
    m_given_media_captured_until = captured_at + duration;
}

bool LiveDemuxer::append_video_frame_while_locked(PendingVideoFrame frame)
{
    if (m_video_frames.size() >= MAXIMUM_QUEUED_VIDEO_FRAMES) {
        // Nothing is reading, so only the frames from here on are worth keeping.
        m_video_frames.clear();
        if (!has_flag(frame.flags, FrameFlags::Keyframe)) {
            m_waiting_for_keyframe = true;
            request_keyframe_while_locked();
            return false;
        }
    }

    m_video_frames.append(move(frame));
    drop_media_before_the_live_position_while_locked();
    set_read_is_blocked_while_locked(false);
    m_data_changed.broadcast();
    return true;
}

void LiveDemuxer::queue_black_frame_while_locked(MonotonicTime captured_at)
{
    if (!m_video_size.has_value())
        return;
    Codecs::RawYUVFormat format {
        .size = m_video_size.value(),
        .bit_depth = 8,
        .subsampling = Subsampling::yuv420(),
        .cicp = { ColorPrimaries::BT709, TransferCharacteristics::BT709, MatrixCoefficients::BT709, VideoFullRangeFlag::Studio },
    };
    m_black_frame_size = m_video_size;
    auto configuration = adopt_ref(*new CodecConfiguration(format.to_configuration()));
    // A raw frame without data is black, which the decoder fills in. It lasts until another frame replaces it, so that
    // a seek or a display that has fallen behind can't pass it by while nothing comes after it. It isn't media that the
    // track gave, so the track's end doesn't wait for it.
    (void)append_video_frame_while_locked({ .codec_id = CodecID::RawYUV, .flags = FrameFlags::Keyframe, .captured_at = captured_at, .duration = AK::Duration::max(), .data = {}, .codec_configuration = move(configuration) });
}

void LiveDemuxer::set_enabled(bool enabled, Optional<Gfx::IntSize> picture_size)
{
    MutexLocker locker { m_mutex };
    // Disabled audio arrives as silence already.
    if (m_track.type() != TrackType::Video || m_ended) {
        m_enabled = enabled;
        return;
    }
    if (picture_size.has_value()) {
        note_video_size_while_locked(picture_size.value());
        m_data_changed.broadcast();
    }
    if (m_enabled == enabled) {
        if (!enabled && m_video_size != m_black_frame_size)
            queue_black_frame_while_locked(MonotonicTime::now() - PLAYBACK_DELAY);
        return;
    }
    m_enabled = enabled;

    if (enabled) {
        m_black_frame_size.clear();
        m_waiting_for_keyframe = true;
        request_keyframe_while_locked();
        return;
    }
    // What the track gave before it was disabled isn't shown anymore, and the black frame is shown from now on.
    m_video_frames.clear();
    queue_black_frame_while_locked(MonotonicTime::now() - PLAYBACK_DELAY);
}

void LiveDemuxer::follow_video_format_while_locked(CodecID codec_id, ReadonlyBytes data)
{
    if (!m_video_format_tracker || m_video_format_tracker->codec_id() != codec_id) {
        m_video_format_tracker = MUST(Codecs::StreamFormatTracker::create(ParsedCodec { codec_id }, {}));
        m_video_codec_configuration = nullptr;
    }
    // A frame whose headers can't be read still goes to the decoder, which decides what to do with it.
    auto format_changed = m_video_format_tracker->apply_frame_data(data);
    if (format_changed.is_error() || !format_changed.value())
        return;
    // The decoder is configured anew for each new configuration, so an unchanged one is kept.
    auto record = m_video_format_tracker->configuration_record();
    if (record.has_value() && (!m_video_codec_configuration || m_video_codec_configuration->data.span() != record.value().span()))
        m_video_codec_configuration = adopt_ref(*new CodecConfiguration(record.release_value()));
}

void LiveDemuxer::end()
{
    AK::Duration end_time;
    {
        MutexLocker locker { m_mutex };
        if (m_ended)
            return;
        m_ended = true;
        // A track that was given nothing ends as if its last media had been captured as it ended.
        end_time = timestamp_of_while_locked(m_given_media_captured_until.value_or(MonotonicTime::now()));
        set_read_is_blocked_while_locked(false);
        m_data_changed.broadcast();
    }

    // The media that was given is reported as reaching the end time, so that playback knows when the track has played
    // out without having to decode it.
    TimeRanges given_media;
    given_media.add_range(AK::Duration::zero(), end_time);
    m_scan_state.reached_end_of_stream = true;
    m_scan_state.track_buffered_ranges[0].time_ranges = move(given_media);
    m_scan_state.track_buffered_ranges[0].reached_end_of_stream = true;
    if (m_scan_state_change_handler)
        m_scan_state_change_handler(TimeRanges {});
}

DecoderErrorOr<void> LiveDemuxer::create_context_for_track(Track const& track)
{
    VERIFY(track == m_track);
    return {};
}

DecoderErrorOr<Vector<Track>> LiveDemuxer::get_tracks_for_type(TrackType type)
{
    Vector<Track> tracks;
    if (type != m_track.type())
        return tracks;

    MutexLocker locker { m_mutex };
    while (m_track.type() == TrackType::Video && !m_video_track_is_known && !m_ended && !m_aborted.load())
        m_data_changed.wait();
    tracks.append(m_track);
    return tracks;
}

DecoderErrorOr<Optional<Track>> LiveDemuxer::get_preferred_track_for_type(TrackType type)
{
    if (type != m_track.type())
        return Optional<Track> {};
    MutexLocker locker { m_mutex };
    return Optional<Track> { m_track };
}

DecoderErrorOr<CodedFrame> LiveDemuxer::get_next_sample_for_track(Track const& track)
{
    VERIFY(track == m_track);
    if (m_track.type() == TrackType::Audio)
        return get_next_audio_block();
    return get_next_video_frame();
}

DecoderErrorOr<CodedFrame> LiveDemuxer::get_next_audio_block()
{
    auto sample_rate = m_track.audio_data().sample_specification.sample_rate();
    auto channel_count = m_track.audio_data().sample_specification.channel_count();
    auto block_frame_count = static_cast<size_t>(max<i64>(1, frame_index_at(AUDIO_BLOCK_DURATION)));

    MutexLocker locker { m_mutex };
    ScopeGuard unblock = [&] { set_read_is_blocked_while_locked(false); };
    while (true) {
        if (m_aborted.load())
            return DecoderError::with_description(DecoderErrorCategory::Aborted, "Read aborted"sv);

        if (!m_pending_audio.is_empty()) {
            auto& pending = m_pending_audio.first();
            auto frames_left = (pending.samples.size() / channel_count) - pending.frames_taken;
            auto frame_count = min(frames_left, block_frame_count);
            auto captured_at = pending.captured_at + AK::Duration::from_time_units(static_cast<i64>(pending.frames_taken), 1, sample_rate);

            // Audio that nearly follows on from the audio before it goes right after it, so that jitter in capture
            // times leaves neither small gaps nor small overlaps.
            auto start_frame_index = frame_index_at(timestamp_of_while_locked(captured_at));
            if (m_next_audio_frame_index.has_value() && abs(start_frame_index - m_next_audio_frame_index.value()) <= frame_index_at(AUDIO_CONTIGUITY_TOLERANCE))
                start_frame_index = m_next_audio_frame_index.value();
            m_next_audio_frame_index = start_frame_index + static_cast<i64>(frame_count);

            auto data = MUST(FixedArray<u8>::create(frame_count * channel_count * sizeof(float)));
            __builtin_memcpy(data.data(), pending.samples.data() + (pending.frames_taken * channel_count), data.size());
            pending.frames_taken += frame_count;
            if (pending.frames_taken * channel_count == pending.samples.size())
                m_pending_audio.take_first();

            // PCM needs no configuration data, but the first frame must still start a decode sequence.
            Optional<FixedArray<u8>> codec_configuration;
            if (m_needs_codec_configuration) {
                m_needs_codec_configuration = false;
                codec_configuration = FixedArray<u8> {};
            }
            auto timestamp = time_at_frame_index(start_frame_index);
            auto duration = time_at_frame_index(start_frame_index + static_cast<i64>(frame_count)) - timestamp;
            return CodedFrame(CodecID::F32LE, timestamp, timestamp, duration, FrameFlags::Keyframe, move(data), move(codec_configuration));
        }

        if (m_ended)
            return DecoderError::with_description(DecoderErrorCategory::EndOfStream, "End of stream"sv);
        set_read_is_blocked_while_locked(true);
        m_data_changed.wait();
    }
}

DecoderErrorOr<CodedFrame> LiveDemuxer::get_next_video_frame()
{
    MutexLocker locker { m_mutex };
    ScopeGuard unblock = [&] { set_read_is_blocked_while_locked(false); };
    while (true) {
        if (m_aborted.load())
            return DecoderError::with_description(DecoderErrorCategory::Aborted, "Read aborted"sv);
        if (!m_video_frames.is_empty()) {
            auto pending = m_video_frames.take_first();
            auto timestamp = timestamp_of_while_locked(pending.captured_at);
            // Frames are decoded in the order that they arrive, so their timestamps have to say the same.
            if (m_last_video_timestamp.has_value() && timestamp <= m_last_video_timestamp.value())
                timestamp = m_last_video_timestamp.value() + AK::Duration::from_microseconds(1);
            m_last_video_timestamp = timestamp;

            CodedFrame frame { pending.codec_id, timestamp, timestamp, pending.duration, pending.flags, move(pending.data) };
            if (m_needs_codec_configuration || pending.codec_id != m_last_read_codec_id || pending.codec_configuration != m_last_read_codec_configuration) {
                m_needs_codec_configuration = false;
                m_last_read_codec_id = pending.codec_id;
                m_last_read_codec_configuration = pending.codec_configuration;
                FixedArray<u8> configuration;
                if (pending.codec_configuration)
                    configuration = MUST(FixedArray<u8>::create(pending.codec_configuration->data.span()));
                frame.set_new_codec_configuration(move(configuration));
            }
            m_reader_depends_on_earlier_frames = true;
            return frame;
        }
        if (m_ended)
            return DecoderError::with_description(DecoderErrorCategory::EndOfStream, "End of stream"sv);
        set_read_is_blocked_while_locked(true);
        m_data_changed.wait();
    }
}

AK::Duration LiveDemuxer::select_fast_seek_target_for_track(Track const&, AK::Duration target, SeekMode)
{
    return target;
}

DecoderErrorOr<DemuxerSeekResult> LiveDemuxer::seek_to_most_recent_keyframe(Track const& track, AK::Duration, DemuxerSeekOptions options)
{
    VERIFY(track == m_track);
    MutexLocker locker { m_mutex };

    if (has_flag(options, DemuxerSeekOptions::NeedCodecConfiguration))
        m_needs_codec_configuration = true;

    // A seek moves the clock, so where it is is taken again. What is held is still the live media, which is placed
    // from there.
    m_clock_anchor.clear();
    m_last_video_timestamp.clear();
    m_next_audio_frame_index.clear();

    if (m_track.type() == TrackType::Audio || !has_flag(options, DemuxerSeekOptions::Force))
        return DemuxerSeekResult::MovedPosition;

    // The reader starts decoding anew, which it can only do from a keyframe: the last one captured by the live position
    // if there is one, or else the first one after it.
    drop_media_before_the_live_position_while_locked();
    auto keyframe_index = m_video_frames.find_first_index_if([](auto const& frame) { return has_flag(frame.flags, FrameFlags::Keyframe); });
    if (keyframe_index.has_value()) {
        m_video_frames.remove(0, keyframe_index.value());
    } else if (!m_enabled) {
        // A disabled track has given its black frame already, so it is given again.
        m_video_frames.clear();
        m_black_frame_size.clear();
        queue_black_frame_while_locked(MonotonicTime::now() - PLAYBACK_DELAY);
    } else if (m_reader_depends_on_earlier_frames || !m_video_frames.is_empty()) {
        m_video_frames.clear();
        m_waiting_for_keyframe = true;
        request_keyframe_while_locked();
    }
    m_reader_depends_on_earlier_frames = false;
    return DemuxerSeekResult::MovedPosition;
}

DecoderErrorOr<AK::Duration> LiveDemuxer::duration_of_track(Track const&)
{
    return total_duration();
}

DecoderErrorOr<AK::Duration> LiveDemuxer::total_duration()
{
    return AK::Duration::max();
}

DemuxerScanState const& LiveDemuxer::scan_state() const
{
    return m_scan_state;
}

void LiveDemuxer::set_scan_state_change_handler(ScanStateChangeHandler handler)
{
    m_scan_state_change_handler = move(handler);
}

void LiveDemuxer::set_blocking_reads_aborted_for_track(Track const&)
{
    MutexLocker locker { m_mutex };
    m_aborted.store(true);
    m_data_changed.broadcast();
}

void LiveDemuxer::reset_blocking_reads_aborted_for_track(Track const&)
{
    m_aborted.store(false);
}

void LiveDemuxer::set_read_blocked_change_handler_for_track(Track const&, ReadBlockedChangeHandler handler)
{
    MutexLocker locker { m_mutex };
    m_read_blocked_change_handler = move(handler);
}

}
