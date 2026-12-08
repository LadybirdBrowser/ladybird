/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/VideoFrameHolds.h>
#include <LibCompositing/Video/VideoFramePresentationPage.h>
#include <LibTest/TestCase.h>

using Compositing::VideoFramePresentationPage;

static Compositor::RetainedVideoFrame create_frame()
{
    return Compositor::RetainedVideoFrame::adopt(ladybird_media_rust_video_frame_create_in_new_buffer(2, 2, 8, true, true, 1)).release_value();
}

// Every frame kept for a hold keeps its buffer open in the Compositor, so a WebContent holding one frame after another
// must not make it keep them all.
TEST_CASE(holds_keep_only_so_many_frames_past_their_presentation)
{
    auto web_content_page = MUST(VideoFramePresentationPage::create());
    auto compositor_page = MUST(VideoFramePresentationPage::create(web_content_page->buffer()));
    Media::VideoSinkHandle handle { 1 };

    Compositor::VideoFrameHolds holds;
    holds.add_sink(handle, compositor_page);

    Array frames { create_frame(), create_frame() };

    // Each frame is held while it is presented, then kept for its hold once the next one replaces it.
    Vector<u64> held_generations;
    for (size_t i = 0; i <= Compositor::VideoFrameHolds::MAX_RETAINED_FRAME_COUNT + 1; i++) {
        holds.present_frame(handle, frames[i % frames.size()], {});
        if (i > Compositor::VideoFrameHolds::MAX_RETAINED_FRAME_COUNT)
            break;
        held_generations.append(web_content_page->hold_current_generation().value());
    }

    EXPECT(holds.held_frame(handle, held_generations.first()).has_value());
    EXPECT(holds.held_frame(handle, held_generations[Compositor::VideoFrameHolds::MAX_RETAINED_FRAME_COUNT - 1]).has_value());
    EXPECT(!holds.held_frame(handle, held_generations.last()).has_value());

    // The hold that kept no frame is still released as any other, and a released frame makes room for another.
    EXPECT(!holds.release_hold(handle, held_generations.last()).is_error());
    EXPECT(!holds.release_hold(handle, held_generations.first()).is_error());
    holds.present_frame(handle, frames[0], {});
    auto generation = web_content_page->hold_current_generation().value();
    holds.present_frame(handle, frames[1], {});
    EXPECT(holds.held_frame(handle, generation).has_value());
}
