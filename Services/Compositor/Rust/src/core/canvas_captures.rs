/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Captures the canvases that WebContent streams, each at its own rate.

use super::CompositorCore;
use crate::canvas_capture::{CanvasFrame, CapturedContent, DueFrame};
use crate::crash_note::WorkForClient;
use crate::host::{Timer, WebContentClientId};
use crate::webgl::host::MappedMemory;
use ak::time::MonotonicTime;
use libcompositing_rust::ipc_types::{Gfx_AlphaType, Web_Bindings_PredefinedColorSpace};
use libgfx_rust::{IntRect, IntSize};

impl CompositorCore {
    pub(super) fn add_canvas_frame_to_capture(
        &self,
        client: WebContentClientId,
        capture_id: u64,
        content: CapturedContent,
        maximum_frame_rate: f64,
        is_requested: bool,
        now: MonotonicTime,
    ) {
        let frame = CanvasFrame {
            content,
            drawing_count: self.drawing_count_of(client, content),
            is_requested,
        };
        self.canvas_captures
            .borrow_mut()
            .add_frame(client, capture_id, frame, maximum_frame_rate, now);
        self.capture_due_canvas_frames(now);
    }

    pub(super) fn capture_due_canvas_frames(&self, now: MonotonicTime) {
        let due_frames = self
            .canvas_captures
            .borrow_mut()
            .take_due_frames(now, |client, content| self.drawing_count_of(client, content));
        for frame in due_frames {
            let _work = WorkForClient::begin(frame.client);
            self.capture_canvas_frame(&frame, now);
        }
        if let Some(due_at) = self.canvas_captures.borrow().next_frame_is_due_after(now) {
            self.host.schedule(Timer::CanvasFrameIsDueForCapture, due_at - now);
        }
    }

    fn drawing_count_of(&self, client: WebContentClientId, content: CapturedContent) -> Option<u64> {
        let CapturedContent::Canvas(canvas_id) = content else {
            return None;
        };
        (self.canvas_2d_contexts().drawing_count(client, canvas_id))
            .or_else(|| self.webgl_contexts().drawing_count(client, canvas_id))
    }

    fn capture_canvas_frame(&self, frame: &DueFrame, now: MonotonicTime) {
        let &DueFrame { client, capture_id, .. } = frame;
        let raster = self.raster();
        let capture = |size: IntSize, read_back: &dyn Fn(&dyn MappedMemory) -> Option<IntSize>| {
            self.canvas_captures
                .borrow_mut()
                .capture(client, capture_id, size, now, read_back);
        };
        let canvas_id = match frame.content {
            CapturedContent::Canvas(canvas_id) => canvas_id,
            CapturedContent::ImageFrame(id) => {
                if let Some(frame) = raster.resources().image_frame(client, id.0) {
                    capture(frame.size(), &|pixels| raster.read_image_frame(&frame, pixels));
                }
                return;
            }
        };
        if let Some(surface) = raster.surface_drawn_by_canvas_2d(client, canvas_id) {
            let size = surface.size();
            capture(size, &|pixels| {
                raster.read_back_surface(
                    &surface,
                    IntRect::new(0, 0, size.width, size.height),
                    Gfx_AlphaType::Premultiplied,
                    Web_Bindings_PredefinedColorSpace::Srgb,
                    pixels,
                )
            });
        } else if let Some(size) = raster.webgl_drawing_buffer_size(client, canvas_id) {
            capture(size, &|pixels| {
                let rect = IntRect::new(0, 0, size.width, size.height);
                self.webgl_contexts()
                    .read_back_drawing_buffer(raster, client, canvas_id, rect, Some(pixels))
                    .ok()
            });
            self.webgl_context_was_used();
        } else if let Some(size) = self.placeholder_canvas_size_for_capture(client, canvas_id) {
            capture(size, &|pixels| {
                self.read_back_placeholder_canvas_for_capture(client, canvas_id, size, pixels)
            });
        }
    }
}
