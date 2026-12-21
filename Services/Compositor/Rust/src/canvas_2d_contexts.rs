/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::host::WebContentClientId;
use crate::raster_host::RasterHost;
use libcompositing_rust::display_list::canvas_2d_replay::Canvas2DState;
use libcompositing_rust::display_list::commands::CanvasId;
use libcompositing_rust::display_list::validate::validate_canvas_2d_tape;
use libcompositing_rust::ipc_types::{Compositing_Canvas2DCommandStreamSegment, Web_Bindings_PredefinedColorSpace};
use libgfx_rust::IntSize;
use std::collections::HashMap;
use std::ops::Range;

const RESERVED_CANVAS_ID_COUNT: u64 = 1 << 20;

#[derive(Default)]
pub struct Canvas2DContexts {
    clients: HashMap<WebContentClientId, ClientContexts>,
}

#[derive(Default)]
struct ClientContexts {
    reserved_ids: Range<u64>,
    contexts: HashMap<CanvasId, Context>,
}

struct Context {
    size: IntSize,
    state: Canvas2DState,
    drew_since_presenting: bool,
    drawing_count: u64,
    /// A canvas that is not double buffered shows the surface its context draws into, and holds no other.
    is_double_buffered: bool,
}

pub struct ContextCreation {
    pub canvas_id: CanvasId,
    pub size: IntSize,
    pub alpha: bool,
    pub will_read_frequently: bool,
    pub color_space: Web_Bindings_PredefinedColorSpace,
}

