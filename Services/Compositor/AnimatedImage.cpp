/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/Format.h>
#include <AK/NumericLimits.h>
#include <Compositor/AnimatedImage.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ImageFormats/ImageDecoder.h>

namespace Compositor {

static constexpr auto IDLE_TIME_BEFORE_LETTING_GO = AK::Duration::from_seconds(5);

AnimatedImage::AnimatedImage(Gfx::DecodedImageFrame first_frame, Compositing::ImageAnimation animation)
    : m_frame_durations_in_milliseconds(move(animation.frame_durations_in_milliseconds))
    , m_loop_count(animation.loop_count)
    , m_size(first_frame.size())
    , m_shown_frame(move(first_frame))
{
    VERIFY(!m_frame_durations_in_milliseconds.is_empty());
    for (auto& duration : m_frame_durations_in_milliseconds) {
        if (duration <= 10)
            duration = 100;
        m_loop_duration_in_milliseconds += duration;
    }
    m_buffer_slots[0] = { .frame_index = 0, .frame = m_shown_frame, .reduction_denominator = 1, .generation = ++m_write_generation };
    set_start_time(animation.start_time);
    // NB: The image has yet to come into view, where it starts with its first frame.
    m_out_of_view_since = m_start_time;
}

void AnimatedImage::set_start_time(Optional<MonotonicTime> start_time)
{
    // NB: The time comes from the page's process, which may tell one that is yet to come.
    m_start_time = start_time.map([](auto time) { return min(time, MonotonicTime::now()); });
}

AnimatedImage::TimelinePosition AnimatedImage::position_at(MonotonicTime now) const
{
    VERIFY(m_start_time.has_value());
    auto time = min(now, m_out_of_view_since.value_or(now));
    auto elapsed_in_milliseconds = static_cast<u64>(max<i64>((time - *m_start_time).to_milliseconds(), 0));

    auto loops_completed = elapsed_in_milliseconds / m_loop_duration_in_milliseconds;
    if (m_loop_count > 0 && loops_completed >= m_loop_count)
        return { .loops_completed = m_loop_count, .frame_index = frame_count() - 1, .frame_end_in_milliseconds = m_loop_duration_in_milliseconds, .has_finished = true };

    auto time_in_loop = elapsed_in_milliseconds % m_loop_duration_in_milliseconds;
    u64 frame_end = 0;
    for (u32 frame_index = 0; frame_index < frame_count(); ++frame_index) {
        frame_end += m_frame_durations_in_milliseconds[frame_index];
        if (time_in_loop < frame_end)
            return { .loops_completed = loops_completed, .frame_index = frame_index, .frame_end_in_milliseconds = frame_end };
    }
    VERIFY_NOT_REACHED();
}

bool AnimatedImage::is_animating(MonotonicTime now) const
{
    return m_start_time.has_value() && !position_at(now).has_finished;
}

u32 AnimatedImage::frame_index_at(MonotonicTime now) const
{
    if (!m_start_time.has_value())
        return m_shown_frame_index;
    return position_at(now).frame_index;
}

u32 AnimatedImage::loops_completed_at(MonotonicTime now) const
{
    if (!m_start_time.has_value())
        return 0;
    return position_at(now).loops_completed;
}

MonotonicTime AnimatedImage::next_frame_time_after(MonotonicTime now) const
{
    auto position = position_at(now);
    auto elapsed_in_milliseconds = position.loops_completed * m_loop_duration_in_milliseconds + position.frame_end_in_milliseconds;
    return *m_start_time + AK::Duration::from_milliseconds(static_cast<i64>(elapsed_in_milliseconds));
}

Optional<MonotonicTime> AnimatedImage::next_update_time(MonotonicTime now) const
{
    if (is_animating(now))
        return next_frame_time_after(now);
    if (m_earliest_next_request_time.has_value() && *m_earliest_next_request_time > now)
        return m_earliest_next_request_time;
    return {};
}

// How far before the target frame a frame is, going round the loop.
u32 AnimatedImage::frames_behind(u32 frame_index, u32 target_frame_index) const
{
    return (target_frame_index + frame_count() - frame_index) % frame_count();
}

bool AnimatedImage::advance_to(MonotonicTime now)
{
    auto target_frame_index = frame_index_at(now);

    // A decoder that falls behind must not stop the image: take the newest frame that has arrived.
    BufferSlot const* best_slot = nullptr;
    auto fewest_frames_behind = frames_behind(m_shown_frame_index, target_frame_index);
    auto reduction_denominator = m_shown_reduction_denominator;
    for (auto const& slot : m_buffer_slots) {
        if (!slot.frame_index.has_value())
            continue;
        auto slot_frames_behind = frames_behind(*slot.frame_index, target_frame_index);
        bool has_wanted_detail = reduction_denominator > m_wanted_reduction_denominator && slot.reduction_denominator < reduction_denominator;
        if (slot_frames_behind < fewest_frames_behind || (slot_frames_behind == fewest_frames_behind && has_wanted_detail)) {
            fewest_frames_behind = slot_frames_behind;
            reduction_denominator = slot.reduction_denominator;
            best_slot = &slot;
        }
    }
    if (!best_slot)
        return false;

    m_shown_frame_index = *best_slot->frame_index;
    m_shown_frame = *best_slot->frame;
    m_shown_reduction_denominator = best_slot->reduction_denominator;
    return true;
}

bool AnimatedImage::has_nothing_more_to_show(MonotonicTime now) const
{
    return !is_animating(now) && m_shown_frame_index == frame_index_at(now) && m_shown_reduction_denominator <= m_wanted_reduction_denominator;
}

Optional<u32> AnimatedImage::next_frames_to_request(MonotonicTime now) const
{
    if (m_requested_start_frame_index.has_value() || m_lost_requests == MAX_LOST_REQUESTS)
        return {};
    if (m_earliest_next_request_time.has_value() && now < *m_earliest_next_request_time)
        return {};

    auto target_frame_index = frame_index_at(now);

    // NB: An animation that is to get other frames anyway gets those in more detail. To get the ones it has again, the
    //     decoder would have to start over.
    bool keeps_its_frames = frame_count() <= BUFFER_POOL_SIZE || !is_animating(now);
    auto coarsest_reduction_denominator = keeps_its_frames ? m_wanted_reduction_denominator : NumericLimits<u8>::max();

    // Count how many frames ahead of the target are in the pool.
    u32 frames_ahead = 0;
    for (u32 offset = 1; offset <= BUFFER_POOL_SIZE; ++offset) {
        if (!has_frame((target_frame_index + offset) % frame_count(), coarsest_reduction_denominator))
            break;
        ++frames_ahead;
    }

    // Ask for more when the pool is less than half full, which gives the decoder time to answer while frames remain.
    bool shows_target_frame = target_frame_index == m_shown_frame_index && m_shown_reduction_denominator <= coarsest_reduction_denominator;
    bool target_frame_is_missing = !shows_target_frame && !has_frame(target_frame_index, coarsest_reduction_denominator);
    if (frames_ahead >= FRAMES_PER_REQUEST && !target_frame_is_missing)
        return {};

    return target_frame_is_missing ? target_frame_index : (target_frame_index + frames_ahead + 1) % frame_count();
}

void AnimatedImage::did_request_frames(u32 start_frame_index)
{
    m_requested_start_frame_index = start_frame_index;
    m_requested_reduction_denominator = m_wanted_reduction_denominator;
}

bool AnimatedImage::has_all_frames() const
{
    if (frame_count() > BUFFER_POOL_SIZE)
        return false;
    for (u32 i = 0; i < frame_count(); ++i) {
        if (!has_frame(i, m_wanted_reduction_denominator))
            return false;
    }
    return true;
}

void AnimatedImage::let_go_of_frames()
{
    for (auto& slot : m_buffer_slots)
        slot = {};
    m_requested_start_frame_index.clear();
}

void AnimatedImage::came_into_view(MonotonicTime now)
{
    if (!m_out_of_view_since.has_value())
        return;
    // NB: The image goes on from the frame it is at. The decoder would have to decode all frames that it missed to get to
    //     the one for the time.
    if (m_start_time.has_value())
        *m_start_time += now - max(*m_out_of_view_since, *m_start_time);
    m_out_of_view_since.clear();
}

MonotonicTime AnimatedImage::time_to_let_go_while_out_of_view(MonotonicTime now)
{
    if (!m_out_of_view_since.has_value())
        m_out_of_view_since = now;
    return *m_out_of_view_since + IDLE_TIME_BEFORE_LETTING_GO;
}

bool AnimatedImage::has_frame(u32 frame_index, u8 coarsest_reduction_denominator) const
{
    return any_of(m_buffer_slots, [&](auto const& slot) { return slot.frame_index == frame_index && slot.reduction_denominator <= coarsest_reduction_denominator; });
}

AnimatedImage::BufferSlot* AnimatedImage::find_slot(u32 frame_index)
{
    for (auto& slot : m_buffer_slots) {
        if (slot.frame_index == frame_index)
            return &slot;
    }
    return nullptr;
}

AnimatedImage::BufferSlot& AnimatedImage::oldest_slot()
{
    BufferSlot* oldest = &m_buffer_slots[0];
    for (auto& slot : m_buffer_slots) {
        if (slot.generation < oldest->generation)
            oldest = &slot;
    }
    return *oldest;
}

bool AnimatedImage::receive_frames(Vector<NonnullRefPtr<Gfx::Bitmap>> bitmaps)
{
    auto start_frame_index = m_requested_start_frame_index.release_value();

    bool received_new_frame = false;
    for (u32 i = 0; i < bitmaps.size(); ++i) {
        u32 frame_index = start_frame_index + i;
        if (frame_index >= frame_count())
            break;

        // NB: The decoder parses untrusted data, so what it sends is checked rather than trusted.
        auto reduction_denominator = bitmaps[i]->size() == m_size ? static_cast<u8>(1) : m_requested_reduction_denominator;
        if (bitmaps[i]->size() != Gfx::reduced_size(m_size, reduction_denominator)) {
            dbgln("Compositor: Dropping an animated image frame of the wrong size");
            continue;
        }

        auto* slot = find_slot(frame_index);
        if (slot && slot->reduction_denominator <= reduction_denominator)
            continue;

        auto frame = Gfx::DecodedImageFrame::create(*bitmaps[i], m_shown_frame.color_space());
        if (frame.is_error()) {
            dbgln("Compositor: Dropping an animated image frame: {}", frame.error());
            continue;
        }

        if (!slot)
            slot = &oldest_slot();
        *slot = { .frame_index = frame_index, .frame = frame.release_value(), .reduction_denominator = reduction_denominator, .generation = ++m_write_generation };
        received_new_frame = true;
    }
    return received_new_frame;
}

void AnimatedImage::lose_decoder(MonotonicTime now)
{
    if (!m_requested_start_frame_index.has_value())
        return;
    m_requested_start_frame_index.clear();
    if (m_lost_requests > 0)
        m_earliest_next_request_time = now + AK::Duration::from_seconds(1 << (m_lost_requests - 1));
    ++m_lost_requests;
}

}
