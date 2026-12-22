/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How the frames of one context are presented: which frame is next, what of it to repaint, the layers it is painted
//! in, and the rasters of it the backing stores and the window server hold. The painting itself is done by the raster
//! host.

mod damage;
mod layer_overlay;
mod layers;
pub mod pacing;
mod tile_keying;
mod tiles;
mod window_server;

use crate::backing_stores::{AllocationOutcome, BackingStores, Publication, StorePublication, StoreResizeOutcome};
use crate::context_scene::ContextScene;
use crate::core::messages::display_list_timing_enabled;
use crate::frame_inputs::FrameInputs;
use crate::host::{ContextTimer, Host, PendingFrame, WebContentClientId};
use crate::layer_plan::{LayerPlan, LayerPlanForFrame, PendingLayerPlan, StackPreparationTask};
use crate::raster_host::{LiveContent, PaintingResources, RasterHost, SurfaceBlend, SurfaceSampling};
use crate::remote_layers::LayerOfContext;
use crate::surfaces::painting_surface::{PaintingSurface, PixelRange};
use crate::surfaces::presentable_surface::PresentableSurface;
use crate::window_server::{FrameSublayer, PlannedSublayer, WindowServer, sublayers_for_frame};
use ak::time::{Duration, MonotonicTime};
use damage::{FrameDamage, PaintedFrame, StoreDamage};
use layer_overlay::LayerOverlaySwitch;
use layers::ContextLayers;
use libcompositing_rust::display_list::commands::{CanvasId, CompositorContextId, VideoSinkHandle};
use libcompositing_rust::display_list::layers::SpaceToFrame;
use libcompositing_rust::display_list::raster_caches::RasterCaches;
use libcompositing_rust::display_list::replay::{
    CompositedContexts, CompositedInto, CompositingInsideEffects, NoCompositedContexts, OpaqueSurface,
    OpaqueVideoFrame, ReplayCanvas, ReplayFrame, ReplaySelection, ResolvedCompositedContext, composite_inside_effects,
    replay_display_list,
};
use libcompositing_rust::host::{FfiRaster, FfiRasterPainter};
use libcompositing_rust::ipc_types::Compositing_CompositorLayersDescription as CompositorLayersDescription;
use libcompositing_rust::ipc_types::render_clock_server::messages::RequestWorkerDisplayTickResponse;
use libcompositing_rust::scrolling::DisplayList;
use libgfx_rust::{
    AffineTransform, Color, FloatMatrix4x4, FloatPoint, FloatRect, FloatSize, IntPoint, IntRect, IntSize,
    enclosing_int_rect,
};
use pacing::PacedTickRequest;
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::rc::Rc;
use tile_keying::{PendingTileKeying, TileKeyingAttempt};

const BACKING_STORE_SHRINK_DELAY: Duration = Duration::from_milliseconds(3000);
const SURPLUS_STORE_RETIREMENT_DELAY: Duration = Duration::from_milliseconds(3000);
// A tab the user left is likely to stay in the background for long, and the surfaces of many such tabs add up, so its
// context soon keeps only the store that holds its latest frame.
const TIME_HIDDEN_BEFORE_RETIRING_STORES: Duration = Duration::from_milliseconds(300);
// A store that is still rendered into, shown or read when the hidden context retires its stores is retired this much
// later.
const HIDDEN_STORE_RETIREMENT_RETRY_DELAY: Duration = Duration::from_milliseconds(3000);
// The store that holds the latest frame stays a little longer for a user who comes right back. Until the frame that the
// context presents once it is shown again after that, whoever shows the tab shows the background color of its page. A
// remote layer goes on showing the frame of the tab it showed before instead, so the store goes with the others there.
const TIME_HIDDEN_BEFORE_RETIRING_LAST_STORE: Duration = Duration::from_milliseconds(10_000);
// The system may purge the tiles once the spare stores go. Tiles it cannot purge are dropped then.
const TIME_HIDDEN_BEFORE_TILES_MAY_BE_PURGED: Duration = TIME_HIDDEN_BEFORE_RETIRING_STORES;
// The system purges tiles only when it runs short of memory, so those it left alone are dropped after a while. While the
// tab that is shown again rasters its tiles anew, the store that is kept shows its latest frame, or the remote layer that
// shows it goes on showing the frame of the tab it showed before.
const TIME_HIDDEN_BEFORE_DROPPING_TILES: Duration = Duration::from_milliseconds(10_000);

pub trait NestedContexts: CompositedContexts {
    fn frame_generation_of(&self, child_context_id: CompositorContextId) -> Option<u64>;
}

impl NestedContexts for NoCompositedContexts {
    fn frame_generation_of(&self, _child_context_id: CompositorContextId) -> Option<u64> {
        None
    }
}

/// What presenting a frame of a context works with besides the context's own state.
pub struct PresentingEnvironment<'a> {
    pub context_id: CompositorContextId,
    pub web_content_client_id: WebContentClientId,
    /// The remote layer that the context belongs to, if it belongs to one.
    pub remote_layer: Option<LayerOfContext>,
    pub raster: &'a RasterHost,
    pub raster_caches_of_contexts: &'a RasterCachesOfContexts,
    pub host: &'a Host,
    pub now: MonotonicTime,
    pub has_gpu: bool,
    pub window_server_may_show_high_dynamic_range: bool,
    pub nested_contexts: &'a dyn NestedContexts,
}

impl PresentingEnvironment<'_> {
    fn current_video_frame(&self, sink_handle: VideoSinkHandle) -> Option<OpaqueVideoFrame> {
        let frame = self
            .raster
            .current_video_frame(self.web_content_client_id, sink_handle)?;
        Some(frame)
    }

    fn current_canvas_surface(&self, canvas_id: CanvasId) -> Option<OpaqueSurface> {
        let surface = self
            .raster
            .surface_shown_by_canvas(self.web_content_client_id, canvas_id)?;
        Some(surface)
    }

    pub fn window_server_of_remote_layer(&self) -> Option<&dyn WindowServer> {
        self.remote_layer
            .as_ref()
            .map(|remote_layer| &*remote_layer.window_server)
    }

    fn paint(
        &self,
        surface: &Rc<PaintingSurface>,
        resources: PaintingResources,
        allows_lcd_text: bool,
        gain_map_headroom: Option<f32>,
        paint: impl FnOnce(ReplayCanvas<'_, FfiRasterPainter>),
    ) {
        let key = (self.context_id, resources);
        let mut raster_caches = self
            .raster_caches_of_contexts
            .0
            .borrow_mut()
            .remove(&key)
            .unwrap_or_default();
        self.raster.paint(
            self.context_id,
            surface,
            resources,
            allows_lcd_text,
            gain_map_headroom,
            |painter| paint(ReplayCanvas::new(painter.start, painter, &mut raster_caches)),
        );
        self.raster_caches_of_contexts.0.borrow_mut().insert(key, raster_caches);
    }
}

#[derive(Default)]
pub struct RasterCachesOfContexts(RefCell<HashMap<(CompositorContextId, PaintingResources), RasterCaches<FfiRaster>>>);

impl RasterCachesOfContexts {
    pub fn forget_context(&self, context_id: CompositorContextId) {
        self.0
            .borrow_mut()
            .retain(|(cached_context_id, _), _| *cached_context_id != context_id);
    }

    pub fn forget_vector_images_other_than(&self, context_id: CompositorContextId, drawn_vector_image_ids: &[u64]) {
        if let Some(raster_caches) = self.0.borrow_mut().get_mut(&(context_id, PaintingResources::Page)) {
            raster_caches.forget_vector_images_other_than(drawn_vector_image_ids);
        }
    }
}

/// A frame drawn into a store, or for a frame that changes only what the window server shows by itself, into nothing.
pub struct PreparedFrame {
    pub rendered_surface: Option<Rc<PaintingSurface>>,
    pub bitmap_id: i32,
    pub damage_rect: IntRect,
    pub device_pixel_ratio: f64,
    pub page_generation: u64,
    /// What the window server shows of the frame by itself, bottom to top.
    pub sublayers: Vec<FrameSublayer>,
    /// Whether the sublayers are all of the frame, so that the window server shows no store below them.
    pub window_server_shows_every_layer: bool,
}

pub(crate) struct FrameToPaint<'a> {
    pub display_list: &'a Rc<DisplayList>,
    pub frame_inputs: &'a FrameInputs,
    pub updates_layer_overlay: bool,
}

impl FrameToPaint<'_> {
    pub fn surface_clear_color(&self) -> Color {
        self.display_list.surface_clear_color().unwrap_or(Color::TRANSPARENT)
    }

    /// What the frame shows of the raster of the page within `viewport_rect` of its own pixels.
    pub fn rect_of_raster_shown_in(&self, viewport_rect: IntRect) -> IntRect {
        rect_of_raster_shown_through(self.frame_inputs.raster_to_frame, viewport_rect)
    }
}

/// What a frame shows of the raster of the page within `viewport_rect` of its own pixels: that rect, or for a frame that
/// maps the raster to its pixels through `raster_to_frame`, the bounds of what the transform shows there.
pub(crate) fn rect_of_raster_shown_through(
    raster_to_frame: Option<AffineTransform>,
    viewport_rect: IntRect,
) -> IntRect {
    match raster_to_frame {
        Some(raster_to_frame) => SpaceToFrame::Transform(raster_to_frame).rect_in_space(viewport_rect),
        None => viewport_rect,
    }
}

