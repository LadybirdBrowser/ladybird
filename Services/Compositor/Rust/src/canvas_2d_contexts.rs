/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::host::WebContentClientId;
use crate::raster_host::{Canvas2DPainter, RasterHost};
use crate::surfaces::painting_surface::PaintingSurface;
use crate::surfaces::presentable_surface::PresentableSurfacePool;
use crate::webgl::host::WebGLHost;
use libcompositing_rust::display_list::canvas_2d_recorder::is_valid_canvas_2d_size;
use libcompositing_rust::display_list::canvas_2d_replay::{Canvas2DPixelWrite, Canvas2DState};
use libcompositing_rust::display_list::commands::CanvasId;
use libcompositing_rust::display_list::replay::{OpaqueSurface, OpaqueVideoFrame};
use libcompositing_rust::display_list::validate::validate_canvas_2d_tape;
use libcompositing_rust::ipc_types::{
    Compositing_Canvas2DCommandStreamSegment, Gfx_AlphaType, Web_Bindings_PredefinedColorSpace,
};
use libgfx_rust::{Color, IntPoint, IntSize};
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
    color_space: Web_Bindings_PredefinedColorSpace,
    painter: Canvas2DPainter,
    presented_surfaces: PresentableSurfacePool,
    state: Canvas2DState,
    drew_since_presenting: bool,
    drawing_count: u64,
    /// A canvas that is not double buffered shows the surface its context draws into, and holds no other.
    is_double_buffered: bool,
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
        Some(Self {
            painter: raster.begin_canvas_2d_painting(client, &draw_surface),
            draw_surface,
            color_space: creation.color_space,
            presented_surfaces: PresentableSurfacePool::default(),
            state: Canvas2DState::default(),
            drew_since_presenting: false,
            drawing_count: 0,
            // NB: A canvas that draws in memory still presents onto the GPU, if there is one. A present then uploads it
            //     once, instead of every composited frame uploading a fresh snapshot of it.
            is_double_buffered: creation.will_read_frequently,
        })
    }

    /// Answers whether the tape read pixels on the GPU that change outside Skia: a video frame or a WebGL canvas.
    fn play_tape(&mut self, client: WebContentClientId, raster: &RasterHost, tape: &[u8]) -> bool {
        let Self {
            draw_surface,
            color_space,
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
            if let Some(surface) = raster.canvas_surfaces().drawn_into(client, canvas_id) {
                return Some(surface);
            }
            let surface = raster.canvas_surfaces().shown(client, canvas_id)?;
            // WebGL draws into its surfaces outside Skia, which then can't order a later frame after a draw that reads
            // one.
            read_webgl_canvas_on_gpu.set(draws_on_gpu);
            Some(surface)
        };
        let write_pixels = |write: Canvas2DPixelWrite<'_>| match write {
            Canvas2DPixelWrite::Clear(color) => clear(raster, draw_surface, color, *color_space),
            Canvas2DPixelWrite::PutImageFrame(id, position) => {
                raster.write_image_frame(client, draw_surface, id, position);
            }
            Canvas2DPixelWrite::PutPixels {
                pixels,
                position,
                size,
                color_space,
            } => raster.write_pixels(
                draw_surface,
                pixels,
                position,
                size,
                Gfx_AlphaType::Unpremultiplied,
                color_space.into(),
            ),
        };
        let drew = state.play_tape(
            tape,
            painter.raster_painter(),
            held_video_frame,
            canvas_surface,
            write_pixels,
        );
        self.drawing_count += u64::from(drew);
        self.drew_since_presenting = true;
        raster.canvas_2d_took_up_video_frame_on_gpu(client) || read_webgl_canvas_on_gpu.get()
    }

    /// Makes what the context drew the content that the canvas shows, and answers whether it could.
    fn try_present(&mut self, client: WebContentClientId, raster: &RasterHost, canvas_id: CanvasId) -> bool {
        // The surface that a canvas shows without double buffering already holds the new content.
        if !self.is_double_buffered {
            raster.canvas_surfaces().show(client, canvas_id, &self.draw_surface);
            return true;
        }
        // Without a surface to copy it into, the canvas goes on showing what it showed before, and presents again with
        // its next commands.
        let Some(surface) = raster.copy_into_surface_of_pool(&mut self.presented_surfaces, &self.draw_surface) else {
            return false;
        };
        raster.canvas_surfaces().show(client, canvas_id, &surface);
        true
    }

    fn try_double_buffer_again(&mut self, client: WebContentClientId, raster: &RasterHost, canvas_id: CanvasId) {
        if let Some(surface) = raster.copy_into_surface_of_pool(&mut self.presented_surfaces, &self.draw_surface) {
            raster.canvas_surfaces().move_content(client, canvas_id, &surface);
            self.is_double_buffered = true;
        }
    }
}

