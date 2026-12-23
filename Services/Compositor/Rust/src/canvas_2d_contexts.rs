/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::host::WebContentClientId;
use crate::prepared_web_content::PreparedCanvas2DSegment;
use crate::raster_host::{Canvas2DPainter, RasterHost};
use crate::surfaces::painting_surface::PaintingSurface;
use crate::surfaces::presentable_surface::{PresentableSurface, PresentableSurfacePool};
use crate::webgl::host::WebGLHost;
use libcompositing_rust::display_list::canvas_2d_recorder::is_valid_canvas_2d_size;
use libcompositing_rust::display_list::canvas_2d_replay::{Canvas2DPixelWrite, Canvas2DState};
use libcompositing_rust::display_list::commands::CanvasId;
use libcompositing_rust::display_list::replay::{OpaqueSurface, OpaqueVideoFrame};
use libcompositing_rust::ipc_types::Web_Bindings_PredefinedColorSpace;
use libgfx_rust::{Color, IntSize};
use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

const RESERVED_CANVAS_ID_COUNT: u64 = 1 << 20;

// Skia starts a render task each time the drawing moves to another surface, and orders the tasks of a flush in a time
// that is cubic in their number where they alternate between the same surfaces.
const CANVAS_SWITCHES_PER_SKIA_FLUSH: usize = 64;

#[derive(Default)]
pub struct Canvas2DContexts {
    clients: HashMap<WebContentClientId, ClientContexts>,
    canvas_switches: CanvasSwitches,
}

#[derive(Default)]
struct CanvasSwitches {
    latest_canvas_drawn_into: Option<CanvasId>,
    count_since_flush: usize,
}

impl CanvasSwitches {
    fn will_draw_into(&mut self, raster: &RasterHost, canvas_id: CanvasId, surface: &PaintingSurface) {
        if surface.gpu_backend_context().is_null() || self.latest_canvas_drawn_into == Some(canvas_id) {
            return;
        }
        self.latest_canvas_drawn_into = Some(canvas_id);
        self.count_since_flush += 1;
        if self.count_since_flush > CANVAS_SWITCHES_PER_SKIA_FLUSH {
            self.count_since_flush = 0;
            raster.submit_gpu_work_without_waiting();
        }
    }
}

#[derive(Default)]
struct ClientContexts {
    reserved_ids: Range<u64>,
    contexts: HashMap<CanvasId, Context>,
}

struct Context {
    draw_surface: Rc<PaintingSurface>,
    painter: Canvas2DPainter,
    state: Canvas2DState,
    presented: PresentedContent,
    drew_since_presenting: bool,
    drawing_count: u64,
}

/// A canvas counts as one that nothing shows once it presented this often without anything asking for its pixels.
const PRESENTS_UNTIL_NOTHING_SHOWS_CANVAS: u32 = 8;

/// The content that a canvas shows, which is what its context had drawn when it last presented.
#[derive(Default)]
struct PresentedContent {
    generation: u64,
    is_on_draw_surface: bool,
    /// Made where something needs the content on a surface of its own.
    copy: Option<Rc<PresentableSurface>>,
    surfaces_for_copies: PresentableSurfacePool,
    /// None before the canvas presents what it drew for the first time.
    presents_since_pixels_were_asked_for: Option<u32>,
}

impl PresentedContent {
    fn replace_with_content_of_draw_surface(&mut self, raster: &RasterHost) {
        self.generation = raster.canvas_surfaces().next_content_generation();
        self.is_on_draw_surface = true;
        self.copy = None;
    }

    fn copy(&mut self, raster: &RasterHost, draw_surface: &Rc<PaintingSurface>) -> Option<&Rc<PresentableSurface>> {
        if self.copy.is_none() && self.is_on_draw_surface {
            self.copy = raster.copy_into_surface_of_pool(&mut self.surfaces_for_copies, draw_surface);
        }
        self.copy.as_ref()
    }

    fn something_may_show_it(&self) -> bool {
        self.presents_since_pixels_were_asked_for
            .is_some_and(|presents| presents < PRESENTS_UNTIL_NOTHING_SHOWS_CANVAS)
    }
}

impl Context {
    fn new(client: WebContentClientId, raster: &RasterHost, creation: &ContextCreation) -> Option<Self> {
        if !is_valid_canvas_2d_size(creation.size) {
            return None;
        }
        // https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-will-read-frequently
        // "When a CanvasSettings object's will read frequently is true, the user agent may optimize the canvas for
        //  readback operations."
        // NB: The canvas then draws in memory, where a readback copies its pixels instead of waiting for the GPU.
        let draw_surface = raster.create_canvas_2d_surface(
            creation.size,
            creation.alpha,
            creation.will_read_frequently,
            creation.color_space,
        )?;
        // https://html.spec.whatwg.org/multipage/canvas.html#the-canvas-settings:concept-canvas-alpha
        // "Thus, the bitmap of such a context starts off as opaque black instead of transparent black"
        // AD-HOC: Skia hands out a fully transparent surface by default; only clear when alpha is disabled.
        if !creation.alpha {
            raster.clear(&draw_surface, Color::from_rgb(0, 0, 0));
        }
        let mut presented = PresentedContent::default();
        presented.replace_with_content_of_draw_surface(raster);
        Some(Self {
            painter: raster.begin_canvas_2d_painting(client, &draw_surface),
            draw_surface,
            state: Canvas2DState::default(),
            presented,
            drew_since_presenting: false,
            drawing_count: 0,
        })
    }

