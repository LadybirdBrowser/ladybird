/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/HashMap.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RefPtr.h>
#include <Compositor/VideoPresentationClient.h>
#include <LibCompositing/Video/VideoFramePresentationPage.h>
#include <LibMedia/VideoSinkHandle.h>

namespace Compositor {

class VideoFrameHolds {
public:
    // A hold past this many retained frames keeps no frame.
    static constexpr size_t MAX_RETAINED_FRAME_COUNT = 64;

    void add_sink(Media::VideoSinkHandle, NonnullRefPtr<Compositing::VideoFramePresentationPage>);
    void remove_sink(Media::VideoSinkHandle);

    void present_frame(Media::VideoSinkHandle, Optional<RetainedVideoFrame>, VideoSinkFrameCounts new_frame_counts);
    void add_frame_counts(Media::VideoSinkHandle, VideoSinkFrameCounts new_frame_counts);
    void set_frame_is_up_to_date(Media::VideoSinkHandle, bool);

    ErrorOr<void> release_hold(Media::VideoSinkHandle, u64 generation);
    Optional<RetainedVideoFrame> held_frame(Media::VideoSinkHandle, u64 generation) const;

private:
    struct Sink {
        NonnullRefPtr<Compositing::VideoFramePresentationPage> page;
        u64 generation { 0 };
        Optional<RetainedVideoFrame> frame;
        Compositing::VideoFramePresentationPage::PresentedFrame presented_frame;
    };
    struct RetainedFrame {
        Optional<RetainedVideoFrame> frame;
        u64 hold_count { 0 };
    };

    void retire_current_generation(Media::VideoSinkHandle, Sink&, u64 next_generation);

    HashMap<Media::VideoSinkHandle, Sink> m_sinks;
    HashMap<Media::VideoSinkHandle, HashMap<u64, RetainedFrame>> m_retained_frames;
    size_t m_retained_frame_count { 0 };
};

}