/// The state of a context that painting a frame through its layers reads and changes, besides the frame itself.
struct LayeredPaintState {
    layers: ContextLayers,
    painted_frame: Option<PaintedFrame>,
    layer_overlay: LayerOverlaySwitch,
    viewport_size: IntSize,
    belongs_to_remote_layer: bool,
    backing_stores: BackingStores,
    raster_scale: FloatSize,
    raster_translation: FloatPoint,
    raster_region: Option<IntRect>,
}

impl LayeredPaintState {
    /// The state of a first frame of the screenshot's size that the window server and the presentation do not show:
    /// no layers, tiles or frame from before, no overlay of the layers, and a raster at the screenshot's own scale,
    /// whatever scale the parent draws the context at. Without published stores, the frame draws no LCD text.
    /// The target's top left corner is at `origin`, in device pixels from the viewport's: the raster holds the part of
    /// the context's pixels at `origin` with the target's size, and the translation moves that part's corner to the
    /// target's.
    fn of_screenshot(target_size: IntSize, origin: IntPoint) -> Self {
        Self {
            layers: ContextLayers::default(),
            painted_frame: None,
            layer_overlay: LayerOverlaySwitch::default(),
            viewport_size: target_size,
            belongs_to_remote_layer: false,
            backing_stores: BackingStores::default(),
            raster_scale: FloatSize {
                width: 1.0,
                height: 1.0,
            },
            raster_translation: FloatPoint {
                x: -(origin.x as f32),
                y: -(origin.y as f32),
            },
            raster_region: Some(IntRect::new(origin.x, origin.y, target_size.width, target_size.height)),
        }
    }
}

const MAXIMUM_RASTER_DIMENSION: f32 = 16384.0;
const MAXIMUM_PIXEL_COUNT_OF_64_MIB_SURFACE: f32 = 16.0 * 1024.0 * 1024.0;

fn clamped_composited_raster_scale(scale: FloatSize) -> FloatSize {
    FloatSize {
        width: scale.width.clamp(0.25, 5.0),
        height: scale.height.clamp(0.25, 5.0),
    }
}

fn bounded_composited_raster_scale(scale: FloatSize, viewport_size: IntSize) -> FloatSize {
    if viewport_size.width <= 0 || viewport_size.height <= 0 {
        return FloatSize {
            width: 1.0,
            height: 1.0,
        };
    }
    let mut scale = clamped_composited_raster_scale(scale);
    // Reserve a pixel on each axis for fractional placement.
    const MAXIMUM_DIMENSION: f32 = MAXIMUM_RASTER_DIMENSION;
    scale.width = scale.width.min((MAXIMUM_DIMENSION - 1.0) / viewport_size.width as f32);
    scale.height = scale
        .height
        .min((MAXIMUM_DIMENSION - 1.0) / viewport_size.height as f32);
    let pixel_count = (viewport_size.width as f32 * scale.width) * (viewport_size.height as f32 * scale.height);
    const MAXIMUM_CONTENT_PIXELS: f32 = MAXIMUM_PIXEL_COUNT_OF_64_MIB_SURFACE - 2.0 * MAXIMUM_DIMENSION - 1.0;
    if pixel_count > MAXIMUM_CONTENT_PIXELS {
        let factor = (MAXIMUM_CONTENT_PIXELS / pixel_count).sqrt();
        scale.width *= factor;
        scale.height *= factor;
    }
    scale
}

/// The part of a viewport too large to raster whole at `scale` that the surface the parent draws holds instead, in
/// viewport pixels: as much of the viewport as the raster limits allow, around `visible_rect`. `current` is kept as long
/// as it still holds the visible part, so that the parent's tiles, which each show a different part, don't move it back
/// and forth. None where even the visible part can't be rastered at `scale`.
fn raster_region_around(
    visible_rect: IntRect,
    viewport_size: IntSize,
    scale: FloatSize,
    current: Option<IntRect>,
) -> Option<IntRect> {
    // Reserve two pixels on each axis: one for fractional placement, and one for the region's own fractional origin.
    let maximum_width = ((MAXIMUM_RASTER_DIMENSION - 2.0) / scale.width).floor() as i64;
    let maximum_height = ((MAXIMUM_RASTER_DIMENSION - 2.0) / scale.height).floor() as i64;
    let maximum_area = ((MAXIMUM_PIXEL_COUNT_OF_64_MIB_SURFACE - 4.0 * MAXIMUM_RASTER_DIMENSION - 4.0)
        / (scale.width * scale.height))
        .floor() as i64;
    let (visible_width, visible_height) = (visible_rect.width as i64, visible_rect.height as i64);
    if visible_width > maximum_width || visible_height > maximum_height || visible_width * visible_height > maximum_area
    {
        return None;
    }
    let mut width = (viewport_size.width as i64).min(maximum_width);
    let mut height = (viewport_size.height as i64).min(maximum_height);
    if width * height > maximum_area {
        width = (maximum_area / height).max(visible_width);
    }
    if width * height > maximum_area {
        height = (maximum_area / width).max(visible_height);
    }
    let (width, height) = (width as i32, height as i32);
    if let Some(current) = current
        && current.width == width
        && current.height == height
        && current.contains_rect(visible_rect)
    {
        return Some(current);
    }
    let x = (visible_rect.x + visible_rect.width / 2 - width / 2).clamp(0, viewport_size.width - width);
    let y = (visible_rect.y + visible_rect.height / 2 - height / 2).clamp(0, viewport_size.height - height);
    Some(IntRect::new(x, y, width, height))
}

pub(crate) fn rect_of_size(size: IntSize) -> IntRect {
    IntRect::new(0, 0, size.width, size.height)
}

pub(crate) fn size_of(rect: IntRect) -> IntSize {
    IntSize {
        width: rect.width,
        height: rect.height,
    }
}

fn inflated(rect: IntRect, margin: i32) -> IntRect {
    if rect.is_empty() || margin == 0 {
        return rect;
    }
    rect.inflated_edges(margin, margin, margin, margin)
}

/// The wait and the count of live frames span the two kinds of work that can prepare the next stack.
#[derive(Default)]
struct PendingStackPreparation {
    plan: Option<PendingLayerPlan>,
    keys: Option<PendingTileKeying>,
    live_frame_wait: Option<&'static str>,
    frames_meanwhile: u64,
}

impl PendingStackPreparation {
    fn is_ready(&self) -> bool {
        self.is_pending()
            && self.plan.as_ref().is_none_or(PendingLayerPlan::is_ready)
            && self.keys.as_ref().is_none_or(PendingTileKeying::is_ready)
    }

    fn is_pending(&self) -> bool {
        self.plan.is_some() || self.keys.is_some()
    }

    fn finish(&mut self) {
        self.live_frame_wait = None;
        self.frames_meanwhile = 0;
    }
}

