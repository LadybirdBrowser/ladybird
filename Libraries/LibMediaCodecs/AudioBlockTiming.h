/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/SharedMemoryValue.h>
#include <AK/Time.h>

namespace Media {

class AudioBlockTiming {
public:
    AK::Duration media_time_start() const { return m_media_time_start; }
    AK::Duration media_time_duration() const { return m_media_time_duration; }
    AK::Duration media_time_end() const { return media_time_start() + media_time_duration(); }

    i64 frame_count() const { return m_frame_count; }

    void clear()
    {
        m_media_time_start = {};
        m_media_time_duration = {};
        m_first_frame_index = 0;
        m_frame_count = 0;
    }

    void initialize(AK::Duration media_time_start, u32 sample_rate, i64 frame_count)
    {
        m_media_time_start = media_time_start;
        m_first_frame_index = media_time_start.to_time_units(1, sample_rate);
        m_frame_count = frame_count;
        recalculate_media_duration_from_frame_count(sample_rate);
    }

    void initialize(i64 first_frame_index, u32 sample_rate, i64 frame_count)
    {
        m_first_frame_index = first_frame_index;
        m_media_time_start = AK::Duration::from_time_units(first_frame_index, 1, sample_rate);
        m_frame_count = frame_count;
        recalculate_media_duration_from_frame_count(sample_rate);
    }

    void set_frame_count(u32 sample_rate, i64 frame_count)
    {
        m_frame_count = frame_count;
        recalculate_media_duration_from_frame_count(sample_rate);
    }

    void set_first_frame_index(i64 first_frame_index, u32 sample_rate)
    {
        m_first_frame_index = first_frame_index;
        m_media_time_start = AK::Duration::from_time_units(first_frame_index, 1, sample_rate);
    }

    void set_media_time_start(AK::Duration media_time_start) { m_media_time_start = media_time_start; }
    void set_media_time_duration(AK::Duration media_time_duration)
    {
        VERIFY(!media_time_duration.is_negative());
        m_media_time_duration = media_time_duration;
    }

private:
    static constexpr void assert_layout_matches_libmedia_rust()
    {
        static_assert(sizeof(AudioBlockTiming) == 48);
        static_assert(alignof(AudioBlockTiming) == 8);
        static_assert(offsetof(AudioBlockTiming, m_media_time_start) == 0);
        static_assert(offsetof(AudioBlockTiming, m_media_time_duration) == 16);
        static_assert(offsetof(AudioBlockTiming, m_first_frame_index) == 32);
        static_assert(offsetof(AudioBlockTiming, m_frame_count) == 40);
    }

    void recalculate_media_duration_from_frame_count(u32 sample_rate)
    {
        m_media_time_duration = AK::Duration::from_time_units(m_frame_count, 1, sample_rate);
    }

    SharedMemoryValue<AK::Duration> m_media_time_start;
    SharedMemoryValue<AK::Duration> m_media_time_duration;
    i64 m_first_frame_index { 0 };
    i64 m_frame_count { 0 };
};

static_assert(IsTriviallyCopyable<AudioBlockTiming>);

}