    fn draws_in_memory_beside_gpu(&self, raster: &RasterHost) -> bool {
        self.draw_surface.gpu_backend_context() != raster.gpu_backend_context()
    }

    /// Answers whether the segment read pixels on the GPU that change outside Skia: a video frame or a WebGL canvas.
    fn play(
        &mut self,
        client: WebContentClientId,
        raster: &RasterHost,
        segment: &PreparedCanvas2DSegment,
        draw_surfaces_of_canvases_read: &HashMap<CanvasId, Rc<PaintingSurface>>,
    ) -> bool {
        let Self {
            draw_surface,
            painter,
            state,
            ..
        } = self;
        let draws_on_gpu = !draw_surface.gpu_backend_context().is_null();
        let read_webgl_canvas_on_gpu = Cell::new(false);
        let held_video_frame = |sink_handle, generation| -> Option<OpaqueVideoFrame> {
            let (frame, _) = raster.held_video_frame(client, sink_handle, generation)?;
            Some(frame)
        };
        let canvas_surface = |canvas_id| -> Option<OpaqueSurface> {
            // A 2D source resolves to the surface its context draws into: the shared command stream replays in
            // recording order, so at this point the surface holds exactly the commands recorded before the draw.
            if let Some(surface) = draw_surfaces_of_canvases_read.get(&canvas_id) {
                return Some(surface.clone());
            }
            let surface = raster
                .canvas_surfaces()
                .surface_of_webgl_or_placeholder_canvas(client, canvas_id)?;
            // WebGL draws into its surfaces outside Skia, which then can't order a later frame after a draw that reads
            // one.
            read_webgl_canvas_on_gpu.set(draws_on_gpu);
            Some(surface)
        };
        let write_pixels = |write: Canvas2DPixelWrite<'_>| match write {
            Canvas2DPixelWrite::PutImageFrame(id, position) => {
                raster.write_image_frame(client, draw_surface, id, position);
            }
            Canvas2DPixelWrite::PutPixels {
                pixels,
                position,
                size,
                color_space,
            } => raster.write_pixels(draw_surface, pixels, position, size, color_space.into()),
        };
        let resources = raster.keep_canvas_2d_resources(client, &segment.summary);
        raster.with_canvas_2d_resources(client, resources.as_ref(), || {
            state.play_tape(
                &segment.tape,
                painter.raster_painter(),
                held_video_frame,
                canvas_surface,
                write_pixels,
            );
        });
        self.drawing_count += u64::from(segment.summary.draws);
        self.drew_since_presenting |= segment.summary.draws;
        raster.canvas_2d_took_up_video_frame_on_gpu(client) || read_webgl_canvas_on_gpu.get()
    }

    fn will_draw(&mut self, raster: &RasterHost) {
        if self.presented.something_may_show_it() {
            self.presented.copy(raster, &self.draw_surface);
        }
        self.presented.is_on_draw_surface = false;
    }

    fn present(&mut self, raster: &RasterHost) {
        self.presented.replace_with_content_of_draw_surface(raster);
        let presents = self.presented.presents_since_pixels_were_asked_for;
        self.presented.presents_since_pixels_were_asked_for =
            Some(presents.map_or(0, |presents| presents.saturating_add(1)));
        self.drew_since_presenting = false;
    }

    fn shown_surface(&mut self, raster: &RasterHost) -> Rc<PaintingSurface> {
        self.presented.presents_since_pixels_were_asked_for = Some(0);
        // NB: The copy of what a canvas draws in memory is on the GPU, if there is one. The canvas is then uploaded
        //     once for each present, instead of by every frame that draws it.
        if (!self.presented.is_on_draw_surface || self.draws_in_memory_beside_gpu(raster))
            && let Some(copy) = self.presented.copy(raster, &self.draw_surface)
        {
            return copy.painting_surface().clone();
        }
        self.draw_surface.clone()
    }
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
        let first_id = raster.canvas_surfaces().reserve_ids(RESERVED_CANVAS_ID_COUNT);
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
        if let Some(context) = Context::new(client, raster, &creation) {
            contexts.contexts.insert(creation.canvas_id, context);
        }
        Ok(())
    }

    /// The canvas shows the same pixels for as long as this answers the same.
    pub(crate) fn drawing_count(&self, client: WebContentClientId, canvas_id: CanvasId) -> Option<u64> {
        Some(self.context(client, canvas_id)?.drawing_count)
    }

    pub fn destroy(&mut self, client: WebContentClientId, canvas_id: CanvasId) {
        if let Some(contexts) = self.clients.get_mut(&client) {
            contexts.contexts.remove(&canvas_id);
        }
    }

    /// The canvas shows the same content for as long as this answers the same.
    pub fn generation_of_shown_content(&self, client: WebContentClientId, canvas_id: CanvasId) -> Option<u64> {
        Some(self.context(client, canvas_id)?.presented.generation)
    }

    /// The surface that holds what the canvas shows now.
    pub fn shown_surface(
        &mut self,
        client: WebContentClientId,
        raster: &RasterHost,
        canvas_id: CanvasId,
    ) -> Option<Rc<PaintingSurface>> {
        Some(self.context_mut(client, canvas_id)?.shown_surface(raster))
    }

    /// The surface that holds what the canvas shows now, for the window server to show.
    pub fn presentable_surface(
        &mut self,
        client: WebContentClientId,
        raster: &RasterHost,
        canvas_id: CanvasId,
    ) -> Option<Rc<PresentableSurface>> {
        let context = self.context_mut(client, canvas_id)?;
        context.presented.presents_since_pixels_were_asked_for = Some(0);
        context.presented.copy(raster, &context.draw_surface).cloned()
    }

    /// The surface that holds everything that the context of the canvas drew.
    pub fn draw_surface(&self, client: WebContentClientId, canvas_id: CanvasId) -> Option<Rc<PaintingSurface>> {
        Some(self.context(client, canvas_id)?.draw_surface.clone())
    }

    /// Lets go of the surfaces that a canvas which stopped changing does not need.
    pub fn canvas_came_to_rest(
        &mut self,
        client: WebContentClientId,
        raster: &RasterHost,
        canvas_id: CanvasId,
        some_context_draws_it: impl FnOnce() -> bool,
    ) {
        let Some(context) = self.context_mut(client, canvas_id) else {
            return;
        };
        if context.draws_in_memory_beside_gpu(raster)
            || (!context.presented.is_on_draw_surface && some_context_draws_it())
        {
            return;
        }
        context.presented.copy = None;
        context.presented.surfaces_for_copies = PresentableSurfacePool::default();
    }

    fn context(&self, client: WebContentClientId, canvas_id: CanvasId) -> Option<&Context> {
        self.clients.get(&client)?.contexts.get(&canvas_id)
    }

    fn context_mut(&mut self, client: WebContentClientId, canvas_id: CanvasId) -> Option<&mut Context> {
        self.clients.get_mut(&client)?.contexts.get_mut(&canvas_id)
    }

    /// Answers the canvases that presented new content.
    pub fn play_stream(
        &mut self,
        client: WebContentClientId,
        raster: &RasterHost,
        segments: &[PreparedCanvas2DSegment],
    ) -> Vec<CanvasId> {
        let Some(contexts) = self.clients.get_mut(&client) else {
            return Vec::new();
        };
        let mut canvases_that_presented = Vec::new();
        let mut canvases_that_read_gpu_pixels_that_change_outside_skia = Vec::new();
        for segment in segments {
            let draw_surfaces_of_canvases_read: HashMap<CanvasId, Rc<PaintingSurface>> = segment
                .summary
                .canvas_ids
                .iter()
                .filter_map(|&id| Some((CanvasId(id), contexts.contexts.get(&CanvasId(id))?.draw_surface.clone())))
                .collect();
            // The canvas may have been destroyed while this segment was pending in
            // WebContent, so a missing context is not a protocol violation.
            let Some(context) = contexts.contexts.get_mut(&segment.canvas_id) else {
                continue;
            };
            if segment.summary.draws {
                context.will_draw(raster);
            }
            if !segment.tape.is_empty() {
                self.canvas_switches
                    .will_draw_into(raster, segment.canvas_id, &context.draw_surface);
                if context.play(client, raster, segment, &draw_surfaces_of_canvases_read)
                    && !canvases_that_read_gpu_pixels_that_change_outside_skia.contains(&segment.canvas_id)
                {
                    canvases_that_read_gpu_pixels_that_change_outside_skia.push(segment.canvas_id);
                }
            }
            if segment.present && context.drew_since_presenting {
                context.present(raster);
                canvases_that_presented.push(segment.canvas_id);
            }
        }
        canvases_that_presented.sort_unstable();
        canvases_that_presented.dedup();
        // Video frames stay held only until WebContent releases them, and WebGL draws its next frame outside Skia, both
        // after this stream, so the GPU has to have finished reading them by then.
        for canvas_id in canvases_that_read_gpu_pixels_that_change_outside_skia {
            raster.flush(&contexts.contexts[&canvas_id].draw_surface);
        }
        canvases_that_presented
    }

    pub fn forget_client(&mut self, client: WebContentClientId) {
        self.clients.remove(&client);
    }
}