pub(crate) enum LayerPlanRequest<'a> {
    Early(&'a dyn Fn(StackPreparationTask)),
    Present(&'a dyn Fn(StackPreparationTask)),
    PaintByParent,
}

pub struct ContextPresenting {
    pub presents_to_client: bool,
    pub display_id: Option<u64>,
    pub display_refresh_rate: f64,
    /// None on a display that never shows high dynamic range.
    pub display_high_dynamic_range_headroom: Option<f32>,
    /// Whether the presentation shows this context's frames from CPU memory for now, as when the UI paints it itself.
    pub presents_from_cpu_memory: bool,
    pub scales_frames_to_fit: bool,
    pub belongs_to_remote_layer: bool,
    /// The viewport size of the frame that the page presented last, which it laid out at.
    pub size_laid_out_by_page: IntSize,
    pub latest_page_generation: u64,
    pub rendering_opportunity_request: PacedTickRequest,
    pub clock_tick_request: PacedTickRequest,
    pub worker_display_tick_request: PacedTickRequest,
    pub worker_display_tick_reply: Option<libipc_rust::Reply<RequestWorkerDisplayTickResponse>>,

    viewport_size: IntSize,
    device_pixel_ratio: f64,
    window_resize_in_progress: bool,

    pending_present_frame: Option<PendingFrame>,
    pending_stack: PendingStackPreparation,
    pending_present_frame_scheduled: bool,
    /// Whether the next frame painted repaints its store in full, and is presented even where it shows nothing new, as
    /// when the frames are to be shown in another way than the frame presented last was.
    presents_next_frame_in_full: bool,
    presented_frame: Option<IntRect>,
    frame_generation: u64,

    frame_without_store_in_flight: bool,
    backing_stores: BackingStores,
    sublayers_of_latest_frame: Vec<PlannedSublayer>,
    /// Whether the window server showed every layer of the frame presented last by itself, with no store below them.
    latest_frame_was_presented_without_store_below_sublayers: bool,
    size_of_latest_rendered_frame: IntSize,
    store_damage: StoreDamage,
    surplus_store_retirement_is_scheduled: bool,
    // The context was hidden long enough to keep only the store that holds its latest frame, and gets no new stores
    // until it is shown again.
    stores_are_retired_while_hidden: bool,

    surface_drawn_by_parent: Option<Rc<PaintingSurface>>,
    unbounded_raster_scale_of_embedding: FloatSize,
    raster_scale: FloatSize,
    raster_translation: FloatPoint,
    /// Where the viewport is too large to raster whole at the scale the parent draws it at, the part of it the surface
    /// the parent draws holds, in viewport pixels, and for a screenshot, the part the screenshot shows. The translation
    /// then moves the part's origin to the surface's.
    raster_region: Option<IntRect>,

    painted_frame: Option<PaintedFrame>,
    layers: ContextLayers,
    layer_overlay: LayerOverlaySwitch,
}

impl ContextPresenting {
    pub fn deliver_worker_display_tick(&mut self) {
        if let Some(reply) = self.worker_display_tick_reply.take() {
            reply.send(RequestWorkerDisplayTickResponse {});
        }
    }

    pub fn quantized_high_dynamic_range_headroom(&self) -> Option<f32> {
        let headroom = self.display_high_dynamic_range_headroom?;
        // Round down in sixteenths of a stop so small variations do not invalidate tiles.
        let stops = (ak::math::log2(headroom) * 16.0).floor() / 16.0;
        // Some screens report 1.0 until a layer requests extended range.
        Some(ak::math::exp2(stops).min(headroom).max(1.0625))
    }

    pub fn new(presents_to_client: bool) -> Self {
        Self {
            presents_to_client,
            display_id: None,
            display_refresh_rate: 60.0,
            display_high_dynamic_range_headroom: None,
            presents_from_cpu_memory: false,
            scales_frames_to_fit: false,
            belongs_to_remote_layer: false,
            size_laid_out_by_page: IntSize::default(),
            latest_page_generation: 0,
            rendering_opportunity_request: PacedTickRequest::default(),
            clock_tick_request: PacedTickRequest::default(),
            worker_display_tick_request: PacedTickRequest::default(),
            worker_display_tick_reply: None,
            viewport_size: IntSize::default(),
            device_pixel_ratio: 1.0,
            window_resize_in_progress: false,
            pending_present_frame: None,
            pending_stack: PendingStackPreparation::default(),
            pending_present_frame_scheduled: false,
            presents_next_frame_in_full: false,
            presented_frame: None,
            frame_generation: 0,
            frame_without_store_in_flight: false,
            backing_stores: BackingStores::default(),
            sublayers_of_latest_frame: Vec::new(),
            latest_frame_was_presented_without_store_below_sublayers: false,
            size_of_latest_rendered_frame: IntSize::default(),
            store_damage: StoreDamage::default(),
            surplus_store_retirement_is_scheduled: false,
            stores_are_retired_while_hidden: false,
            surface_drawn_by_parent: None,
            unbounded_raster_scale_of_embedding: FloatSize {
                width: 1.0,
                height: 1.0,
            },
            raster_scale: FloatSize {
                width: 1.0,
                height: 1.0,
            },
            raster_translation: FloatPoint::default(),
            raster_region: None,
            painted_frame: None,
            layers: ContextLayers::default(),
            layer_overlay: LayerOverlaySwitch::default(),
        }
    }

    pub fn store_publication(&self) -> StorePublication {
        self.backing_stores.publication()
    }

    pub fn set_viewport_size(
        &mut self,
        viewport_size: IntSize,
        device_pixel_ratio: f64,
        window_resize_in_progress: bool,
    ) {
        self.viewport_size = viewport_size;
        self.device_pixel_ratio = device_pixel_ratio;
        self.window_resize_in_progress = window_resize_in_progress;
    }

    pub fn window_resize_in_progress(&self) -> bool {
        self.window_resize_in_progress
    }

    pub fn schedule_backing_store_shrink(&self, context_id: CompositorContextId, host: &Host) {
        host.set_timer(context_id, ContextTimer::BackingStoreShrink, BACKING_STORE_SHRINK_DELAY);
    }

    pub fn finish_window_resize(&mut self) {
        self.window_resize_in_progress = false;
    }

    /// The viewport rect of the next frame, or of the frame presented last, at the viewport size.
    pub fn viewport_rect_of_current_frame(&self) -> Option<IntRect> {
        if self.viewport_size.is_empty() {
            return None;
        }
        let mut viewport_rect = match &self.pending_present_frame {
            Some(pending_frame) => pending_frame.viewport_rect,
            None => self.presented_frame.unwrap_or_default(),
        };
        viewport_rect.width = self.viewport_size.width;
        viewport_rect.height = self.viewport_size.height;
        Some(viewport_rect)
    }

    /// Resizes the stores to the raster size the context presents at, answering whether they were reallocated.
    pub fn resize_backing_stores_if_needed(
        &mut self,
        env: &PresentingEnvironment<'_>,
        publication: StorePublication,
        gpu_sharing_allowed: bool,
        presentation_id: Option<u64>,
    ) -> StoreResizeOutcome {
        if !self.presents_to_client {
            self.fit_surface_drawn_by_parent_to_viewport();
            return StoreResizeOutcome::Unchanged;
        }
        if self.backing_stores.is_rendering() {
            return StoreResizeOutcome::Unchanged;
        }
        let Some(allocation) =
            self.backing_stores
                .resize_if_needed(self.raster_size(), self.window_resize_in_progress, publication)
        else {
            return StoreResizeOutcome::Unchanged;
        };
        let shares_gpu_images = env.has_gpu && gpu_sharing_allowed;
        let outcome =
            match self
                .backing_stores
                .allocate(allocation, publication, shares_gpu_images, &mut |kind, size| {
                    env.raster.create_store(env.context_id, kind, size)
                }) {
                AllocationOutcome::Offscreen => StoreResizeOutcome::ReallocatedOffscreen,
                AllocationOutcome::Failed => StoreResizeOutcome::Failed,
                AllocationOutcome::ForViewer(stores) => {
                    if publication == StorePublication::Published {
                        let presentation_id = presentation_id.expect("published stores have a presentation");
                        env.raster
                            .publish_stores(presentation_id, env.context_id, false, stores);
                    }
                    StoreResizeOutcome::ReallocatedForViewer
                }
            };
        if outcome != StoreResizeOutcome::Unchanged {
            self.painted_frame = None;
            if self.is_waiting_for_stack_preparation() {
                self.pending_present_frame_scheduled = false;
            }
            self.store_damage.forget_every_store();
        }
        outcome
    }

    // A resize can arrive before the parent's next replay supplies the new embedding transform, so the existing
    // embedding's scale is bounded for the new viewport. Bounding the already bounded scale instead can round it
    // differently, which would discard the raster on every replay.
    fn fit_surface_drawn_by_parent_to_viewport(&mut self) {
        // The parent's next replay chooses the region again, for the new viewport.
        if let Some(region) = self.raster_region.take() {
            self.raster_translation = FloatPoint {
                x: self.raster_translation.x + (region.x as f32 * self.raster_scale.width).floor(),
                y: self.raster_translation.y + (region.y as f32 * self.raster_scale.height).floor(),
            };
            self.painted_frame = None;
        }
        let scale = bounded_composited_raster_scale(self.unbounded_raster_scale_of_embedding, self.viewport_size);
        if self.raster_scale != scale {
            self.raster_scale = scale;
            self.painted_frame = None;
        }
        let raster_size = self.raster_size();
        if self
            .surface_drawn_by_parent
            .as_ref()
            .is_some_and(|surface| surface.size() != raster_size)
        {
            self.surface_drawn_by_parent = None;
        }
    }

    pub fn invalidate_backing_stores(&mut self) {
        self.backing_stores.invalidate();
        self.frame_without_store_in_flight = false;
    }

    pub fn wants_backing_store_for_pending_frame(&self, display_list: Option<&Rc<DisplayList>>) -> bool {
        self.presents_to_client && self.pending_present_frame.is_some() && self.can_render_frame(display_list)
    }

    /// Answers whether a store that was presented became available.
    pub fn release_presented_store(&mut self, bitmap_id: i32) -> bool {
        self.backing_stores.release_store(bitmap_id)
    }

    pub fn release_all_presented_stores(&mut self) {
        self.backing_stores.release_all_presented_stores();
    }

    /// The store the remote layer shows the latest frame from.
    pub fn window_server_surface_of_latest_rendered_store(&self) -> Option<&Rc<PresentableSurface>> {
        self.backing_stores.window_server_surface_of_latest_rendered_store()
    }

    fn publish_added_stores(
        raster: &RasterHost,
        context_id: CompositorContextId,
        presentation_id: Option<u64>,
        stores: Publication,
    ) {
        if let Some(presentation_id) = presentation_id
            && !stores.bitmap_ids.is_empty()
        {
            raster.publish_stores(presentation_id, context_id, true, stores);
        }
    }

    fn report_retired_stores(
        raster: &RasterHost,
        context_id: CompositorContextId,
        presentation_id: Option<u64>,
        bitmap_ids: &[i32],
    ) {
        if let Some(presentation_id) = presentation_id
            && !bitmap_ids.is_empty()
        {
            raster.retire_published_stores(presentation_id, context_id, bitmap_ids);
        }
    }

    /// Answers whether a store was added, which the presentation that shows the stores, if one does, is given.
    pub fn add_store_if_window_server_still_reads_every_released_store(
        &mut self,
        raster: &RasterHost,
        context_id: CompositorContextId,
        publishing_presentation: Option<u64>,
    ) -> bool {
        let Some(stores) = self
            .backing_stores
            .add_store_if_window_server_still_reads_every_released_store(&mut |kind, size| {
                raster.create_store(context_id, kind, size)
            })
        else {
            return false;
        };
        Self::publish_added_stores(raster, context_id, publishing_presentation, stores);
        true
    }

    /// Answers whether surplus stores are left.
    pub fn retire_idle_surplus_stores(
        &mut self,
        raster: &RasterHost,
        context_id: CompositorContextId,
        publishing_presentation: Option<u64>,
    ) -> bool {
        let retired_bitmap_ids = self.backing_stores.retire_idle_surplus_stores();
        Self::report_retired_stores(raster, context_id, publishing_presentation, &retired_bitmap_ids);
        self.backing_stores.has_surplus_stores()
    }

    /// Retires every store but the one that holds the latest frame, and answers whether a store is left that can be
    /// retired once nothing renders into, shows or reads it.
    pub fn retire_stores_of_hidden_context(
        &mut self,
        raster: &RasterHost,
        context_id: CompositorContextId,
        publishing_presentation: Option<u64>,
    ) -> bool {
        let retired_bitmap_ids = self.backing_stores.retire_stores_except_the_latest_rendered();
        Self::report_retired_stores(raster, context_id, publishing_presentation, &retired_bitmap_ids);
        self.backing_stores.has_stores_left_to_retire_while_hidden()
    }

    /// Answers false where the stores could not be added back to the one kept, so that the context needs a whole new
    /// allocation.
    pub fn restore_stores_retired_while_hidden(
        &mut self,
        raster: &RasterHost,
        context_id: CompositorContextId,
        publishing_presentation: Option<u64>,
    ) -> bool {
        let Some(stores) = self
            .backing_stores
            .add_stores_up_to_initial_count(&mut |kind, size| raster.create_store(context_id, kind, size))
        else {
            return false;
        };
        Self::publish_added_stores(raster, context_id, publishing_presentation, stores);
        true
    }

    /// Schedules the retirement of the stores added for a burst of frames, unless it is scheduled already.
    pub fn schedule_surplus_store_retirement(&mut self, context_id: CompositorContextId, host: &Host) {
        if self.surplus_store_retirement_is_scheduled {
            return;
        }
        self.surplus_store_retirement_is_scheduled = true;
        host.set_timer(
            context_id,
            ContextTimer::SurplusStoreRetirement,
            SURPLUS_STORE_RETIREMENT_DELAY,
        );
    }

    pub fn surplus_store_retirement_fired(&mut self) {
        self.surplus_store_retirement_is_scheduled = false;
    }

    pub fn schedule_hidden_store_retirement(&self, context_id: CompositorContextId, host: &Host) {
        host.set_timer(
            context_id,
            ContextTimer::HiddenStoreRetirement,
            TIME_HIDDEN_BEFORE_RETIRING_STORES,
        );
    }

    pub fn retry_hidden_store_retirement(&self, context_id: CompositorContextId, host: &Host) {
        host.set_timer(
            context_id,
            ContextTimer::HiddenStoreRetirement,
            HIDDEN_STORE_RETIREMENT_RETRY_DELAY,
        );
    }

    pub fn schedule_hidden_last_store_retirement(&self, context_id: CompositorContextId, host: &Host) {
        let time_hidden = if self.belongs_to_remote_layer {
            TIME_HIDDEN_BEFORE_RETIRING_STORES
        } else {
            TIME_HIDDEN_BEFORE_RETIRING_LAST_STORE
        };
        host.set_timer(context_id, ContextTimer::HiddenLastStoreRetirement, time_hidden);
    }

    pub fn retry_hidden_last_store_retirement(&self, context_id: CompositorContextId, host: &Host) {
        host.set_timer(
            context_id,
            ContextTimer::HiddenLastStoreRetirement,
            HIDDEN_STORE_RETIREMENT_RETRY_DELAY,
        );
    }

    /// Retires every store, the one that holds the latest frame too, and answers false while one is rendered into.
    pub fn retire_every_store_of_hidden_context(
        &mut self,
        raster: &RasterHost,
        context_id: CompositorContextId,
        publishing_presentation: Option<u64>,
    ) -> bool {
        let Some(retired_bitmap_ids) = self.backing_stores.retire_every_store() else {
            return false;
        };
        Self::report_retired_stores(raster, context_id, publishing_presentation, &retired_bitmap_ids);
        true
    }

    pub fn stores_are_retired_while_hidden(&self) -> bool {
        self.stores_are_retired_while_hidden
    }

    pub fn schedule_hidden_tile_drop(&self, context_id: CompositorContextId, host: &Host) {
        host.set_timer(
            context_id,
            ContextTimer::HiddenTilePurge,
            TIME_HIDDEN_BEFORE_TILES_MAY_BE_PURGED,
        );
        host.set_timer(
            context_id,
            ContextTimer::HiddenTileDrop,
            TIME_HIDDEN_BEFORE_DROPPING_TILES,
        );
    }

    /// Whether the window server shows layers of the latest frame by itself, which it shows from the surfaces of their
    /// tiles.
    pub fn window_server_shows_layers_of_latest_frame(&self) -> bool {
        !self.sublayers_of_latest_frame.is_empty()
            || self
                .painted_frame
                .as_ref()
                .is_some_and(|painted_frame| painted_frame.layers.shown_by_window_server())
    }

    /// Lets the system take the memory of the tiles when it runs short, until a frame or a snapshot uses them. Drops them
    /// where it cannot.
    pub fn let_system_purge_tiles_or_drop_them(&mut self) {
        if !self.layers.tiles.let_system_purge_surfaces() {
            self.drop_tiles_while_hidden();
        }
    }

    pub(super) fn keep_system_from_purging_tiles(&mut self) {
        if !self.layers.tiles.keep_system_from_purging_surfaces()
            && let Some(painted_frame) = &mut self.painted_frame
        {
            painted_frame.tiles_were_dropped_while_hidden = true;
        }
    }

    /// Drops the surfaces the context holds besides its stores: the tiles, those it precomposited effects and painted
    /// overlays into for a window server to show, and the one the parent draws a nested context from. The next frame
    /// makes each of them again.
    pub fn drop_tiles_while_hidden(&mut self) {
        if let Some(painted_frame) = &mut self.painted_frame {
            painted_frame.tiles_were_dropped_while_hidden = true;
        }
        self.layers.tiles = Default::default();
        self.layers.surfaces_of_precomposited_effects = Default::default();
        self.layers.window_server = Default::default();
        // The sublayers hold the surfaces of the tiles they show.
        self.sublayers_of_latest_frame = Vec::new();
        self.surface_drawn_by_parent = None;
    }

    pub fn start_retiring_stores_while_hidden(&mut self) {
        self.stores_are_retired_while_hidden = true;
    }

    /// Answers whether the stores were retired while the context was hidden.
    pub fn stop_retiring_stores_as_shown(&mut self) -> bool {
        std::mem::take(&mut self.stores_are_retired_while_hidden)
    }

    pub fn did_finish_gpu_present(&mut self, bitmap_id: i32, frame_size: IntSize) {
        self.backing_stores.complete_rendering(bitmap_id);
        self.size_of_latest_rendered_frame = frame_size;
    }

    pub fn did_deliver_frame_without_store(&mut self) {
        self.frame_without_store_in_flight = false;
    }

    pub fn raster_scale(&self) -> FloatSize {
        self.raster_scale
    }

    pub fn has_surface_drawn_by_parent(&self) -> bool {
        self.surface_drawn_by_parent.is_some()
    }

    /// Makes the next paint redo the raster where the embedding now draws it at another scale or phase, or shows a part
    /// of a viewport too large to raster whole that the surface doesn't hold. `visible_device_rect` is the part of the
    /// parent's canvas that its clips leave the context.
    pub fn update_composited_raster_transform(
        &mut self,
        destination_rect: FloatRect,
        transform: &FloatMatrix4x4,
        visible_device_rect: IntRect,
    ) {
        if self.presents_to_client || self.viewport_size.is_empty() || destination_rect.is_empty() {
            return;
        }
        let m = &transform.elements;
        // Display list coordinates already include device scale and page zoom. Only the embedding transform and
        // the viewport-to-destination mapping belong here; neither changes the child's layout or scroll geometry.
        let has_perspective = m[3][0] != 0.0 || m[3][1] != 0.0 || m[3][3] != 1.0;
        let mut scale_x = 1.0f32;
        let mut scale_y = 1.0f32;
        if !has_perspective {
            scale_x = ak::math::hypot(m[0][0], m[1][0]) * destination_rect.width / self.viewport_size.width as f32;
            scale_y = ak::math::hypot(m[0][1], m[1][1]) * destination_rect.height / self.viewport_size.height as f32;
        }
        if !scale_x.is_finite() || !scale_y.is_finite() {
            return;
        }
        self.unbounded_raster_scale_of_embedding = FloatSize {
            width: scale_x,
            height: scale_y,
        };

        // Perspective keeps the native resolution until we can choose a scale from the visible projected region.
        let mut scale = bounded_composited_raster_scale(self.unbounded_raster_scale_of_embedding, self.viewport_size);
        let clamped_scale = clamped_composited_raster_scale(self.unbounded_raster_scale_of_embedding);

        let mut translation = FloatPoint::default();
        let mut region = None;
        if !has_perspective
            && m[0][1] == 0.0
            && m[1][0] == 0.0
            && clamped_scale.width == scale_x
            && clamped_scale.height == scale_y
        {
            let x = m[0][0] * destination_rect.x + m[0][3];
            let y = m[1][1] * destination_rect.y + m[1][3];
            if !x.is_finite() || !y.is_finite() {
                return;
            }
            // A viewport too large to raster whole at the scale the parent draws it at is rastered at that scale only
            // around the part the parent shows, rather than whole at a lower scale, which the parent would then
            // magnify into a blur.
            if scale != clamped_scale && m[0][0] > 0.0 && m[1][1] > 0.0 {
                let visible_rect = enclosing_int_rect(FloatRect::new(
                    (visible_device_rect.x as f32 - x) / scale_x,
                    (visible_device_rect.y as f32 - y) / scale_y,
                    visible_device_rect.width as f32 / scale_x,
                    visible_device_rect.height as f32 / scale_y,
                ))
                .intersected(rect_of_size(self.viewport_size));
                region = raster_region_around(visible_rect, self.viewport_size, clamped_scale, self.raster_region);
                if region.is_some() {
                    scale = clamped_scale;
                }
            }
            if scale == clamped_scale {
                // Mirrored placements need the opposite fractional phase so the remaining image transform still
                // lands on integer device pixels.
                let x = if m[0][0] < 0.0 { -x } else { x };
                let y = if m[1][1] < 0.0 { -y } else { y };
                translation = FloatPoint {
                    x: x - x.floor(),
                    y: y - y.floor(),
                };
                // The region's origin lands on the surface's, a whole number of pixels away, to keep the phase.
                if let Some(region) = region {
                    translation.x -= (region.x as f32 * scale.width).floor();
                    translation.y -= (region.y as f32 * scale.height).floor();
                }
            }
        }

        if self.raster_scale == scale && self.raster_translation == translation && self.raster_region == region {
            return;
        }
        self.raster_scale = scale;
        self.raster_translation = translation;
        self.raster_region = region;
        self.painted_frame = None;
    }

    pub fn composited_surface(&self) -> Option<ResolvedCompositedContext> {
        let surface = self.surface_drawn_by_parent.as_ref()?;
        let painted_frame = self.painted_frame.as_ref()?;
        let content_rect = FloatRect::new(
            self.raster_translation.x,
            self.raster_translation.y,
            painted_frame.viewport_size.width as f32 * self.raster_scale.width,
            painted_frame.viewport_size.height as f32 * self.raster_scale.height,
        );
        Some(ResolvedCompositedContext {
            surface: surface.as_ffi().cast_mut().cast(),
            content_rect,
            held_content_rect: content_rect.intersected(rect_of_size(surface.size()).to_float()),
        })
    }

    /// What a parent that draws the context tells its frames apart by: it changes with each frame queued, and each time
    /// a frame cannot be painted into the surface the parent draws.
    pub fn frame_generation(&self) -> u64 {
        self.frame_generation
    }

    /// Queues a frame, which takes the place of any frame queued before it.
    pub fn queue_present_frame(&mut self, pending_frame: PendingFrame) {
        self.frame_generation += 1;
        self.pending_present_frame = Some(pending_frame);
    }

    pub fn present_next_frame_in_full(&mut self) {
        self.presents_next_frame_in_full = true;
    }

    pub fn mark_pending_present_frame_scheduled(&mut self) {
        self.pending_present_frame_scheduled = true;
    }

    pub fn unschedule_pending_present_frame(&mut self) {
        self.pending_present_frame_scheduled = false;
    }

    pub fn pending_present_frame_scheduled(&self) -> bool {
        self.pending_present_frame_scheduled
    }

    pub fn is_waiting_for_stack_preparation(&self) -> bool {
        self.pending_stack.live_frame_wait.is_some()
            && self.pending_stack.is_pending()
            && !self.pending_stack.is_ready()
    }

    pub(crate) fn layer_plan_viewport(&self) -> IntRect {
        rect_of_size(self.viewport_size)
    }

    /// How the frames place the viewport in their pixels: the scale and the phase a parent draws a nested context at,
    /// and the part of a viewport too large to raster whole that the surface the parent draws holds.
    pub(crate) fn viewport_to_frame(&self) -> AffineTransform {
        AffineTransform::new(
            self.raster_scale.width,
            0.0,
            0.0,
            self.raster_scale.height,
            self.raster_translation.x,
            self.raster_translation.y,
        )
    }

    pub(crate) fn request_layer_plan(
        &mut self,
        scene: &mut ContextScene,
        viewport: IntRect,
        offsets: &[FloatPoint],
        submit: &dyn Fn(StackPreparationTask),
    ) {
        // A presented frame consumes a ready result with its current inputs and handles stale work.
        if !self.presents_to_client || self.pending_stack.plan.is_none() {
            self.layer_plan_for_frame(scene, viewport, offsets, LayerPlanRequest::Early(submit));
        }
    }

    /// The plan of layers frames draw within `viewport`, or none while the scene has no list.
    pub(crate) fn layer_plan_for_frame(
        &mut self,
        scene: &mut ContextScene,
        viewport: IntRect,
        offsets: &[FloatPoint],
        request: LayerPlanRequest<'_>,
    ) -> Option<LayerPlanForFrame> {
        let wanted = scene.wanted_layer_plan(viewport, offsets);
        let planning_is_pending = self.pending_stack.plan.as_ref().is_some_and(|plan| !plan.is_ready());
        if planning_is_pending && !matches!(request, LayerPlanRequest::PaintByParent) {
            return wanted.map(|_| LayerPlanForFrame::Pending);
        }

        // If a parent has to paint before the job is done, leave its slot in place until the work finishes.
        let completed = if planning_is_pending {
            None
        } else {
            self.pending_stack.plan.take()
        };
        let (list, wanted) = wanted?;
        let had_result = completed.is_some();
        let reuse = || scene.reuse_layer_plan(&list, &wanted);
        let adopt = || {
            let (planned_for, prepared) = completed?.take();
            (std::rc::Weak::ptr_eq(&list, &planned_for) && wanted.matches(&prepared.plan.inputs))
                .then(|| prepared.into_plan("taken"))
        };
        let prefer_held = matches!(request, LayerPlanRequest::PaintByParent)
            || matches!(request, LayerPlanRequest::Early(_)) && !self.presents_to_client;
        let plan = if prefer_held {
            reuse().or_else(adopt)
        } else {
            adopt().or_else(reuse)
        };
        let plan = match (plan, request) {
            (Some(plan), _) => plan,
            (None, LayerPlanRequest::Present(_)) if had_result => ContextScene::make_layer_plan(wanted),
            (None, LayerPlanRequest::PaintByParent) => ContextScene::make_layer_plan(wanted),
            (None, LayerPlanRequest::Early(submit) | LayerPlanRequest::Present(submit)) => {
                let (pending, task) = PendingLayerPlan::new(list, wanted);
                self.pending_stack.plan = Some(pending);
                submit(task);
                return Some(LayerPlanForFrame::Pending);
            }
        };
        scene.hold_layer_plan(list, plan.clone());
        Some(LayerPlanForFrame::Held(plan))
    }

    pub fn stop_presenting_to_client(&mut self) {
        self.presents_to_client = false;
        self.discard_pending_stack_preparation();
    }

    fn discard_pending_stack_preparation(&mut self) {
        self.pending_stack = PendingStackPreparation::default();
        self.layers.discard_pending_stack();
    }

    pub fn queue_frame_for_ready_stack_preparation(&mut self) -> bool {
        // A nested frame is already queued through its parent, which can paint it synchronously if work is pending.
        if !self.presents_to_client || !self.pending_stack.is_ready() {
            return false;
        }
        if self.pending_present_frame.is_none()
            && let Some(viewport_rect) = self.frame_rect_to_repaint()
        {
            self.queue_present_frame(PendingFrame::within(viewport_rect));
        }
        true
    }

    fn live_frame_for(
        &self,
        pending_frame: PendingFrame,
        inputs: &FrameInputs,
    ) -> Result<(Rc<DisplayList>, Option<LayerPlan>), &'static str> {
        let painted = self.painted_frame.as_ref().ok_or("no-painted-frame")?;
        // The content rect's origin can move while scrolling without changing the stack's viewport.
        if painted.viewport_size != size_of(pending_frame.viewport_rect) {
            return Err("viewport");
        }
        if painted.raster_size != self.raster_size() {
            return Err("raster");
        }
        if painted
            .frame_inputs
            .visual_context_tree
            .copy_without_animation_samples()
            != inputs.visual_context_tree.copy_without_animation_samples()
        {
            return Err("tree");
        }
        let plan = self.layers.live_layer_plan(painted, inputs.raster_scale)?;
        let scroll_offsets = inputs.presented_scroll_state_snapshot.device_offsets();
        if plan
            .as_ref()
            .is_some_and(|plan| !plan.inputs.reads_same_offsets(scroll_offsets))
        {
            return Err("plan-scroll-offsets");
        }
        Ok((painted.display_list.clone(), plan))
    }

    fn log_stack_preparation_wait(reason: &str, stage: &str) {
        if display_list_timing_enabled() {
            let _ = writeln!(std::io::stderr(), "TILE_KEYING_WAIT reason={reason} stage={stage}");
        }
    }

    /// The last painted display list, if its resources still need to be held alongside the scene's.
    pub fn previous_display_list(&self, scene_list: &Rc<DisplayList>) -> Option<&Rc<DisplayList>> {
        let painted = self.painted_frame.as_ref()?;
        (self.presents_to_client && !Rc::ptr_eq(&painted.display_list, scene_list)).then_some(&painted.display_list)
    }

    pub fn can_schedule_pending_present_frame_if_unblocked(&self) -> bool {
        !self.is_present_blocked() && self.pending_present_frame.is_some() && !self.pending_present_frame_scheduled
    }

    pub fn take_pending_present_frame_if_unblocked(&mut self) -> Option<PendingFrame> {
        if self.is_present_blocked() {
            return None;
        }
        self.pending_present_frame_scheduled = false;
        self.pending_present_frame.take()
    }

    pub fn has_pending_present_frame(&self) -> bool {
        self.pending_present_frame.is_some()
    }

    pub fn needs_rasterization(&self) -> bool {
        self.pending_present_frame.is_some()
            || (self.presented_frame.is_some()
                && (self.surface_drawn_by_parent.is_none() || self.painted_frame.is_none()))
    }

    pub fn frame_rect_to_repaint(&self) -> Option<IntRect> {
        match &self.pending_present_frame {
            Some(pending_frame) => Some(pending_frame.viewport_rect),
            None => self.presented_frame,
        }
    }

    pub fn self_present_rect(&self) -> Option<IntRect> {
        if self.presented_frame.is_some() {
            return self.presented_frame;
        }
        (!self.viewport_size.is_empty()).then(|| rect_of_size(self.viewport_size))
    }

    pub fn draws_canvas(&self, canvas_id: u64) -> bool {
        self.painted_frame
            .as_ref()
            .is_some_and(|painted_frame| painted_frame.draws_canvas(canvas_id))
    }

    pub fn did_submit_prepared_frame(&mut self, viewport_rect: IntRect) {
        self.presented_frame = Some(viewport_rect);
    }

    fn is_present_blocked(&self) -> bool {
        self.backing_stores.is_rendering()
            || self.frame_without_store_in_flight
            || !self.backing_stores.has_available_store()
            || self.is_waiting_for_stack_preparation()
    }

    fn can_render_frame(&self, display_list: Option<&Rc<DisplayList>>) -> bool {
        display_list.is_some() && self.backing_stores.is_valid()
    }

    fn raster_size(&self) -> IntSize {
        if self.viewport_size.is_empty() {
            return IntSize::default();
        }
        let rastered_rect = self.raster_region.unwrap_or_else(|| rect_of_size(self.viewport_size));
        if self.presents_to_client {
            return size_of(rastered_rect);
        }
        IntSize {
            width: ((rastered_rect.x + rastered_rect.width) as f32 * self.raster_scale.width
                + self.raster_translation.x)
                .ceil() as i32,
            height: ((rastered_rect.y + rastered_rect.height) as f32 * self.raster_scale.height
                + self.raster_translation.y)
                .ceil() as i32,
        }
    }

    fn raster_rect(&self) -> IntRect {
        rect_of_size(self.raster_size())
    }

    fn raster_rect_of(&self, rect: IntRect) -> IntRect {
        if rect.is_empty() {
            return IntRect::default();
        }
        let raster_rect = rect_of_size(self.raster_size());
        if rect.contains_rect(rect_of_size(self.viewport_size)) {
            return raster_rect;
        }
        let rect = rect.to_float();
        let scaled = FloatRect::new(
            rect.x * self.raster_scale.width + self.raster_translation.x,
            rect.y * self.raster_scale.height + self.raster_translation.y,
            rect.width * self.raster_scale.width,
            rect.height * self.raster_scale.height,
        );
        enclosing_int_rect(scaled).intersected(raster_rect)
    }

    fn damage_for_present_frame(
        &mut self,
        env: &PresentingEnvironment<'_>,
        pending_frame: &PendingFrame,
        display_list: &Rc<DisplayList>,
        frame_inputs: &FrameInputs,
        attempt: &mut TileKeyingAttempt<'_>,
    ) -> Option<(FrameDamage, LiveContent)> {
        let frame = FrameToPaint {
            display_list,
            frame_inputs,
            updates_layer_overlay: self.presents_to_client,
        };
        let live_content = self.live_content(env, &frame);
        self.frame_damage_for(env, pending_frame, &frame, &live_content, attempt)
            .map(|damage| (damage, live_content))
    }

    /// The frame painted into a store, or none where it is blocked, held back, or has nothing new to show.
    pub fn prepare_frame(
        &mut self,
        env: &PresentingEnvironment<'_>,
        pending_frame: PendingFrame,
        display_list: Option<&Rc<DisplayList>>,
        frame_inputs: Option<FrameInputs>,
        submit_stack_work: &dyn Fn(StackPreparationTask),
    ) -> Option<PreparedFrame> {
        if self.is_present_blocked() {
            self.queue_present_frame(pending_frame);
            return None;
        }
        if !self.can_render_frame(display_list) {
            self.presented_frame = Some(pending_frame.viewport_rect);
            return None;
        }
        let scene_list = display_list.expect("a frame that can render has a display list");
        let mut display_list = scene_list.clone();
        let mut frame_inputs = frame_inputs.expect("a context with a display list has frame inputs");
        let plan_is_pending = matches!(frame_inputs.layer_plan, LayerPlanForFrame::Pending);
        let keys_are_pending = self.pending_stack.keys.as_ref().is_some_and(|keys| !keys.is_ready());
        let scene_damage = if plan_is_pending || keys_are_pending {
            None
        } else {
            let mut attempt = match self.pending_stack.keys.take() {
                Some(pending) => {
                    self.layers.make_pending_stack_live();
                    TileKeyingAttempt::Completed(pending.take(self.pending_stack.frames_meanwhile))
                }
                None => TileKeyingAttempt::MaySubmit(submit_stack_work),
            };
            self.damage_for_present_frame(env, &pending_frame, &display_list, &frame_inputs, &mut attempt)
        };
        let draws_live_stack_while_pending = scene_damage.is_none();
        let (mut frame_damage, live_content) = if let Some(damage) = scene_damage {
            // Taking a plan can start tile keying. Finish the preparation only after its stack is live.
            if !self.pending_stack.is_pending() {
                self.pending_stack.finish();
            }
            damage
        } else {
            let live_damage = match self.pending_stack.live_frame_wait {
                Some(reason) => Err(reason),
                None => self
                    .live_frame_for(pending_frame, &frame_inputs)
                    .and_then(|(list, plan)| {
                        display_list = list;
                        if let Some(plan) = plan {
                            frame_inputs.layer_plan = LayerPlanForFrame::Held(plan);
                        }
                        self.damage_for_present_frame(
                            env,
                            &pending_frame,
                            &display_list,
                            &frame_inputs,
                            &mut TileKeyingAttempt::LiveStack,
                        )
                        .ok_or("tile-budget")
                    }),
            };
            match live_damage {
                Ok(damage) => damage,
                Err(reason) => {
                    if self.pending_stack.live_frame_wait.replace(reason).is_none() {
                        Self::log_stack_preparation_wait(reason, if plan_is_pending { "plan" } else { "keys" });
                    }
                    self.pending_present_frame = Some(pending_frame);
                    return None;
                }
            }
        };
        let frame = FrameToPaint {
            display_list: &display_list,
            frame_inputs: &frame_inputs,
            updates_layer_overlay: self.presents_to_client,
        };
        let frame_was_presented_within_same_viewport_rect = self.presented_frame == Some(pending_frame.viewport_rect);
        // NB: A changed content rect must still reach the client even if the pixels are identical.
        let frame_changes_nothing_it_holds = |frame_damage: &FrameDamage| {
            frame_damage.layers.window_server_shows_every_layer()
                || (frame_damage.rect_in_raster_device_pixels.is_empty()
                    && frame_was_presented_within_same_viewport_rect)
        };
        let overlays_draw_same_as_in_latest_frame = self.painted_frame.as_ref().is_some_and(|painted_frame| {
            frame_inputs
                .overlays
                .draws_same_as(&painted_frame.frame_inputs.overlays)
        });
        // Tiles are made like the store the frame is painted into, before it is known whether the frame needs one.
        let surface_tiles_are_made_like = self
            .backing_stores
            .surface_of_next_render_target()
            .expect("a frame that is not blocked has a store to render into");
        let frame_changes_nothing_it_holds_if_window_server_is_given_its_layers =
            frame_changes_nothing_it_holds(&frame_damage);
        let (sublayers, rects_painted_straight) = self.raster_and_present_layers(
            env,
            &surface_tiles_are_made_like,
            &frame,
            &mut frame_damage,
            &live_content,
            frame_changes_nothing_it_holds_if_window_server_is_given_its_layers,
            overlays_draw_same_as_in_latest_frame,
        );
        let window_server_shows_every_layer = frame_damage.layers.window_server_shows_every_layer();
        let presents_frame_in_full = std::mem::take(&mut self.presents_next_frame_in_full);
        let painted_store = if frame_changes_nothing_it_holds(&frame_damage) {
            None
        } else {
            let (bitmap_id, store) = self
                .backing_stores
                .acquire_render_target()
                .expect("the store tiles were made like is free");
            let mut damage_rect = frame_damage.rect_in_raster_device_pixels;
            let repaint_rect = self
                .store_damage
                .take(bitmap_id, damage_rect, rect_of_size(store.size()));
            let painted_rect = self.composite_frame_from_layers(
                env,
                &store,
                &frame,
                repaint_rect,
                &frame_damage.layers,
                &rects_painted_straight,
                true,
            );
            // The other stores miss all of what this one now holds.
            if painted_rect != repaint_rect {
                damage_rect = rect_of_size(size_of(pending_frame.viewport_rect));
                self.store_damage.add_damage_to_other_stores(bitmap_id, painted_rect);
            }
            Some((bitmap_id, store, damage_rect))
        };
        let only_media_shown_by_window_server_changed = frame_damage.layers.media_shown_by_window_server_changed;
        let page_generation = match &self.painted_frame {
            Some(painted_frame) if draws_live_stack_while_pending => painted_frame.page_generation,
            _ => self.latest_page_generation,
        };
        self.remember_painted_frame(
            env,
            pending_frame.viewport_rect,
            page_generation,
            &display_list,
            frame_inputs,
            frame_damage.layers,
        );
        let (rendered_surface, bitmap_id, damage_rect) = match painted_store {
            Some((bitmap_id, store, damage_rect)) => {
                self.latest_frame_was_presented_without_store_below_sublayers = false;
                (Some(store), bitmap_id, damage_rect)
            }
            None => {
                let window_server_shows_other_sublayers = sublayers != self.sublayers_of_latest_frame;
                // A frame presented in full, as one shown in another remote layer than the frame before, or one whose
                // overlays draw otherwise, is presented even where the window server already shows its sublayers.
                let frame_is_made_to_repaint = presents_frame_in_full || !overlays_draw_same_as_in_latest_frame;
                let hides_store_shown_with_latest_frame =
                    window_server_shows_every_layer && !self.latest_frame_was_presented_without_store_below_sublayers;
                if !only_media_shown_by_window_server_changed
                    && !window_server_shows_other_sublayers
                    && !frame_is_made_to_repaint
                    && !hides_store_shown_with_latest_frame
                    && frame_was_presented_within_same_viewport_rect
                {
                    return None;
                }
                self.frame_without_store_in_flight = true;
                if window_server_shows_every_layer {
                    // No store holds what the frame shows, so each is painted in full once a frame holds layers again,
                    // and a snapshot of the frame on screen is composited from the layers.
                    self.latest_frame_was_presented_without_store_below_sublayers = true;
                    self.store_damage.forget_every_store();
                    self.size_of_latest_rendered_frame = size_of(pending_frame.viewport_rect);
                }
                let damage_rect = if window_server_shows_other_sublayers {
                    self.raster_rect()
                } else {
                    IntRect::default()
                };
                (None, -1, damage_rect)
            }
        };
        if draws_live_stack_while_pending {
            self.pending_stack.frames_meanwhile += 1;
        }
        let sublayers_for_frame = sublayers_for_frame(&sublayers, &live_content, |canvas_id| {
            env.raster
                .presentable_surface_shown_by_canvas(env.web_content_client_id, canvas_id)
        });
        self.sublayers_of_latest_frame = sublayers;
        Some(PreparedFrame {
            rendered_surface,
            bitmap_id,
            damage_rect,
            device_pixel_ratio: self.device_pixel_ratio,
            page_generation,
            sublayers: sublayers_for_frame,
            window_server_shows_every_layer,
        })
    }

    /// Paints the pending frame, or the frame presented last, into the surface of a context that its parent draws.
    pub fn paint_frame_drawn_by_parent(
        &mut self,
        env: &PresentingEnvironment<'_>,
        display_list: Option<&Rc<DisplayList>>,
        frame_inputs: Option<FrameInputs>,
    ) {
        let Some(display_list) = display_list else {
            return;
        };
        let frame_inputs = frame_inputs.expect("a context with a display list has frame inputs");
        // What the parent draws of the frame can go into the parent's tiles, which the overlay must stay out of.
        self.layer_overlay.switch_for_frame(None);
        // Without a pending frame, the frame presented last is painted again as the surface or the painted frame was
        // dropped, which paints it in full.
        let pending_frame = match self.pending_present_frame {
            Some(pending_frame) => pending_frame,
            None => match self.presented_frame {
                Some(presented_frame) => PendingFrame::within(presented_frame),
                None => return,
            },
        };
        // The surface comes first, so that a frame that cannot be painted does not work out its layers.
        let raster_size = self.raster_size();
        let (surface, holds_earlier_frame) = match self.surface_drawn_by_parent.take() {
            Some(surface) if surface.size() == raster_size => (surface, true),
            _ => {
                let Some(surface) = env
                    .raster
                    .create_surface(raster_size, None, false, PixelRange::Standard)
                else {
                    // The parent draws nothing of the context into the tiles it rasters now. A new generation makes
                    // the next frame of the parent key those tiles again, and so paint the context again.
                    self.frame_generation += 1;
                    return;
                };
                (surface, false)
            }
        };
        self.pending_stack.keys = None;
        self.pending_stack.finish();
        self.layers.discard_pending_stack();
        let frame = FrameToPaint {
            display_list,
            frame_inputs: &frame_inputs,
            updates_layer_overlay: false,
        };
        let live_content = self.live_content(env, &frame);
        let mut frame_damage = self
            .frame_damage_for(
                env,
                &pending_frame,
                &frame,
                &live_content,
                &mut TileKeyingAttempt::Synchronous,
            )
            .expect("nested context frames are painted synchronously");
        let (_, rects_painted_straight) =
            self.raster_and_present_layers(env, &surface, &frame, &mut frame_damage, &live_content, false, false);
        let repaint_rect = if holds_earlier_frame {
            frame_damage.rect_in_raster_device_pixels
        } else {
            rect_of_size(raster_size)
        };
        self.composite_frame_from_layers(
            env,
            &surface,
            &frame,
            repaint_rect,
            &frame_damage.layers,
            &rects_painted_straight,
            true,
        );
        self.remember_painted_frame(
            env,
            pending_frame.viewport_rect,
            self.latest_page_generation,
            display_list,
            frame_inputs,
            frame_damage.layers,
        );
        self.surface_drawn_by_parent = Some(surface);
        self.presented_frame = Some(pending_frame.viewport_rect);
        self.pending_present_frame = None;
        self.pending_present_frame_scheduled = false;
        self.presents_next_frame_in_full = false;
    }

    /// Paints a screenshot into the target, without the overlays of the browser and at the raster's own scale: as the
    /// first frame of a context that only the reader of the screenshot sees, through layers and tiles of its own, so
    /// that tests that compare screenshots check the path that frames are presented through.
    pub fn paint_screenshot(
        &mut self,
        env: &PresentingEnvironment<'_>,
        target: &Rc<PaintingSurface>,
        origin: IntPoint,
        display_list: &Rc<DisplayList>,
        frame_inputs: &FrameInputs,
    ) {
        let frame = FrameToPaint {
            display_list,
            frame_inputs,
            updates_layer_overlay: false,
        };
        let target_size = target.size();
        self.with_layered_paint_state(LayeredPaintState::of_screenshot(target_size, origin), |this| {
            let live_content = this.live_content(env, &frame);
            let pending_frame = PendingFrame::within(rect_of_size(target_size));
            let mut frame_damage = this
                .frame_damage_for(
                    env,
                    &pending_frame,
                    &frame,
                    &live_content,
                    &mut TileKeyingAttempt::Synchronous,
                )
                .expect("screenshots are painted synchronously");
            let (_, rects_painted_straight) =
                this.raster_and_present_layers(env, target, &frame, &mut frame_damage, &live_content, false, false);
            this.composite_frame_from_layers(
                env,
                target,
                &frame,
                frame_damage.rect_in_raster_device_pixels,
                &frame_damage.layers,
                &rects_painted_straight,
                false,
            );
        });
        env.raster.flush(target);
    }

    /// Runs `paint` with the state that painting through the layers reads and changes swapped for `state`, and then
    /// puts the context's own state back.
    fn with_layered_paint_state(&mut self, mut state: LayeredPaintState, paint: impl FnOnce(&mut Self)) {
        self.swap_layered_paint_state(&mut state);
        paint(self);
        self.swap_layered_paint_state(&mut state);
    }

    fn swap_layered_paint_state(&mut self, state: &mut LayeredPaintState) {
        // Each field is named, so a new field of the state does not compile until it is swapped too.
        let LayeredPaintState {
            layers,
            painted_frame,
            layer_overlay,
            viewport_size,
            belongs_to_remote_layer,
            backing_stores,
            raster_scale,
            raster_translation,
            raster_region,
        } = state;
        std::mem::swap(&mut self.layers, layers);
        std::mem::swap(&mut self.painted_frame, painted_frame);
        std::mem::swap(&mut self.layer_overlay, layer_overlay);
        std::mem::swap(&mut self.viewport_size, viewport_size);
        std::mem::swap(&mut self.belongs_to_remote_layer, belongs_to_remote_layer);
        std::mem::swap(&mut self.backing_stores, backing_stores);
        std::mem::swap(&mut self.raster_scale, raster_scale);
        std::mem::swap(&mut self.raster_translation, raster_translation);
        std::mem::swap(&mut self.raster_region, raster_region);
    }

    /// The surface that holds the frame on screen as a whole, with what the window server shows above the store
    /// composited into it, and the size of the frame in it.
    pub fn presented_frame_for_snapshot(
        &mut self,
        env: &PresentingEnvironment<'_>,
    ) -> Option<(Rc<PaintingSurface>, IntSize)> {
        self.keep_system_from_purging_tiles();
        let source = self.surface_of_presented_frame_with_window_server_layers_composited_in(env)?;
        let source_size = source.size();
        let frame_size = IntSize {
            width: self.size_of_latest_rendered_frame.width.min(source_size.width),
            height: self.size_of_latest_rendered_frame.height.min(source_size.height),
        };
        if frame_size.is_empty() {
            return None;
        }
        Some((source, frame_size))
    }

    fn surface_of_presented_frame_with_window_server_layers_composited_in(
        &self,
        env: &PresentingEnvironment<'_>,
    ) -> Option<Rc<PaintingSurface>> {
        let painted_frame_shown_by_window_server = self
            .painted_frame
            .as_ref()
            .filter(|painted_frame| painted_frame.layers.shown_by_window_server());
        // The layers that the window server showed are composited in from their tiles, so without the tiles there is
        // no frame to snapshot until the next one is painted.
        if painted_frame_shown_by_window_server
            .is_some_and(|painted_frame| painted_frame.tiles_were_dropped_while_hidden)
        {
            return None;
        }
        let composite_layers_shown_by_window_server =
            |composited: &Rc<PaintingSurface>, painted_frame: &PaintedFrame| {
                let frame = FrameToPaint {
                    display_list: &painted_frame.display_list,
                    frame_inputs: &painted_frame.frame_inputs,
                    updates_layer_overlay: false,
                };
                let snapshot_env = PresentingEnvironment {
                    nested_contexts: &NoCompositedContexts,
                    remote_layer: env.remote_layer.clone(),
                    ..*env
                };
                let rect_of_surface = rect_of_size(composited.size());
                self.composite_layers_shown_by_window_server(
                    &snapshot_env,
                    composited,
                    &frame,
                    rect_of_surface,
                    &painted_frame.layers,
                );
                self.paint_overlays(&snapshot_env, composited, &painted_frame.frame_inputs);
            };
        // No store holds a frame the window server shows every layer of, so the frame is composited from its layers.
        if let Some(painted_frame) = painted_frame_shown_by_window_server
            .filter(|painted_frame| painted_frame.layers.window_server_shows_every_layer())
        {
            let composited =
                env.raster
                    .create_surface(self.size_of_latest_rendered_frame, None, false, PixelRange::Standard)?;
            composite_layers_shown_by_window_server(&composited, painted_frame);
            return Some(composited);
        }
        let mut source = self.backing_stores.latest_rendered_surface()?;
        if let Some(painted_frame) = painted_frame_shown_by_window_server {
            let source_size = source.size();
            let composited = env
                .raster
                .create_surface(source_size, Some(&source), false, PixelRange::Standard);
            if let Some(composited) = composited {
                let source_rect = rect_of_size(source_size);
                env.raster.draw_surface(
                    &composited,
                    &source,
                    source_rect,
                    source_rect,
                    SurfaceBlend::Source,
                    SurfaceSampling::Nearest,
                );
                composite_layers_shown_by_window_server(&composited, painted_frame);
                source = composited;
            }
        }
        Some(source)
    }

    pub fn spare_tile_eviction_timer_fired(&mut self, env: &PresentingEnvironment<'_>) {
        self.layers.spare_tile_eviction_timer_fired(env);
    }

    pub fn tile_raster_scratch_surface_release_timer_fired(&mut self) {
        self.layers.tile_raster_scratch_surface_release_timer_fired();
    }

    fn allows_lcd_text(&self, frame_inputs: &FrameInputs) -> bool {
        let tree = &frame_inputs.visual_context_tree;
        // LCD coverage follows the physical pixel grid.
        self.backing_stores.publication() == StorePublication::Published
            && !self.scales_frames_to_fit
            // A pinch from zoom 1 keeps the tiles it starts with, scaled, until it rasters at another scale.
            && frame_inputs.raster_scale == 1
            && self.device_pixel_ratio.fract() == 0.0
            // A blend or backdrop filter that reads the root group needs its original isolation from the canvas fill.
            && !tree.blend_mode_or_backdrop_filter_reads_root_group()
    }

    /// Paints what the compositor draws over the page: the overlays of the browser and of the layers.
    fn paint_overlays(
        &self,
        env: &PresentingEnvironment<'_>,
        target: &Rc<PaintingSurface>,
        frame_inputs: &FrameInputs,
    ) {
        env.paint(target, PaintingResources::Overlays, false, None, |mut canvas| {
            frame_inputs.overlays.paint(&mut canvas);
        });
        let Some(layer_overlay_frame) = self.layer_overlay.latest_frame() else {
            return;
        };
        env.paint(target, PaintingResources::Overlays, false, None, |mut canvas| {
            layer_overlay_frame.records.paint(&mut canvas);
        });
    }

    /// Until when the compositor layers overlay needs frames without anything else changing.
    pub fn layer_overlay_needs_frames_until(&self) -> Option<MonotonicTime> {
        self.layer_overlay.needs_frames_until()
    }

    /// What the compositor layers window is to be told of the frame painted last, if anything.
    pub fn take_description_of_layers_to_publish(&mut self, now: MonotonicTime) -> Option<CompositorLayersDescription> {
        self.layer_overlay.overlay_mut()?.take_description_to_publish(now)
    }
}

