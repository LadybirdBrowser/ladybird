/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Atomic.h>
#include <AK/Error.h>
#include <AK/Platform.h>
#include <AK/SeqLock.h>
#include <AK/Span.h>
#include <AK/Time.h>
#include <AK/Types.h>
#include <LibAudio/AudioFrameRingBase.h>
#include <LibAudio/Export.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibIPC/Forward.h>

namespace Audio {

// Where the consumer stood at its last device callback, and when the device will have played that far.
struct PlaybackStreamConsumptionAnchor {
    u64 frames_consumed { 0 };
    i64 played_at_ns { 0 };
    bool playing { false };
};
static_assert(IsTriviallyCopyable<PlaybackStreamConsumptionAnchor>);
static_assert(sizeof(PlaybackStreamConsumptionAnchor) == 24);
static_assert(alignof(PlaybackStreamConsumptionAnchor) == 8);
static_assert(offsetof(PlaybackStreamConsumptionAnchor, frames_consumed) == 0);
static_assert(offsetof(PlaybackStreamConsumptionAnchor, played_at_ns) == 8);
static_assert(offsetof(PlaybackStreamConsumptionAnchor, playing) == 16);
static_assert(sizeof(SeqLock<PlaybackStreamConsumptionAnchor>) == 32);

// The capture time of a frame that the frames after it follow on from, until the next anchor.
struct CaptureTimeAnchor {
    u64 frame_index { 0 };
    i64 captured_at_ns { 0 };
};
static_assert(sizeof(CaptureTimeAnchor) == 16);
static_assert(offsetof(CaptureTimeAnchor, frame_index) == 0);
static_assert(offsetof(CaptureTimeAnchor, captured_at_ns) == 8);

// The anchors of the frames still in the ring, oldest first. Each times the frames up to the next one.
struct CaptureTimeAnchors {
    static constexpr size_t CAPACITY = 8;
    Array<CaptureTimeAnchor, CAPACITY> anchors;
    u8 count { 0 };
};
static_assert(IsTriviallyCopyable<CaptureTimeAnchors>);
static_assert(sizeof(CaptureTimeAnchors) == 136);
static_assert(alignof(CaptureTimeAnchors) == 8);
static_assert(offsetof(CaptureTimeAnchors, anchors) == 0);
static_assert(offsetof(CaptureTimeAnchors, count) == 128);
static_assert(sizeof(SeqLock<CaptureTimeAnchors>) == 144);

// A single-producer, single-consumer ring of interleaved float frames in shared memory, with the consumption anchor.
class AUDIO_API SharedAudioFrameRing final : public AudioFrameRingBase {
public:
    // Producer side. The frame capacity is rounded up to the next power of two.
    static ErrorOr<SharedAudioFrameRing> create(u32 sample_rate, u32 channel_count, size_t minimum_frame_capacity);
    // Consumer side, from a buffer received over IPC. Fails unless the header agrees with the buffer's size.
    static ErrorOr<SharedAudioFrameRing> create(Core::AnonymousBuffer);

    SharedAudioFrameRing(SharedAudioFrameRing const& other)
        : AudioFrameRingBase(other)
        , m_buffer(other.m_buffer)
        , m_shared_header(other.m_shared_header)
        , m_sample_rate(other.m_sample_rate)
        , m_last_estimated_frames_played(other.m_last_estimated_frames_played.load(AK::MemoryOrder::memory_order_relaxed))
    {
    }
    SharedAudioFrameRing(SharedAudioFrameRing&& other)
        : AudioFrameRingBase(other)
        , m_buffer(move(other.m_buffer))
        , m_shared_header(exchange(other.m_shared_header, nullptr))
        , m_sample_rate(other.m_sample_rate)
        , m_last_estimated_frames_played(other.m_last_estimated_frames_played.load(AK::MemoryOrder::memory_order_relaxed))
    {
    }
    SharedAudioFrameRing& operator=(SharedAudioFrameRing const& other)
    {
        if (this == &other)
            return *this;
        AudioFrameRingBase::operator=(other);
        m_buffer = other.m_buffer;
        m_shared_header = other.m_shared_header;
        m_sample_rate = other.m_sample_rate;
        m_last_estimated_frames_played.store(other.m_last_estimated_frames_played.load(AK::MemoryOrder::memory_order_relaxed), AK::MemoryOrder::memory_order_relaxed);
        return *this;
    }
    SharedAudioFrameRing& operator=(SharedAudioFrameRing&& other)
    {
        if (this == &other)
            return *this;
        AudioFrameRingBase::operator=(other);
        m_buffer = move(other.m_buffer);
        m_shared_header = exchange(other.m_shared_header, nullptr);
        m_sample_rate = other.m_sample_rate;
        m_last_estimated_frames_played.store(other.m_last_estimated_frames_played.load(AK::MemoryOrder::memory_order_relaxed), AK::MemoryOrder::memory_order_relaxed);
        return *this;
    }

