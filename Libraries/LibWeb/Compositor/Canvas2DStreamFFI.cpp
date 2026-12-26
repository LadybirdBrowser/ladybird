/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Span.h>
#include <LibCompositing/DisplayList/DisplayListResourceIds.h>
#include <LibCompositing/Video/VideoFrameHold.h>
#include <LibGfx/Color.h>

namespace Web::Compositor {

// NB: host.rs takes the canvas ID as a plain integer.
static_assert(sizeof(Compositing::CanvasId) == sizeof(u64));

// NB: `AlphaType` of host.rs is a u8 with these values.
static_assert(to_underlying(Gfx::AlphaType::Premultiplied) == 0);
static_assert(to_underlying(Gfx::AlphaType::Unpremultiplied) == 1);

extern "C" {

void web_canvas_2d_video_frame_hold_ref(Compositing::VideoFrameHold*);
void web_canvas_2d_video_frame_hold_unref(Compositing::VideoFrameHold*);
void web_canvas_2d_video_frame_hold_note_sent_to_compositor(Compositing::VideoFrameHold*);
}

void web_canvas_2d_video_frame_hold_ref(Compositing::VideoFrameHold* hold)
{
    hold->ref();
}

void web_canvas_2d_video_frame_hold_unref(Compositing::VideoFrameHold* hold)
{
    hold->unref();
}

void web_canvas_2d_video_frame_hold_note_sent_to_compositor(Compositing::VideoFrameHold* hold)
{
    hold->note_sent_to_compositor();
}

}
