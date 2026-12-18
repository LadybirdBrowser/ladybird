/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/Debug.h>
#include <AK/OwnPtr.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/Size.h>
#include <LibMediaCodecs/FFmpeg/FFmpegVideoEncoder.h>
#include <LibThreading/Thread.h>
#include <LibWeb/MediaCapture/VideoTrackEncoder.h>

namespace Web::MediaCapture {

// VP8 is one of the two codecs every WebRTC endpoint has to be able to receive, and the one of them that the bundled
// FFmpeg can encode.
// https://datatracker.ietf.org/doc/html/rfc7742#section-5
// FIXME: The other is H.264, which most calls settle on when they can. Its encoders are in the system's FFmpeg,
//        which this process doesn't load.
static constexpr Array SUPPORTED_CODECS { Media::CodecID::VP8 };

ReadonlySpan<Media::CodecID> VideoTrackEncoder::supported_codecs()
{
    return SUPPORTED_CODECS;
}

extern "C" {
// Called by Bindings/Rust/src/web_rtc/rtc_rtp_capabilities.rs.
void web_video_track_encoder_supported_codecs(ReadonlySpan<Media::CodecID>* codecs);
}

void web_video_track_encoder_supported_codecs(ReadonlySpan<Media::CodecID>* codecs)
{
    *codecs = VideoTrackEncoder::supported_codecs();
}

// Roughly what other browsers spend on a camera of the same size: 0.7 Mbit/s at 640x360, 2.5 Mbit/s at 1280x720.
static int bitrate_for_size(u32 width, u32 height)
{
    static constexpr u64 MINIMUM_BITRATE = 150'000;
    static constexpr u64 MAXIMUM_BITRATE = 4'000'000;
    auto pixels = static_cast<u64>(width) * height;
    return static_cast<int>(clamp(pixels * 3, MINIMUM_BITRATE, MAXIMUM_BITRATE));
}

NonnullRefPtr<VideoTrackEncoder> VideoTrackEncoder::create(Media::CodecID codec, NonnullRefPtr<VideoFrameCopyLock> frame_copy_lock, OnFrame on_frame)
{
    auto encoder = adopt_ref(*new VideoTrackEncoder(codec, move(frame_copy_lock), move(on_frame)));
    // The thread keeps the encoder alive until it is told to stop.
    auto thread = Threading::Thread::construct("VideoEncoder"sv, [encoder] {
        encoder->run();
        return 0;
    });
    thread->start();
    thread->detach();
    return encoder;
}

VideoTrackEncoder::VideoTrackEncoder(Media::CodecID codec, NonnullRefPtr<VideoFrameCopyLock> frame_copy_lock, OnFrame on_frame)
    : m_codec(codec)
    , m_frame_copy_lock(move(frame_copy_lock))
    , m_on_frame(move(on_frame))
    , m_event_loop(Core::EventLoop::current_weak())
{
}

VideoTrackEncoder::~VideoTrackEncoder() = default;

void VideoTrackEncoder::encode(Media::VideoFrame frame, MonotonicTime captured_at)
{
    // NB: The frame this replaces is released after the lock is let go of, as its storage may call out then.
    Optional<Media::VideoFrame> replaced_frame;
    MutexLocker locker(m_mutex);
    replaced_frame = exchange(m_pending_frame, move(frame));
    m_pending_captured_at = captured_at;
    m_wake.signal();
}

void VideoTrackEncoder::discard_pending_frame()
{
    Optional<Media::VideoFrame> discarded_frame;
    MutexLocker locker(m_mutex);
    discarded_frame = exchange(m_pending_frame, {});
}

void VideoTrackEncoder::request_key_frame()
{
    MutexLocker locker(m_mutex);
    m_key_frame_is_wanted = true;
}

void VideoTrackEncoder::stop()
{
    m_on_frame = nullptr;
    Optional<Media::VideoFrame> discarded_frame;
    MutexLocker locker(m_mutex);
    m_is_stopping = true;
    discarded_frame = exchange(m_pending_frame, {});
    m_wake.signal();
}

void VideoTrackEncoder::run()
{
    OwnPtr<Media::FFmpeg::FFmpegVideoEncoder> encoder;
    Optional<MonotonicTime> last_captured_at;
    Optional<Gfx::IntSize> failed_size;
    bool has_reported_a_frame_it_cannot_encode = false;

    while (true) {
        {
            MutexLocker locker(m_mutex);
            while (!m_pending_frame.has_value() && !m_is_stopping)
                m_wake.wait();
            if (m_is_stopping)
                return;
        }

        MonotonicTime captured_at;
        bool as_key_frame = false;
        {
            MutexLocker copy_locker(m_frame_copy_lock->mutex());
            Optional<Media::VideoFrame> frame;
            {
                MutexLocker locker(m_mutex);
                if (m_is_stopping)
                    return;
                if (!m_pending_frame.has_value())
                    continue;
                frame = exchange(m_pending_frame, {});
                captured_at = m_pending_captured_at;
                as_key_frame = m_key_frame_is_wanted;
                m_key_frame_is_wanted = false;
            }
            auto size = frame->size();
            if (failed_size == size)
                continue;
            failed_size = {};

            // A new encoder makes its first frame a key frame without being asked.
            auto width = static_cast<u32>(size.width());
            auto height = static_cast<u32>(size.height());
            if (!encoder || encoder->width() != width || encoder->height() != height) {
                auto new_encoder = Media::FFmpeg::FFmpegVideoEncoder::try_create(m_codec, width, height, bitrate_for_size(width, height));
                if (new_encoder.is_error()) {
                    dbgln("VideoTrackEncoder: No way to encode {}x{} video in {}: {}", width, height, m_codec, new_encoder.error().description());
                    failed_size = size;
                    encoder = nullptr;
                    continue;
                }
                encoder = new_encoder.release_value();
            }

            if (auto loaded = encoder->load_picture(*frame); loaded.is_error()) {
                if (!has_reported_a_frame_it_cannot_encode) {
                    dbgln("VideoTrackEncoder: Dropping frames that can't be encoded in {}: {}", m_codec, loaded.error().description());
                    has_reported_a_frame_it_cannot_encode = true;
                }
                if (as_key_frame)
                    request_key_frame();
                continue;
            }
        }

        // The encoder takes timestamps that increase, and two pictures can come in on the same tick of the clock.
        if (last_captured_at.has_value() && captured_at <= last_captured_at.value())
            captured_at = last_captured_at.value() + AK::Duration::from_milliseconds(1);
        last_captured_at = captured_at;

        auto frame = encoder->encode_loaded_picture(captured_at - MonotonicTime {}, as_key_frame);
        if (frame.is_error()) {
            dbgln("VideoTrackEncoder: Encoding failed: {}", frame.error().description());
            // After an encoding error, later frames may depend on an unusable frame.
            encoder = nullptr;
            continue;
        }
        if (!frame.value().has_value()) {
            // Retry any key frame request lost with the dropped picture.
            if (as_key_frame)
                request_key_frame();
            continue;
        }

        auto event_loop = m_event_loop->take();
        if (!event_loop)
            return;
        event_loop->deferred_invoke([self = NonnullRefPtr { *this }, captured_at, frame = frame.release_value().release_value()]() mutable {
            if (self->m_on_frame)
                self->m_on_frame(self->m_codec, frame.is_keyframe, captured_at, move(frame.data));
        });
    }
}

}