pub(crate) fn replay_into(
    env: &PresentingEnvironment<'_>,
    target: &Rc<PaintingSurface>,
    frame: &FrameToPaint<'_>,
    selection: ReplaySelection<'_>,
) {
    let scroll_offsets = frame.frame_inputs.presented_scroll_state_snapshot.device_offsets();
    replay_with_scroll_offsets(env, target, frame, selection, scroll_offsets);
}

pub(crate) fn replay_with_scroll_offsets(
    env: &PresentingEnvironment<'_>,
    target: &Rc<PaintingSurface>,
    frame: &FrameToPaint<'_>,
    selection: ReplaySelection<'_>,
    scroll_offsets: &[FloatPoint],
) {
    let frame_inputs = frame.frame_inputs;
    let display_list = frame.display_list;
    assert_eq!(
        display_list.compatible_visual_context_tree_structural_epoch(),
        frame_inputs.visual_context_tree.structural_epoch
    );
    env.paint(
        target,
        PaintingResources::Page,
        selection.allows_lcd_text,
        selection.gain_map_headroom,
        |canvas| {
            let replay_frame = ReplayFrame {
                scroll_offsets,
                scrollbars: &frame_inputs.scrollbars,
                time_ns: frame_inputs.painted_at.nanoseconds(),
                composited_contexts: env.nested_contexts,
                current_video_frame: &|sink_handle| env.current_video_frame(sink_handle),
                current_canvas_surface: &|canvas_id| env.current_canvas_surface(canvas_id),
            };
            let storage = display_list.storage();
            let tree = &frame_inputs.visual_context_tree;
            replay_display_list(
                tree,
                storage,
                display_list.root_group_color(),
                &replay_frame,
                selection,
                canvas,
            );
        },
    );
}

