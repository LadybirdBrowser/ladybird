/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::canvas_2d_recordings::{Goal, Recordings, Segment, StreamPosition};
use crate::host::WebContentClientId;
use crate::prepared_web_content::PreparedCanvas2DSegment;
use crate::raster_host::{Canvas2DPainter, Canvas2DResources, RasterHost};
use crate::surfaces::painting_surface::PaintingSurface;
use crate::surfaces::presentable_surface::{PresentableSurface, PresentableSurfacePool};
use crate::webgl::host::WebGLHost;
use libcompositing_rust::display_list::canvas_2d::{Canvas2DTapeSummary, state_commands_of_canvas_2d_tape};
use libcompositing_rust::display_list::canvas_2d_recorder::is_valid_canvas_2d_size;
use libcompositing_rust::display_list::canvas_2d_replay::{Canvas2DPixelWrite, Canvas2DState};
use libcompositing_rust::display_list::commands::{CanvasId, ImageFrameResourceId};
use libcompositing_rust::display_list::replay::{OpaqueSurface, OpaqueVideoFrame};
use libcompositing_rust::ipc_types::Web_Bindings_PredefinedColorSpace;
use libgfx_rust::{Color, IntSize};
use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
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

/// The most that the tapes hold which a canvas that something shows has not drawn yet. It bounds how long a frame waits
/// for the canvas to draw, and lets the GPU start on a canvas with much to draw before a frame needs it.
const LARGEST_TAPES_OF_SHOWN_CANVAS: usize = 1024 * 1024;

/// The most that the canvases of a client which nothing shows have not drawn yet, together with those that are shown.
const LARGEST_TAPES_OF_CLIENT: usize = 8 * 1024 * 1024;
const MOST_IMAGE_FRAMES_OF_CLIENT: usize = 1024;
const LARGEST_IMAGE_FRAMES_OF_CLIENT: usize = 64 * 1024 * 1024;

struct RecordedCommands {
    tape: Vec<u8>,
    summary: Canvas2DTapeSummary,
    resources: Option<Canvas2DResources>,
}

#[derive(Default)]
struct ClientContexts {
    reserved_ids: Range<u64>,
    contexts: HashMap<CanvasId, Context>,
    recordings: Recordings<RecordedCommands>,
}

/// Whom canvases draw for, and with what.
struct Drawing<'a> {
    client: WebContentClientId,
    raster: &'a RasterHost,
    canvas_switches: &'a mut CanvasSwitches,
}

impl ClientContexts {
    fn record(
        &mut self,
        client: WebContentClientId,
        raster: &RasterHost,
        canvas_id: CanvasId,
        tape: Vec<u8>,
        summary: Canvas2DTapeSummary,
    ) {
        let resources = raster.keep_canvas_2d_resources(client, &summary);
        let image_frames = summary.image_frame_ids.iter().map(|&id| {
            let frame = resources
                .as_ref()
                .and_then(|resources| resources.image_frame(ImageFrameResourceId(id)));
            (id, frame.map_or(0, |frame| frame.size_in_bytes()))
        });
        let canvases_read = summary
            .canvas_ids
            .iter()
            .map(|&id| CanvasId(id))
            .filter(|id| *id != canvas_id && self.contexts.contains_key(id))
            .collect();
        let segment = Segment {
            canvases_read,
            image_frames: image_frames.collect(),
            replaces_every_pixel: summary.replaces_every_pixel,
            size: tape.len(),
            commands: RecordedCommands {
                tape,
                summary,
                resources,
            },
        };
        self.recordings.record(canvas_id, segment);
    }

    /// Forgets the draws that nothing will see, of which only the changes to the state of the context matter.
    fn drop_overwritten_draws(&mut self, canvas_id: CanvasId, drawing: &Drawing<'_>) {
        let context = self.contexts.get_mut(&canvas_id).expect("the canvas has a context");
        let dropped = self
            .recordings
            .take_overwritten_segments(canvas_id, context.presented.position);
        let mut state_commands = Vec::new();
        for commands in dropped {
            state_commands.extend(state_commands_of_canvas_2d_tape(&commands.tape));
        }
        if !state_commands.is_empty() {
            context.play(drawing, &state_commands, None, &HashMap::new());
        }
    }

