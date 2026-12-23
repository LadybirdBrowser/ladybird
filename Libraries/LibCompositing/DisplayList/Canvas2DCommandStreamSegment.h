/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <LibCompositing/DisplayList/DisplayListResourceIds.h>

namespace Compositing {

// The records of one canvas, on the display list tape (see Rust/src/display_list/canvas_2d.rs), in the stream that
// WebContent shares between all of its canvases. A segment that draws another canvas (DrawCanvas) observes that canvas
// as the segments before it leave it, without requiring an eager flush at record time.
struct Canvas2DCommandStreamSegment {
    CanvasId canvas_id;
    ByteBuffer tape;
    bool present { false };
};

}