fn clear(
    raster: &RasterHost,
    surface: &Rc<PaintingSurface>,
    color: Color,
    color_space: Web_Bindings_PredefinedColorSpace,
) {
    const MAX_STRIP_HEIGHT: i32 = 64;

    let IntSize { width, height } = surface.size();
    let strip = IntSize {
        width,
        height: height.min(MAX_STRIP_HEIGHT),
    };
    let alpha = color.alpha();
    let premultiply = |channel: u8| ((u32::from(channel) * u32::from(alpha) + 127) / 255) as u8;
    let pixel = Color::from_rgba(
        premultiply(color.red()),
        premultiply(color.green()),
        premultiply(color.blue()),
        alpha,
    );
    let pixel_count = strip.width as usize * strip.height as usize;
    let mut pixels = Vec::new();
    if pixels.try_reserve_exact(pixel_count).is_err() {
        return;
    }
    pixels.resize(pixel_count, pixel.0);
    for y in (0..height).step_by(strip.height as usize) {
        let position = IntPoint { x: 0, y };
        raster.write_pixels(
            surface,
            &pixels,
            position,
            strip,
            Gfx_AlphaType::Premultiplied,
            color_space,
        );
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
        let Some(mut context) = Context::new(client, raster, &creation) else {
            return Ok(());
        };
        if !context.try_present(client, raster, creation.canvas_id) {
            return Ok(());
        }
        raster
            .canvas_surfaces()
            .set_drawn_into(client, creation.canvas_id, context.draw_surface.clone());
        contexts.contexts.insert(creation.canvas_id, context);
        Ok(())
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
            raster.canvas_surfaces().remove(client, canvas_id);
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
        // NB: A canvas that draws in memory presents onto the GPU, where frames draw it without uploading it again.
        if context.draw_surface.gpu_backend_context() != raster.gpu_backend_context() {
            return;
        }
        context.is_double_buffered = false;
        context.presented_surfaces = PresentableSurfacePool::default();
        raster
            .canvas_surfaces()
            .move_content(client, canvas_id, &context.draw_surface);
        // The drawing it has not presented shows now.
        if context.drew_since_presenting {
            context.try_present(client, raster, canvas_id);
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
            context.try_double_buffer_again(client, raster, canvas_id);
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
                context.try_double_buffer_again(client, raster, canvas_id);
            }
        }

        let mut canvases_that_presented = Vec::new();
        let mut canvases_that_read_gpu_pixels_that_change_outside_skia = Vec::new();
        for segment in segments {
            // The canvas may have been destroyed while this segment was pending in
            // WebContent, so a missing context is not a protocol violation.
            let Some(context) = contexts.contexts.get_mut(&segment.canvas_id) else {
                continue;
            };
            if !segment.tape.is_empty() {
                self.canvas_switches
                    .will_draw_into(raster, segment.canvas_id, &context.draw_surface);
                if context.play_tape(client, raster, &segment.tape)
                    && !canvases_that_read_gpu_pixels_that_change_outside_skia.contains(&segment.canvas_id)
                {
                    canvases_that_read_gpu_pixels_that_change_outside_skia.push(segment.canvas_id);
                }
            }
            if segment.present
                && context.drew_since_presenting
                && context.try_present(client, raster, segment.canvas_id)
            {
                context.drew_since_presenting = false;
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
        Ok(canvases_that_presented)
    }

    pub fn forget_client(&mut self, client: WebContentClientId) {
        self.clients.remove(&client);
    }
}