    /// Has canvases draw what they recorded until each goal is reached.
    fn draw_up_to(&mut self, mut goals: Vec<Goal>, drawing: &mut Drawing<'_>) {
        let mut canvases_that_read_gpu_pixels_that_change_outside_skia = BTreeSet::new();
        while let Some(segment) = self.recordings.take_next_segment_to_draw(&mut goals) {
            let commands = &segment.commands;
            let draw_surfaces_of_canvases_read: HashMap<CanvasId, Rc<PaintingSurface>> = commands
                .summary
                .canvas_ids
                .iter()
                .filter_map(|&id| Some((CanvasId(id), self.contexts.get(&CanvasId(id))?.draw_surface.clone())))
                .collect();
            let context = self
                .contexts
                .get_mut(&segment.canvas_id)
                .expect("a canvas with a recording has a context");
            if commands.summary.draws && segment.position > context.presented.position {
                context.will_draw_past_presented_content(drawing.raster);
            }
            drawing
                .canvas_switches
                .will_draw_into(drawing.raster, segment.canvas_id, &context.draw_surface);
            if context.play(
                drawing,
                &commands.tape,
                commands.resources.as_ref(),
                &draw_surfaces_of_canvases_read,
            ) {
                canvases_that_read_gpu_pixels_that_change_outside_skia.insert(segment.canvas_id);
            }
        }
        // The GPU has to have finished reading by the time that the pixels change.
        for canvas_id in canvases_that_read_gpu_pixels_that_change_outside_skia {
            drawing.raster.flush(&self.contexts[&canvas_id].draw_surface);
        }
    }

    /// Has the canvas draw what it shows, for something that asks for the pixels.
    fn draw_presented_content(&mut self, canvas_id: CanvasId, drawing: &mut Drawing<'_>) -> Option<&mut Context> {
        let position = self.contexts.get(&canvas_id)?.presented.position;
        self.draw_up_to(vec![Goal { canvas_id, position }], drawing);
        let context = self.contexts.get_mut(&canvas_id)?;
        context.presented.presents_since_pixels_were_asked_for = Some(0);
        Some(context)
    }

    fn recordings_exceed_limits(&self) -> bool {
        self.recordings.size() > LARGEST_TAPES_OF_CLIENT
            || self.recordings.size_of_image_frames() > LARGEST_IMAGE_FRAMES_OF_CLIENT
            || self.recordings.image_frame_count() > MOST_IMAGE_FRAMES_OF_CLIENT
    }

    /// Has the canvas draw all that it shows, or all that it recorded where it has drawn that already.
    fn draw_what_canvas_shows_or_recorded(&mut self, canvas_id: CanvasId, drawing: &mut Drawing<'_>) {
        let mut position = self.contexts[&canvas_id].presented.position;
        if !self.recordings.has_segment_up_to(canvas_id, position) {
            position = self.recordings.latest_position();
        }
        self.draw_up_to(vec![Goal { canvas_id, position }], drawing);
    }

    // NB: A canvas draws far more than the excess at once. It would otherwise be over the limit again with the next
    //     stream, and each of them would then move between canvases and submit GPU work for little drawing.
    fn draw_what_exceeds_limits(&mut self, canvases_that_recorded: &[CanvasId], drawing: &mut Drawing<'_>) {
        let mut drew = false;
        for &canvas_id in canvases_that_recorded {
            while self.contexts[&canvas_id].presented.something_may_show_it()
                && self.recordings.size_of_canvas(canvas_id) > LARGEST_TAPES_OF_SHOWN_CANVAS
            {
                self.draw_what_canvas_shows_or_recorded(canvas_id, drawing);
                drew = true;
            }
        }
        while self.recordings_exceed_limits()
            && let Some(canvas_id) = self.recordings.canvas_that_waited_longest()
        {
            self.draw_what_canvas_shows_or_recorded(canvas_id, drawing);
            drew = true;
        }
        if drew {
            drawing.raster.submit_gpu_work_without_waiting();
        }
    }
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
    /// The canvas shows what it recorded up to here.
    position: StreamPosition,
    /// Whether the draw surface holds nothing that the canvas recorded after the position. It can still miss some of
    /// what the canvas recorded before.
    is_on_draw_surface: bool,
    /// Made where something needs the content on a surface of its own.
    copy: Option<Rc<PresentableSurface>>,
    surfaces_for_copies: PresentableSurfacePool,
    /// None before the canvas presents what it drew for the first time.
    presents_since_pixels_were_asked_for: Option<u32>,
}