/// Composites rasters of the frame into the target, which is what `composited_into` says, through `composite`, which
/// enters the effects the compositor applies to them as a replay of the frame's list enters them.
pub(crate) fn composite_inside_effects_of_frame(
    env: &PresentingEnvironment<'_>,
    target: &Rc<PaintingSurface>,
    frame: &FrameToPaint<'_>,
    composited_into: CompositedInto,
    composite: impl FnOnce(&mut CompositingInsideEffects<'_, '_, FfiRasterPainter>),
) {
    let frame_inputs = frame.frame_inputs;
    let display_list = frame.display_list;
    env.paint(target, PaintingResources::Page, false, None, |canvas| {
        let replay_frame = ReplayFrame {
            scroll_offsets: frame_inputs.presented_scroll_state_snapshot.device_offsets(),
            scrollbars: &frame_inputs.scrollbars,
            time_ns: frame_inputs.painted_at.nanoseconds(),
            composited_contexts: env.nested_contexts,
            current_video_frame: &|sink_handle| env.current_video_frame(sink_handle),
            current_canvas_surface: &|canvas_id| env.current_canvas_surface(canvas_id),
        };
        let storage = display_list.storage();
        let tree = &frame_inputs.visual_context_tree;
        composite_inside_effects(
            tree,
            storage,
            display_list.root_group_color(),
            &replay_frame,
            composited_into,
            canvas,
            composite,
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNSCALED: FloatSize = FloatSize {
        width: 1.0,
        height: 1.0,
    };

    #[test]
    fn a_wide_viewport_rasters_a_full_height_band_around_the_visible_part() {
        let viewport = IntSize {
            width: 40000,
            height: 150,
        };
        let region = raster_region_around(IntRect::new(30000, 0, 360, 150), viewport, UNSCALED, None).unwrap();
        assert_eq!(region.width, 16382);
        assert_eq!(region.height, 150);
        assert!(region.contains_rect(IntRect::new(30000, 0, 360, 150)));
        assert_eq!(region.x, 30180 - 16382 / 2);
    }

    #[test]
    fn a_region_stays_put_while_it_holds_the_visible_part() {
        let viewport = IntSize {
            width: 40000,
            height: 150,
        };
        let first = raster_region_around(IntRect::new(0, 0, 360, 150), viewport, UNSCALED, None).unwrap();
        assert_eq!(first.x, 0);
        let nearby = raster_region_around(IntRect::new(4000, 0, 360, 150), viewport, UNSCALED, Some(first)).unwrap();
        assert_eq!(nearby, first);
        let far = raster_region_around(IntRect::new(20000, 0, 360, 150), viewport, UNSCALED, Some(first)).unwrap();
        assert!(far.contains_rect(IntRect::new(20000, 0, 360, 150)));
    }

    #[test]
    fn a_region_stays_within_the_viewport_and_the_pixel_budget() {
        let viewport = IntSize {
            width: 12000,
            height: 2000,
        };
        let scale = FloatSize {
            width: 2.0,
            height: 2.0,
        };
        let region = raster_region_around(IntRect::new(11900, 1900, 100, 100), viewport, scale, None).unwrap();
        assert!(rect_of_size(viewport).contains_rect(region));
        assert!(region.contains_rect(IntRect::new(11900, 1900, 100, 100)));
        let pixels = (region.width as f32 * scale.width + 2.0) * (region.height as f32 * scale.height + 2.0);
        assert!(pixels <= MAXIMUM_PIXEL_COUNT_OF_64_MIB_SURFACE);
        assert!(region.width as f32 * scale.width + 2.0 <= MAXIMUM_RASTER_DIMENSION);
    }

    #[test]
    fn a_visible_part_too_large_to_raster_gets_no_region() {
        let viewport = IntSize {
            width: 40000,
            height: 40000,
        };
        assert_eq!(
            raster_region_around(IntRect::new(0, 0, 20000, 100), viewport, UNSCALED, None),
            None
        );
    }
}