    Core::AnonymousBuffer const& buffer() const { return m_buffer; }
    u32 sample_rate() const { return m_sample_rate; }

    // Producer only.
    u64 frames_written() const { return m_header->tail.load(AK::MemoryOrder::memory_order_relaxed); }
    // Monotonic and never past what was written; extrapolates from the anchor while the consumer was playing. Any thread.
    u64 estimate_frames_played(i64 monotonic_ns) const;
    // Like try_push(), for frames whose first was captured at the given time.
    size_t try_push_captured(ReadonlySpan<float> interleaved_samples, MonotonicTime captured_at);

    // Consumer only.
    // Adds this ring's next frames, scaled by gain, into `mix` and returns how many frames it added.
    size_t pop_mixing_into(Span<float> mix, float gain);
    struct CapturedFrames {
        size_t frame_count { 0 };
        MonotonicTime captured_at;
    };
    // Like try_pop(), for frames pushed with try_push_captured(). Stops where the frames stop following on from the
    // first, so that the time of the first is the time of all of them.
    CapturedFrames try_pop_captured(Span<float> interleaved_samples);
    // Drops up to the given number of this ring's next frames and returns how many it dropped.
    size_t discard(size_t maximum_frame_count);
    void discard_all();
    // `played_at_ns` is when the device will have played everything consumed so far.
    void publish_consumption(i64 played_at_ns, bool playing);

private:
    struct Header {
        AudioFrameRingHeader ring;
        u32 sample_rate { 0 };
        AK_CACHE_ALIGNED SeqLock<PlaybackStreamConsumptionAnchor> consumption;
        AK_CACHE_ALIGNED SeqLock<CaptureTimeAnchors> capture_time;
    };
    static constexpr size_t SAMPLES_OFFSET = (sizeof(Header) + AK_SYSTEM_CACHE_ALIGNMENT_SIZE - 1) & ~(AK_SYSTEM_CACHE_ALIGNMENT_SIZE - 1);

    static_assert(offsetof(Header, ring) == 0);
    static_assert(offsetof(Header, sample_rate) == 3 * AK_SYSTEM_CACHE_ALIGNMENT_SIZE);
    static_assert(offsetof(Header, consumption) == 4 * AK_SYSTEM_CACHE_ALIGNMENT_SIZE);
    static_assert(offsetof(Header, capture_time) == 5 * AK_SYSTEM_CACHE_ALIGNMENT_SIZE);
    static_assert(SAMPLES_OFFSET == 5 * AK_SYSTEM_CACHE_ALIGNMENT_SIZE + align_up_to(sizeof(SeqLock<CaptureTimeAnchors>), AK_SYSTEM_CACHE_ALIGNMENT_SIZE));

    static size_t buffer_size_for(u64 frame_capacity, u32 channel_count);

    SharedAudioFrameRing(Core::AnonymousBuffer, Header*, u32 sample_rate, u32 channel_count, u64 frame_capacity);

    Core::AnonymousBuffer m_buffer;
    Header* m_shared_header { nullptr };
    u32 m_sample_rate { 0 };
    mutable Atomic<u64> m_last_estimated_frames_played { 0 };
};

}

namespace IPC {

template<>
AUDIO_API ErrorOr<void> encode(Encoder&, Audio::SharedAudioFrameRing const&);

template<>
AUDIO_API ErrorOr<Audio::SharedAudioFrameRing> decode(Decoder&);

}