impl Canvas2DContexts {
    pub fn reserve_ids(&mut self, client: WebContentClientId, raster: &RasterHost) -> Result<Range<u64>, &'static str> {
        let contexts = self.clients.entry(client).or_default();
        if !contexts.reserved_ids.is_empty() {
            return Err("WebContent reserved canvas IDs before using up its range");
        }
        let first_id = raster.reserve_canvas_ids(RESERVED_CANVAS_ID_COUNT);
        contexts.reserved_ids = first_id..first_id + RESERVED_CANVAS_ID_COUNT;
        Ok(contexts.reserved_ids.clone())
    }

    pub fn create(
        &mut self,
        client: WebContentClientId,
        raster: &RasterHost,
        creation: ContextCreation,
    ) -> Result<(), &'static str> {
        let contexts = self.clients.entry(client).or_default();
        // NB: WebContent names its contexts with the IDs of its range in order, so each ID names one context only.
        if contexts.reserved_ids.is_empty() || creation.canvas_id.0 != contexts.reserved_ids.start {
            return Err("WebContent named a 2D canvas context with an ID other than the next one it reserved");
        }
        contexts.reserved_ids.start += 1;
        // NB: A context that cannot be created is not a protocol violation: commands recorded for it are dropped.
        if raster.create_canvas_2d_context(
            client.0,
            creation.canvas_id,
            creation.size,
            creation.alpha,
            creation.will_read_frequently,
            creation.color_space,
        ) {
            contexts.contexts.insert(
                creation.canvas_id,
                Context {
                    size: creation.size,
                    state: Canvas2DState::default(),
                    drew_since_presenting: false,
                    drawing_count: 0,
                    // A canvas that draws in memory presents onto the GPU.
                    is_double_buffered: creation.will_read_frequently,
                },
            );
        }
        Ok(())
    }

    pub(crate) fn size(&self, client: WebContentClientId, canvas_id: CanvasId) -> Option<IntSize> {
        Some(self.clients.get(&client)?.contexts.get(&canvas_id)?.size)
    }

    /// The canvas shows the same pixels for as long as this answers the same.
    pub(crate) fn drawing_count(&self, client: WebContentClientId, canvas_id: CanvasId) -> Option<u64> {
        Some(self.clients.get(&client)?.contexts.get(&canvas_id)?.drawing_count)
    }

    pub fn destroy(&mut self, client: WebContentClientId, raster: &RasterHost, canvas_id: CanvasId) {
        let Some(contexts) = self.clients.get_mut(&client) else {
            return;
        };
        if contexts.contexts.remove(&canvas_id).is_some() {
            raster.destroy_canvas_2d_context(client.0, canvas_id);
        }
    }

    /// A canvas with drawing it has not presented stays double buffered where a context can show it.
    pub fn stop_double_buffering(
        &mut self,
        client: WebContentClientId,
        raster: &RasterHost,
        canvas_id: CanvasId,
        some_context_draws_it: impl FnOnce() -> bool,
    ) {
        let Some(context) = self.context_mut(client, canvas_id) else {
            return;
        };
        if !context.is_double_buffered || (context.drew_since_presenting && some_context_draws_it()) {
            return;
        }
        context.is_double_buffered = !raster.try_stop_double_buffering_canvas_2d_context(client.0, canvas_id);
        // The drawing it has not presented shows now.
        if !context.is_double_buffered && context.drew_since_presenting {
            raster.try_present_canvas_2d_context(client.0, canvas_id);
        }
    }

    pub fn double_buffer_again_if_presented(
        &mut self,
        client: WebContentClientId,
        raster: &RasterHost,
        canvas_id: CanvasId,
    ) {
        let Some(context) = self.context_mut(client, canvas_id) else {
            return;
        };
        if !context.is_double_buffered && !context.drew_since_presenting {
            context.is_double_buffered = raster.try_resume_double_buffering_canvas_2d_context(client.0, canvas_id);
        }
    }

    fn context_mut(&mut self, client: WebContentClientId, canvas_id: CanvasId) -> Option<&mut Context> {
        self.clients.get_mut(&client)?.contexts.get_mut(&canvas_id)
    }

    /// Answers the canvases that presented new content.
    pub fn play_stream(
        &mut self,
        client: WebContentClientId,
        raster: &RasterHost,
        segments: &[Compositing_Canvas2DCommandStreamSegment],
        some_context_draws: &dyn Fn(CanvasId) -> bool,
    ) -> Result<Vec<CanvasId>, &'static str> {
        if segments
            .iter()
            .any(|segment| validate_canvas_2d_tape(&segment.tape).is_err())
        {
            return Err("WebContent sent a canvas 2D stream that does not validate");
        }
        let Some(contexts) = self.clients.get_mut(&client) else {
            return Ok(Vec::new());
        };
        // What is drawn into a canvas that is not double buffered shows at once, so a canvas that the stream leaves
        // with drawing it has not presented is double buffered again first.
        let mut draws_without_presenting: HashMap<CanvasId, bool> = HashMap::new();
        for segment in segments {
            let Some(context) = contexts.contexts.get(&segment.canvas_id) else {
                continue;
            };
            if context.is_double_buffered {
                continue;
            }
            let drew = draws_without_presenting
                .entry(segment.canvas_id)
                .or_insert(context.drew_since_presenting);
            *drew = (*drew || !segment.tape.is_empty()) && !segment.present;
        }
        for (canvas_id, drew) in draws_without_presenting {
            if drew
                && some_context_draws(canvas_id)
                && let Some(context) = contexts.contexts.get_mut(&canvas_id)
            {
                context.is_double_buffered = raster.try_resume_double_buffering_canvas_2d_context(client.0, canvas_id);
            }
        }

        let mut canvases_that_presented = Vec::new();
        let mut contexts_that_read_gpu_pixels_that_change_outside_skia = Vec::new();
        for segment in segments {
            // The canvas may have been destroyed while this segment was pending in
            // WebContent, so a missing context is not a protocol violation.
            let Some(Context {
                state,
                drew_since_presenting,
                drawing_count,
                ..
            }) = contexts.contexts.get_mut(&segment.canvas_id)
            else {
                continue;
            };
            if !segment.tape.is_empty() {
                let mut painting = raster.begin_canvas_2d_painting(client.0, segment.canvas_id);
                *drawing_count += u64::from(painting.play_tape(&segment.tape, state));
                if painting.end_reporting_whether_it_read_gpu_pixels_that_change_outside_skia()
                    && !contexts_that_read_gpu_pixels_that_change_outside_skia.contains(&segment.canvas_id)
                {
                    contexts_that_read_gpu_pixels_that_change_outside_skia.push(segment.canvas_id);
                }
                *drew_since_presenting = true;
            }
            if segment.present
                && *drew_since_presenting
                && raster.try_present_canvas_2d_context(client.0, segment.canvas_id)
            {
                *drew_since_presenting = false;
                canvases_that_presented.push(segment.canvas_id);
            }
        }
        canvases_that_presented.sort_unstable();
        canvases_that_presented.dedup();
        // Video frames stay held only until WebContent releases them, and WebGL draws its next frame outside Skia, both
        // after this stream, so the GPU has to have finished reading them by then.
        if !contexts_that_read_gpu_pixels_that_change_outside_skia.is_empty() {
            raster.flush_canvas_2d_contexts(client.0, &contexts_that_read_gpu_pixels_that_change_outside_skia);
        }
        Ok(canvases_that_presented)
    }

    pub fn forget_client(&mut self, client: WebContentClientId) {
        self.clients.remove(&client);
    }
}