impl PresentedContent {
    fn replace_with_content_of_draw_surface(&mut self, raster: &RasterHost, position: StreamPosition) {
        self.position = position;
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
        presented.replace_with_content_of_draw_surface(raster, StreamPosition::default());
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

    /// Answers whether the commands read pixels on the GPU that change outside Skia: a video frame or a WebGL canvas.
    fn play(
        &mut self,
        &Drawing { client, raster, .. }: &Drawing<'_>,
        tape: &[u8],
        resources: Option<&Canvas2DResources>,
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
            // A 2D source resolves to the surface its context draws into, which holds exactly the commands recorded
            // before the draw by now.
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
                if let Some(frame) = resources.and_then(|resources| resources.image_frame(id)) {
                    raster.write_image_frame(draw_surface, &frame, position);
                }
            }
            Canvas2DPixelWrite::PutPixels {
                pixels,
                position,
                size,
                color_space,
            } => raster.write_pixels(draw_surface, pixels, position, size, color_space.into()),
        };
        raster.with_canvas_2d_resources(client, resources, || {
            state.play_tape(
                tape,
                painter.raster_painter(),
                held_video_frame,
                canvas_surface,
                write_pixels,
            );
        });
        raster.canvas_2d_took_up_video_frame_on_gpu(client) || read_webgl_canvas_on_gpu.get()
    }

    fn will_draw_past_presented_content(&mut self, raster: &RasterHost) {
        let has_presented = self.presented.presents_since_pixels_were_asked_for.is_some();
        if has_presented {
            self.presented.copy(raster, &self.draw_surface);
        }
        self.presented.is_on_draw_surface = false;
    }

    fn present(&mut self, raster: &RasterHost, position: StreamPosition) {
        self.presented.replace_with_content_of_draw_surface(raster, position);
        let presents = self.presented.presents_since_pixels_were_asked_for;
        self.presented.presents_since_pixels_were_asked_for =
            Some(presents.map_or(0, |presents| presents.saturating_add(1)));
        self.drew_since_presenting = false;
    }

    fn shown_surface(&mut self, raster: &RasterHost) -> Rc<PaintingSurface> {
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

    /// The canvases that still have to read the canvas do so first.
    pub fn destroy(&mut self, client: WebContentClientId, raster: &RasterHost, canvas_id: CanvasId) {
        let Some((contexts, mut drawing)) = self.contexts_to_draw_with(client, raster) else {
            return;
        };
        let goals = contexts.recordings.goals_of_readers(canvas_id);
        contexts.draw_up_to(goals, &mut drawing);
        contexts.recordings.forget_canvas(canvas_id);
        contexts.contexts.remove(&canvas_id);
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
        let (contexts, mut drawing) = self.contexts_to_draw_with(client, raster)?;
        let context = contexts.draw_presented_content(canvas_id, &mut drawing)?;
        Some(context.shown_surface(raster))
    }

    /// The surface that holds what the canvas shows now, for the window server to show.
    pub fn presentable_surface(
        &mut self,
        client: WebContentClientId,
        raster: &RasterHost,
        canvas_id: CanvasId,
    ) -> Option<Rc<PresentableSurface>> {
        let (contexts, mut drawing) = self.contexts_to_draw_with(client, raster)?;
        let context = contexts.draw_presented_content(canvas_id, &mut drawing)?;
        context.presented.copy(raster, &context.draw_surface).cloned()
    }

    /// The surface that holds everything that the context of the canvas drew.
    pub fn draw_surface(
        &mut self,
        client: WebContentClientId,
        raster: &RasterHost,
        canvas_id: CanvasId,
    ) -> Option<Rc<PaintingSurface>> {
        let (contexts, mut drawing) = self.contexts_to_draw_with(client, raster)?;
        let position = contexts.recordings.latest_position();
        contexts.draw_up_to(vec![Goal { canvas_id, position }], &mut drawing);
        Some(contexts.contexts.get(&canvas_id)?.draw_surface.clone())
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

    fn contexts_to_draw_with<'a>(
        &'a mut self,
        client: WebContentClientId,
        raster: &'a RasterHost,
    ) -> Option<(&'a mut ClientContexts, Drawing<'a>)> {
        let drawing = Drawing {
            client,
            raster,
            canvas_switches: &mut self.canvas_switches,
        };
        Some((self.clients.get_mut(&client)?, drawing))
    }

    fn context(&self, client: WebContentClientId, canvas_id: CanvasId) -> Option<&Context> {
        self.clients.get(&client)?.contexts.get(&canvas_id)
    }

    fn context_mut(&mut self, client: WebContentClientId, canvas_id: CanvasId) -> Option<&mut Context> {
        self.clients.get_mut(&client)?.contexts.get_mut(&canvas_id)
    }

    /// Records the segments, which canvases draw once something needs their pixels. Answers the canvases that presented
    /// new content.
    pub fn record_stream(
        &mut self,
        client: WebContentClientId,
        raster: &RasterHost,
        segments: Vec<PreparedCanvas2DSegment>,
    ) -> Vec<CanvasId> {
        let Some((contexts, mut drawing)) = self.contexts_to_draw_with(client, raster) else {
            return Vec::new();
        };
        let mut canvases_that_recorded = Vec::new();
        let mut canvases_that_presented = Vec::new();
        let mut goals_that_cannot_wait = Vec::new();
        for segment in segments {
            let PreparedCanvas2DSegment {
                canvas_id,
                tape,
                summary,
                present,
            } = segment;
            // The canvas may have been destroyed while this segment was pending in
            // WebContent, so a missing context is not a protocol violation.
            if !contexts.contexts.contains_key(&canvas_id) {
                continue;
            }
            let draws = summary.draws;
            if !tape.is_empty() {
                // Video frames stay held only until WebContent releases them, and WebGL draws its next frame outside
                // Skia, both after this stream.
                let cannot_wait = summary.draws_video_frames
                    || summary
                        .canvas_ids
                        .iter()
                        .any(|&id| !contexts.contexts.contains_key(&CanvasId(id)));
                contexts.record(client, raster, canvas_id, tape, summary);
                canvases_that_recorded.push(canvas_id);
                if cannot_wait {
                    goals_that_cannot_wait.push(Goal {
                        canvas_id,
                        position: contexts.recordings.latest_position(),
                    });
                }
            }
            let position = contexts.recordings.latest_position();
            let context = contexts.contexts.get_mut(&canvas_id).expect("the canvas has a context");
            context.drawing_count += u64::from(draws);
            context.drew_since_presenting |= draws;
            if present && context.drew_since_presenting {
                context.present(raster, position);
                canvases_that_presented.push(canvas_id);
            }
        }
        for canvases in [&mut canvases_that_recorded, &mut canvases_that_presented] {
            canvases.sort_unstable();
            canvases.dedup();
        }

        for &canvas_id in &canvases_that_recorded {
            contexts.drop_overwritten_draws(canvas_id, &drawing);
        }
        contexts.draw_up_to(goals_that_cannot_wait, &mut drawing);
        contexts.draw_what_exceeds_limits(&canvases_that_recorded, &mut drawing);
        canvases_that_presented
    }

    pub fn forget_client(&mut self, client: WebContentClientId) {
        self.clients.remove(&client);
    }
}
