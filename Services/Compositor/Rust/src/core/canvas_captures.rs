/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Captures the canvases that WebContent streams, each at its own rate.

use super::CompositorCore;
use crate::canvas_capture::DueFrame;
use crate::host::Timer;
use ak::time::MonotonicTime;
use libcompositing_rust::ipc_types::{Gfx_AlphaType, Web_Bindings_PredefinedColorSpace};
use libgfx_rust::IntRect;

enum CapturedCanvas {
    TwoD,
    WebGL,
    Placeholder,
}

impl CompositorCore {
    pub(super) fn capture_due_canvas_frames(&self, now: MonotonicTime) {
        let due_frames = self.canvas_captures.borrow_mut().take_due_frames(now);
        for frame in due_frames {
            self.capture_canvas_frame(&frame, now);
        }
        if let Some(due_at) = self.canvas_captures.borrow().next_frame_is_due_at() {
            self.host.schedule(Timer::CanvasFrameIsDueForCapture, due_at - now);
        }
    }

    fn capture_canvas_frame(&self, frame: &DueFrame, now: MonotonicTime) {
        let &DueFrame {
            client,
            capture_id,
            canvas_id,
        } = frame;
        let raster = self.raster();
        let Some((canvas, size)) = (self.canvas_2d_contexts().size(client, canvas_id))
            .map(|size| (CapturedCanvas::TwoD, size))
            .or_else(|| {
                raster
                    .webgl_drawing_buffer_size(client, canvas_id)
                    .map(|size| (CapturedCanvas::WebGL, size))
            })
            .or_else(|| {
                raster
                    .placeholder_canvas_size_for_capture(client, canvas_id)
                    .map(|size| (CapturedCanvas::Placeholder, size))
            })
        else {
            return;
        };
        let rect = IntRect::new(0, 0, size.width, size.height);
        self.canvas_captures
            .borrow_mut()
            .capture(client, capture_id, raster, size, now, |pixels| match canvas {
                CapturedCanvas::TwoD => raster.read_back_canvas_2d_pixels(
                    client.0,
                    canvas_id,
                    rect,
                    Gfx_AlphaType::Premultiplied,
                    Web_Bindings_PredefinedColorSpace::Srgb,
                    pixels,
                ),
                CapturedCanvas::WebGL => self
                    .webgl_contexts()
                    .read_back_drawing_buffer(raster, client, canvas_id, rect, Some(pixels))
                    .ok(),
                CapturedCanvas::Placeholder => {
                    raster.read_back_placeholder_canvas_for_capture(client, canvas_id, pixels)
                }
            });
    }
}
