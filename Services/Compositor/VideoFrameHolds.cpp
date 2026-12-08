/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Time.h>
#include <Compositor/VideoFrameHolds.h>

namespace Compositor {

using Compositing::VideoFramePresentationPage;

void VideoFrameHolds::add_sink(Media::VideoSinkHandle handle, NonnullRefPtr<VideoFramePresentationPage> page)
{
    // WebContent may already hold generation 0.
    if (auto sink = m_sinks.get(handle); sink.has_value())
        retire_current_generation(handle, *sink, VideoFramePresentationPage::retired_generation);
    m_sinks.set(handle, Sink { .page = move(page), .generation = 0, .frame = {}, .presented_frame = {} });
}

void VideoFrameHolds::remove_sink(Media::VideoSinkHandle handle)
{
    auto sink = m_sinks.get(handle);
    if (!sink.has_value())
        return;
    retire_current_generation(handle, *sink, VideoFramePresentationPage::retired_generation);
    m_sinks.remove(handle);
}

void VideoFrameHolds::present_frame(Media::VideoSinkHandle handle, Optional<RetainedVideoFrame> frame, VideoSinkFrameCounts new_frame_counts)
{
    auto sink = m_sinks.get(handle);
    if (!sink.has_value())
        return;
    if (sink->frame == frame) {
        add_frame_counts(handle, new_frame_counts);
        return;
    }
    auto next_generation = sink->generation + 1;
    retire_current_generation(handle, *sink, next_generation);
    sink->generation = next_generation;
    sink->frame = move(frame);

    auto& presented_frame = sink->presented_frame;
    presented_frame.generation = next_generation;
    presented_frame.presentation_time = MonotonicTime::now();
    presented_frame.media_time = AK::Duration::zero();
    presented_frame.width = 0;
    presented_frame.height = 0;
    presented_frame.presented_frame_count += new_frame_counts.presented;
    presented_frame.dropped_frame_count += new_frame_counts.dropped;
    if (sink->frame.has_value()) {
        auto const& frame = sink->frame.value().view();
        presented_frame.media_time = timestamp_of(frame);
        presented_frame.width = frame.width;
        presented_frame.height = frame.height;
    }
    sink->page->publish_presented_frame(presented_frame);
}

void VideoFrameHolds::set_frame_is_up_to_date(Media::VideoSinkHandle handle, bool frame_is_up_to_date)
{
    auto sink = m_sinks.get(handle);
    if (!sink.has_value() || sink->presented_frame.frame_is_up_to_date == frame_is_up_to_date)
        return;
    sink->presented_frame.frame_is_up_to_date = frame_is_up_to_date;
    sink->page->publish_presented_frame(sink->presented_frame);
}

void VideoFrameHolds::add_frame_counts(Media::VideoSinkHandle handle, VideoSinkFrameCounts new_frame_counts)
{
    auto sink = m_sinks.get(handle);
    if (!sink.has_value())
        return;
    if (new_frame_counts.is_zero())
        return;
    sink->presented_frame.presented_frame_count += new_frame_counts.presented;
    sink->presented_frame.dropped_frame_count += new_frame_counts.dropped;
    sink->page->publish_presented_frame(sink->presented_frame);
}

void VideoFrameHolds::retire_current_generation(Media::VideoSinkHandle handle, Sink& sink, u64 next_generation)
{
    auto replaced = sink.page->replace_generation(next_generation);
    if (replaced.generation != sink.generation) {
        dbgln("Compositor: WebContent overwrote the generation of video sink {}", handle.value());
        return;
    }
    if (replaced.hold_count == 0)
        return;
    auto& retained_frames = m_retained_frames.ensure(handle);
    if (auto previous = retained_frames.get(sink.generation); previous.has_value() && previous.value().frame.has_value())
        m_retained_frame_count--;
    auto frame = sink.frame;
    if (frame.has_value() && m_retained_frame_count >= MAX_RETAINED_FRAME_COUNT) {
        dbgln("Compositor: Not keeping the frame of video sink {} held past its presentation, since {} already are", handle.value(), m_retained_frame_count);
        frame = {};
    }
    if (frame.has_value())
        m_retained_frame_count++;
    retained_frames.set(sink.generation, RetainedFrame { .frame = move(frame), .hold_count = replaced.hold_count });
}

ErrorOr<void> VideoFrameHolds::release_hold(Media::VideoSinkHandle handle, u64 generation)
{
    if (auto sink = m_sinks.get(handle); sink.has_value() && sink->generation == generation) {
        if (sink->page->release_hold_if_current(generation) != VideoFramePresentationPage::ReleaseResult::Released)
            return Error::from_string_literal("The current video frame was not held");
        return {};
    }

    auto retained_frames = m_retained_frames.get(handle);
    if (!retained_frames.has_value())
        return Error::from_string_literal("The video frame was not retained");
    auto retained_frame = retained_frames->get(generation);
    if (!retained_frame.has_value())
        return Error::from_string_literal("The video frame was not retained");
    if (--retained_frame->hold_count > 0)
        return {};
    if (retained_frame->frame.has_value())
        m_retained_frame_count--;
    retained_frames->remove(generation);
    if (retained_frames->is_empty())
        m_retained_frames.remove(handle);
    return {};
}

Optional<RetainedVideoFrame> VideoFrameHolds::held_frame(Media::VideoSinkHandle handle, u64 generation) const
{
    if (auto sink = m_sinks.get(handle); sink.has_value() && sink->generation == generation)
        return sink->frame;
    auto retained_frames = m_retained_frames.get(handle);
    if (!retained_frames.has_value())
        return {};
    auto retained_frame = retained_frames->get(generation);
    if (!retained_frame.has_value())
        return {};
    return retained_frame->frame;
}

}
