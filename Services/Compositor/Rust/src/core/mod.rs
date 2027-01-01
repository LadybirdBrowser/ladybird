/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Context lifecycle, frame scheduling, and input routing for the compositor.

pub mod animated_image;
mod animated_images;
mod canvas_captures;
mod canvas_stillness;
mod connections;
mod drag_images;
pub mod image_decoders;
mod input;
pub mod messages;
#[cfg(test)]
mod messages_tests;
mod placeholder_canvases;
pub mod presenting;
pub(crate) mod registrations;
mod remote_layers;
mod screenshots;
pub mod still_images;
mod testing;
mod video_planes;
pub mod video_sinks;
pub mod web_content_connection;
mod webgl_losses;
mod wheel;

use crate::client_work_queues::ClientWorkQueues;
use crate::context_scene::PreparedVisualContextTree;
use crate::context_state::{
    ContextState, ContextUpdateResult, FirstWheelStepRoute, ParentLinkMaker, PreparedDisplayListInstallation,
};
use crate::display_list_chunk_stores::DisplayListChunkStores;
use crate::host::{
    ContextTimer, DisplayTickInputs, DisplayTickResult, Host, PendingFrame, PresentRequest, PresentScheduling,
    PresentationId, Timer, WebContentClientId,
};
use crate::overlays::UIOverlays;
use crate::prepared_web_content::PreparedWebContentMessage;
use crate::presenting::{ContextPresenting, PurgeableTiles};
use crate::raster_host::{DrawnResourceIds, RasterHost};
use crate::remote_layers::RemoteLayers;
use crate::surfaces::painting_surface::PaintingSurface;
use crate::wheel_gesture_routing::WheelGestureIdAllocator;
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::summary::DisplayListSummary;
use libcompositing_rust::ipc_types::{
    Compositing_ContextVisibility as ContextVisibility, Compositing_ScreenshotRequestId as ScreenshotRequestId,
};
use libcompositing_rust::scrolling::{CompositorContextId, KeyboardScrollState, ScrollStateSnapshot};
use libcore_rust::event_loop_handle::{EventLoopHandle, LoopBoundWeak};
use libgfx_rust::{FloatPoint, IntSize};
use placeholder_canvases::PlaceholderCanvases;
use presenting::{PendingAsyncPresent, PresentationCapabilities};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use video_sinks::VideoSinks;

/// Where the core is, for tasks that its workers post to its event loop. None of them runs once the core is gone.
#[derive(Clone)]
struct CoreOnEventLoop(LoopBoundWeak<Cell<*mut CompositorCore>>);

impl CoreOnEventLoop {
    fn post(&self, task: impl FnOnce(*mut CompositorCore) + Send + 'static) {
        self.0.post(|address| task(address.get()));
    }
}

pub struct CompositorCore {
    address: Rc<Cell<*mut CompositorCore>>,
    on_event_loop: CoreOnEventLoop,
    host: Rc<Host>,
    browser: RefCell<Option<connections::BrowserConnection>>,
    registrations: registrations::Registrations,
    raster: RasterHost,
    video_sinks: Rc<VideoSinks>,
    still_images: still_images::StillImages,
    animated_images: animated_images::AnimatedImages,
    image_decoders: image_decoders::ImageDecoders,
    has_gpu: bool,
    contexts: HashMap<CompositorContextId, RefCell<ContextState>>,
    presenting: HashMap<CompositorContextId, RefCell<ContextPresenting>>,
    presentations: RefCell<HashMap<PresentationId, PresentationCapabilities>>,
    last_presentation_id: Cell<u64>,
    async_presents: RefCell<Vec<PendingAsyncPresent>>,
    root_context_hidden_last: Cell<Option<CompositorContextId>>,
    root_context_replaced_last: Cell<Option<CompositorContextId>>,
    window_server_may_show_high_dynamic_range: Cell<bool>,
    present_requests: RefCell<Vec<PresentRequest>>,
    is_entered: Cell<bool>,
    wheel_gesture_id_allocator: Rc<WheelGestureIdAllocator>,
    scrollbars_always_shown: bool,
    answers_testing_messages: bool,
    pub(crate) display_list_chunk_stores: Arc<DisplayListChunkStores>,
    client_work_queues: ClientWorkQueues<Result<PreparedWebContentMessage, libipc_rust::DecodeError>>,
    remote_layers: RefCell<RemoteLayers>,
    webgl_contexts: RefCell<crate::webgl::WebGLContexts>,
    placeholder_canvases: RefCell<PlaceholderCanvases>,
    canvas_activity: RefCell<crate::canvas_activity::CanvasActivity>,
    pub(crate) canvas_captures: RefCell<crate::canvas_capture::CanvasCaptures>,
    canvases_coming_to_rest_timer_is_set: Cell<bool>,
    check_of_webgl_contexts_is_scheduled: Cell<bool>,
    snapshots: RefCell<HashMap<WebContentClientId, HashMap<u64, Rc<PaintingSurface>>>>,
    screenshots: RefCell<HashMap<ScreenshotRequestId, screenshots::Screenshot>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ContextOwnerCheckResult {
    OwnedByClient,
    ContextUnavailable,
    ConflictingOwner,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WheelStepOrigin {
    UI,
    Fling,
    MainThread,
}

// How a wheel step went in a context that presented and published what the step changed itself.
#[derive(Default)]
struct AppliedWheelStep {
    // What is left for the context that routes the step to present and report.
    result: ContextUpdateResult,
    presents_frame: bool,
    // The context whose box the step scrolled, if it went through apply_wheel_step_result().
    scrolled_context_id: Option<CompositorContextId>,
}

struct NestedContextTakingWheelStep<'a> {
    context_id: CompositorContextId,
    // Null when the step cannot be handed to the context.
    context: Option<&'a RefCell<ContextState>>,
    position: FloatPoint,
    route: FirstWheelStepRoute,
}

struct FirstWheelStepInNestedContexts<'a> {
    // The innermost context that the step went into, whose page sees the step.
    innermost_context_id: CompositorContextId,
    // The context that takes the step, which is empty when each of them passes the step on.
    taking_context: Option<NestedContextTakingWheelStep<'a>>,
}

struct Entered<'a>(&'a Cell<bool>);

fn union_of_drawn_ids<'a>(scene: &'a [u64], previous: &'a [u64]) -> Cow<'a, [u64]> {
    if previous.is_empty() || scene == previous {
        return Cow::Borrowed(scene);
    }
    if scene.is_empty() {
        return Cow::Borrowed(previous);
    }
    // The host retains by membership, so duplicates do not need to be removed here.
    Cow::Owned([scene, previous].concat())
}

pub(crate) fn with_drawn_resources(
    summary: Option<&DisplayListSummary>,
    previous_summary: Option<&DisplayListSummary>,
    mut image_frame_ids: Vec<u64>,
    clip_path_identities: &[u64],
    layer_filter_cache_keys: &[u64],
    retain: impl FnOnce(DrawnResourceIds<'_>),
) {
    let ids = |ids_of: fn(&DisplayListSummary) -> &[u64]| summary.map_or(&[][..], ids_of);
    let previous_ids = |ids_of: fn(&DisplayListSummary) -> &[u64]| previous_summary.map_or(&[][..], ids_of);
    let font_ids = union_of_drawn_ids(ids(|s| &s.font_ids), previous_ids(|s| &s.font_ids));
    let video_sink_handles =
        union_of_drawn_ids(ids(|s| &s.video_sink_handles), previous_ids(|s| &s.video_sink_handles));
    image_frame_ids.extend_from_slice(previous_ids(|s| &s.image_frame_ids));
    retain(DrawnResourceIds {
        font_ids: &font_ids,
        image_frame_ids: &image_frame_ids,
        video_sink_handles: &video_sink_handles,
        clip_path_identities,
        layer_filter_cache_keys,
    });
}

impl<'a> Entered<'a> {
    fn new(is_entered: &'a Cell<bool>) -> Self {
        assert!(!is_entered.get());
        is_entered.set(true);
        Self(is_entered)
    }
}

impl Drop for Entered<'_> {
    fn drop(&mut self) {
        // Once for all the surfaces that the call let go of.
        crate::window_server::give_back_memory_of_released_surfaces();
        self.0.set(false);
    }
}

impl CompositorCore {
    /// Makes a core that lives until the caller drops it as the box that it is.
    pub fn create(
        host: Rc<Host>,
        raster: RasterHost,
        video_sinks: Rc<VideoSinks>,
        event_loop: EventLoopHandle,
        scrollbars_always_shown: bool,
        answers_testing_messages: bool,
        has_gpu: bool,
    ) -> *mut Self {
        let worker_count = (std::thread::available_parallelism().map_or(1, usize::from) / 2).clamp(1, 4);
        let address = Rc::new(Cell::new(std::ptr::null_mut::<Self>()));
        let on_event_loop = CoreOnEventLoop(LoopBoundWeak::new(event_loop, Rc::downgrade(&address)));
        let core = on_event_loop.clone();
        let has_message_prepared = move |client| {
            core.post(move |core| {
                // SAFETY: The core is there, and is borrowed for no longer than this.
                let host = unsafe { &*core }.host.clone();
                host.take_messages_of_web_content(client);
            });
        };
        let client_work_queues = ClientWorkQueues::new(worker_count, has_message_prepared, host.worker_started());
        let core = Box::into_raw(Box::new(Self {
            address,
            on_event_loop,
            host,
            browser: RefCell::default(),
            registrations: registrations::Registrations::default(),
            raster,
            video_sinks,
            still_images: still_images::StillImages::default(),
            animated_images: animated_images::AnimatedImages::default(),
            image_decoders: image_decoders::ImageDecoders::default(),
            has_gpu,
            contexts: HashMap::new(),
            presenting: HashMap::new(),
            presentations: RefCell::new(HashMap::new()),
            last_presentation_id: Cell::new(0),
            async_presents: RefCell::new(Vec::new()),
            root_context_hidden_last: Cell::new(None),
            root_context_replaced_last: Cell::new(None),
            window_server_may_show_high_dynamic_range: Cell::new(true),
            present_requests: RefCell::new(Vec::new()),
            is_entered: Cell::new(false),
            wheel_gesture_id_allocator: Rc::new(WheelGestureIdAllocator::default()),
            scrollbars_always_shown,
            answers_testing_messages,
            display_list_chunk_stores: Arc::default(),
            client_work_queues,
            remote_layers: RefCell::default(),
            webgl_contexts: RefCell::default(),
            placeholder_canvases: RefCell::default(),
            canvas_activity: RefCell::default(),
            canvas_captures: RefCell::default(),
            canvases_coming_to_rest_timer_is_set: Cell::new(false),
            check_of_webgl_contexts_is_scheduled: Cell::new(false),
            snapshots: RefCell::default(),
            screenshots: RefCell::default(),
        }));
        // SAFETY: The core was just made.
        unsafe { &*core }.address.set(core);
        core
    }

    pub fn raster(&self) -> &RasterHost {
        &self.raster
    }

    pub fn canvas_2d_contexts(&self) -> std::cell::RefMut<'_, crate::canvas_2d_contexts::Canvas2DContexts> {
        self.raster.canvas_2d_contexts()
    }

    pub fn webgl_contexts(&self) -> std::cell::RefMut<'_, crate::webgl::WebGLContexts> {
        self.webgl_contexts.borrow_mut()
    }

    /// Schedules what a message the core took asked for.
    pub fn finish_message(&self, now: MonotonicTime) {
        let _entered = self.enter();

        self.finish_entry(now);
    }

    pub fn create_context(
        &mut self,
        context_id: CompositorContextId,
        page_id: Option<u64>,
        web_content_client_id: WebContentClientId,
        now: MonotonicTime,
    ) {
        let _entered = Entered::new(&self.is_entered);

        assert!(!self.contexts.contains_key(&context_id));
        self.display_list_chunk_stores
            .begin_context(web_content_client_id, context_id);
        if let Some(page_id) = page_id {
            assert!(page_id > 0);
            assert_eq!(context_id.0, page_id);
        }

        self.contexts.entry(context_id).or_insert_with(|| {
            RefCell::new(ContextState::new(
                context_id,
                page_id,
                web_content_client_id,
                self.host.clone(),
                self.wheel_gesture_id_allocator.clone(),
                self.scrollbars_always_shown,
            ))
        });
        self.presenting
            .insert(context_id, RefCell::new(ContextPresenting::new(page_id.is_some())));
        self.finish_entry(now);
    }

    // Also leaves the contexts nested in it without a parent.
    pub fn destroy_context(&mut self, context_id: CompositorContextId, now: MonotonicTime) {
        let _entered = Entered::new(&self.is_entered);

        assert!(self.context_if_present(context_id).is_some());
        self.cancel_pending_async_presents_for_context(context_id);
        self.clear_parent_context(context_id, now);
        for (&id, possible_child_context) in &self.contexts {
            if id == context_id {
                continue;
            }
            let parent_context_id = possible_child_context.borrow().parent_context_id();
            if parent_context_id == Some(context_id) {
                possible_child_context
                    .borrow_mut()
                    .set_parent_context(None, ParentLinkMaker::ContextOwner);
            }
        }
        let client = self
            .contexts
            .remove(&context_id)
            .map(|context| context.borrow().web_content_client_id());
        self.presenting.remove(&context_id);
        if let Some(client) = client {
            self.display_list_chunk_stores.forget_context(client, context_id);
            self.context_no_longer_draws_still_images(client, context_id);
        }
        self.forget_animated_images_in_view_of(context_id);
        self.remote_layers.borrow_mut().context_destroyed(context_id);
        self.forget_hidden_root_context(context_id);
        self.host
            .destroy_timers(|timer| matches!(timer, Timer::Context(id, _) if *id == context_id));
        self.update_scroll_capabilities(now);
        self.schedule_update_of_unpainted_video_sinks_if_needed();
        self.finish_entry(now);
        self.raster.destroy_targets_of_context(context_id);
        self.raster.purge_unused_gpu_resources_once_idle();
    }

    pub fn forget_web_content_client(&mut self, client: WebContentClientId, now: MonotonicTime) {
        self.registrations.forget(registrations::Source::WebContent(client));
        self.registrations.forget(registrations::Source::RenderClock(client));
        self.client_work_queues.forget_client(client);
        self.display_list_chunk_stores.forget_client(client);
        self.canvas_2d_contexts().forget_client(client);
        self.canvas_captures.borrow_mut().forget_client(client);
        self.webgl_contexts().forget_client(client);
        self.forget_images_of_client(client);
        self.raster.resources().forget_client(client);
        self.forget_placeholder_canvases_of_client(client);
        self.raster.canvas_surfaces().forget_client(client);
        self.forget_canvases_of_client(client);
        self.forget_snapshots_of_client(client);
        self.forget_video_sinks_of_client(client);
        self.fail_screenshots_of_client(client);

        let context_ids: Vec<_> = self
            .contexts_of_client(client)
            .map(|(context_id, _)| context_id)
            .collect();
        for context_id in context_ids {
            self.destroy_context(context_id, now);
        }
        self.host.forget_web_content(client);
        // NB: Skia keeps the surfaces that went away here for the surfaces made next, and what the other clients show may
        //     not be painted again for a long time.
        self.raster.purge_unused_gpu_resources_once_idle();
    }

    pub fn check_context_owner(
        &self,
        context_id: CompositorContextId,
        client: WebContentClientId,
    ) -> ContextOwnerCheckResult {
        let _entered = self.enter();

        let Some(context) = self.context_if_present(context_id) else {
            return ContextOwnerCheckResult::ContextUnavailable;
        };
        if !context.borrow().is_owned_by(client) {
            return ContextOwnerCheckResult::ConflictingOwner;
        }

        ContextOwnerCheckResult::OwnedByClient
    }

    pub fn answers_testing_messages(&self) -> bool {
        self.answers_testing_messages
    }

    // What a client shows is rooted at the context presented to it, and no context is nested in itself.
    pub fn context_can_be_nested_in(
        &self,
        context_id: CompositorContextId,
        parent_context_id: CompositorContextId,
    ) -> bool {
        let _entered = self.enter();

        let context = self.context_if_present(context_id).expect("context exists");
        !context.borrow().presents_to_client() && parent_context_id != context_id
    }

    pub fn set_parent_context(
        &self,
        context_id: CompositorContextId,
        parent_context_id: Option<CompositorContextId>,
        maker: ParentLinkMaker,
        now: MonotonicTime,
    ) {
        let _entered = self.enter();

        self.set_parent_context_inner(context_id, parent_context_id, maker, now);
        self.finish_entry(now);
    }

    pub fn stop_presenting_to_client(&self, context_id: CompositorContextId, now: MonotonicTime) {
        let _entered = self.enter();

        let context = self.context_if_present(context_id).expect("context exists");
        self.unbind_presentation_inner(context_id, now);
        context.borrow_mut().stop_presenting_to_client();
        if let Some(presenting) = self.presenting_of(context_id) {
            presenting.borrow_mut().stop_presenting_to_client();
        }
        self.keep_only_drawn_resources_inner(context_id);
        self.finish_entry(now);
    }

    pub fn viewport_size_updated(
        &self,
        context_id: CompositorContextId,
        viewport_size: IntSize,
        device_pixel_ratio: f64,
        window_resize_in_progress: bool,
        now: MonotonicTime,
    ) {
        let _entered = self.enter();

        let (Some(context), Some(presenting)) = (self.context_if_present(context_id), self.presenting_of(context_id))
        else {
            return;
        };
        let overlays_need_frame = context
            .borrow_mut()
            .viewport_size_updated(viewport_size, device_pixel_ratio);
        let is_page_presentation_context = {
            let context = context.borrow();
            context.page_id().is_some() && context.parent_context_id().is_none()
        };
        presenting.borrow_mut().set_viewport_size(
            viewport_size,
            device_pixel_ratio,
            is_page_presentation_context && window_resize_in_progress,
        );
        self.resize_backing_stores_if_needed(context_id, now);
        if overlays_need_frame {
            self.request_present_at_presented_viewport_rect(context_id);
        }
        if presenting.borrow().window_resize_in_progress() {
            presenting
                .borrow()
                .schedule_backing_store_shrink(context_id, &self.host);
        }
        self.finish_entry(now);
    }

    pub fn set_ui_overlays(&self, context_id: CompositorContextId, ui_overlays: UIOverlays, now: MonotonicTime) {
        let _entered = self.enter();

        let Some(context) = self.context_if_present(context_id) else {
            return;
        };
        if context.borrow_mut().set_ui_overlays(ui_overlays, now) {
            self.request_present_at_presented_viewport_rect(context_id);
        }
        self.finish_entry(now);
    }

    fn request_present_at_presented_viewport_rect(&self, context_id: CompositorContextId) {
        self.present_requests.borrow_mut().push(PresentRequest {
            context_id,
            viewport_rect: None,
            scheduling: PresentScheduling::OnNextDisplayTick,
        });
    }

    pub fn register_presentation(&self, presentation_id: PresentationId, capabilities: PresentationCapabilities) {
        let _entered = self.enter();

        self.presentations.borrow_mut().insert(presentation_id, capabilities);
        let window_server = crate::window_server::create_for_presentation(&self.raster);
        self.remote_layers
            .borrow_mut()
            .register_presentation(presentation_id, window_server);
    }

    // Leaves every context bound to the presentation unbound.
    pub fn unregister_presentation(&self, presentation_id: PresentationId, now: MonotonicTime) {
        let _entered = self.enter();

        let was_holding_changes = self.remote_layers.borrow().is_holding_changes();
        let destroyed = self.remote_layers.borrow_mut().unregister_presentation(presentation_id);
        self.update_synchronized_resize_hold_timer(was_holding_changes);
        self.host.destroy_timers(
            |timer| matches!(timer, Timer::RemoteLayerAwaitsFrame(id) if destroyed.remote_layer_ids.contains(id)),
        );
        for context_id in destroyed.contexts {
            self.context_left_remote_layer(context_id, now);
        }

        let bound_context_ids: Vec<CompositorContextId> = self
            .contexts
            .iter()
            .filter(|(_, context)| context.borrow().bound_presentation() == Some(presentation_id))
            .map(|(&context_id, _)| context_id)
            .collect();
        for context_id in bound_context_ids {
            self.unbind_presentation_inner(context_id, now);
        }
        self.presentations.borrow_mut().remove(&presentation_id);
        self.registrations
            .forget(registrations::Source::Presentation(presentation_id));
        self.host.forget_presentation(presentation_id);
        self.finish_entry(now);
    }

    pub fn set_scrollbar_track_press_jumps(&self, presentation_id: PresentationId, jumps: bool, now: MonotonicTime) {
        let _entered = self.enter();

        if let Some(capabilities) = self.presentations.borrow_mut().get_mut(&presentation_id) {
            capabilities.scrollbar_track_press_jumps = jumps;
        }
        self.update_scroll_capabilities(now);
        self.finish_entry(now);
    }

    pub fn set_reduces_motion(&self, presentation_id: PresentationId, reduces_motion: bool, now: MonotonicTime) {
        let _entered = self.enter();

        if let Some(capabilities) = self.presentations.borrow_mut().get_mut(&presentation_id) {
            capabilities.reduces_motion = reduces_motion;
        }
        self.update_scroll_capabilities(now);
        self.finish_entry(now);
    }

    pub fn set_scrollbars_always_shown(&self, presentation_id: PresentationId, always_shown: bool, now: MonotonicTime) {
        let _entered = self.enter();

        if let Some(capabilities) = self.presentations.borrow_mut().get_mut(&presentation_id) {
            capabilities.scrollbars_always_shown = always_shown;
        }
        self.update_scroll_capabilities(now);
        self.finish_entry(now);
    }

    fn invalidate_and_resize_backing_stores(&self, context_id: CompositorContextId, now: MonotonicTime) {
        if let Some(presenting) = self.presenting_of(context_id) {
            presenting.borrow_mut().invalidate_backing_stores();
        }
        self.resize_backing_stores_if_needed(context_id, now);
    }

    // Each root context presents to the presentation it is bound to. Unbound contexts keep rendering, but publish
    // nothing.
    pub fn bind_presentation(
        &self,
        context_id: CompositorContextId,
        presentation_id: PresentationId,
        now: MonotonicTime,
    ) {
        let _entered = self.enter();

        if !self.presentations.borrow().contains_key(&presentation_id) {
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr(),
                "Compositor: Ignoring binding of context {} to presentation {}, which is already gone",
                context_id.0,
                presentation_id.0
            );
            return;
        }
        let Some(context) = self.context_if_present(context_id) else {
            return;
        };
        if !context.borrow().presents_to_client() {
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr(),
                "Compositor: Ignoring presentation binding for context {}, which is not a root context",
                context_id.0
            );
            return;
        }
        if context.borrow().bound_presentation() == Some(presentation_id) {
            return;
        }
        self.unbind_presentation_inner(context_id, now);
        context.borrow_mut().set_bound_presentation(Some(presentation_id));
        self.update_scroll_capabilities(now);
        // The new presentation has seen none of the context's buffers, so it gets buffers of its own.
        self.invalidate_and_resize_backing_stores(context_id, now);
        self.finish_entry(now);
    }

    pub fn set_display_metadata(
        &self,
        context_id: CompositorContextId,
        display_id: Option<u64>,
        refresh_rate: f64,
        high_dynamic_range_headroom: Option<f32>,
        now: MonotonicTime,
    ) {
        let _entered = self.enter();

        assert!(refresh_rate.is_finite() && refresh_rate > 0.0);
        let Some(context) = self.context_if_present(context_id) else {
            return;
        };
        let headroom_changed = {
            let mut context = context.borrow_mut();
            let previous_headroom = context.quantized_high_dynamic_range_headroom();
            context.display_high_dynamic_range_headroom = high_dynamic_range_headroom;
            context.display_id = display_id;
            context.display_refresh_rate = refresh_rate;
            previous_headroom != context.quantized_high_dynamic_range_headroom()
        };
        if self
            .presenting_of(context_id)
            .is_some_and(|presenting| presenting.borrow().pending_present_frame_scheduled())
        {
            self.schedule_pending_present_frame(context_id, now);
        }
        // The contexts nested in it that know no display of their own are shown on its display too.
        self.resume_display_ticks_of_contexts_nested_in(context_id, now);
        if headroom_changed && self.window_server_may_show_high_dynamic_range.get() {
            self.present_current_frame(context_id, now);
        }
        self.finish_entry(now);
    }

    pub fn set_window_server_may_show_high_dynamic_range(&self, may_show: bool, now: MonotonicTime) {
        let _entered = self.enter();

        if self.window_server_may_show_high_dynamic_range.replace(may_show) == may_show {
            return;
        }
        let context_ids: Vec<CompositorContextId> = self.presenting.keys().copied().collect();
        for context_id in context_ids {
            self.present_current_frame(context_id, now);
        }
        self.finish_entry(now);
    }

    pub fn set_presents_from_cpu_memory(
        &self,
        context_id: CompositorContextId,
        presents_from_cpu_memory: bool,
        now: MonotonicTime,
    ) {
        let _entered = self.enter();

        let Some(context) = self.context_if_present(context_id) else {
            return;
        };
        if context.borrow().presents_from_cpu_memory == presents_from_cpu_memory {
            return;
        }
        context.borrow_mut().presents_from_cpu_memory = presents_from_cpu_memory;
        // NB: Without a GPU, the backing stores are in CPU memory either way.
        if !self.has_gpu {
            return;
        }
        // NB: Otherwise, the presentation would read every frame back from GPU memory on its main thread.
        self.invalidate_and_resize_backing_stores(context_id, now);
        self.finish_entry(now);
    }

    pub fn set_scales_frames_to_fit(
        &self,
        context_id: CompositorContextId,
        scales_frames_to_fit: bool,
        now: MonotonicTime,
    ) {
        let _entered = self.enter();
        let Some(context) = self.context_if_present(context_id) else {
            return;
        };
        if context.borrow().scales_frames_to_fit == scales_frames_to_fit {
            return;
        }
        context.borrow_mut().scales_frames_to_fit = scales_frames_to_fit;
        self.present_current_frame(context_id, now);
        self.finish_entry(now);
    }

    // Asks for the next display tick the context's maximum rate lets through, for its render clock.
    pub fn request_clock_tick(&self, context_id: CompositorContextId, maximum_frames_per_second: f64) {
        let _entered = self.enter();

        let Some(context) = self.context_if_present(context_id) else {
            return;
        };
        if !context
            .borrow_mut()
            .clock_tick_request
            .request(maximum_frames_per_second)
            || !self.context_is_effectively_visible_inner(context_id)
        {
            return;
        }
        let (display_id, refresh_rate) = self.display_of(context_id);
        self.raster.request_vsync(display_id, refresh_rate);
    }

    // A frame the page laid out at the viewport rect.
    pub fn present_frame_of_page(
        &self,
        context_id: CompositorContextId,
        viewport_rect: libgfx_rust::IntRect,
        generation: u64,
        now: MonotonicTime,
    ) {
        let _entered = self.enter();

        let (Some(context), Some(presenting)) = (self.context_if_present(context_id), self.presenting_of(context_id))
        else {
            return;
        };
        Self::queue_frame_of_page(
            &mut context.borrow_mut(),
            &mut presenting.borrow_mut(),
            viewport_rect,
            generation,
        );
        if !self.try_present_frame_during_resize(context_id, now) {
            self.schedule_pending_present_frame(context_id, now);
        }
        self.finish_entry(now);
    }

    pub(crate) fn queue_frame_of_page(
        context: &mut ContextState,
        presenting: &mut ContextPresenting,
        viewport_rect: libgfx_rust::IntRect,
        generation: u64,
    ) {
        context.did_receive_page_frame(viewport_rect);
        presenting.latest_page_generation = generation;
        presenting.queue_present_frame(PendingFrame::within(viewport_rect));
    }

    pub fn presented_store_released(&self, context_id: CompositorContextId, bitmap_id: i32, now: MonotonicTime) {
        let _entered = self.enter();

        let Some(presenting) = self.presenting_of(context_id) else {
            return;
        };
        if !presenting.borrow_mut().release_presented_store(bitmap_id) {
            return;
        }
        self.schedule_pending_present_frame_if_unblocked(context_id, now);
        self.finish_entry(now);
    }

    // Returns false, leaving everything as it was, for scrolling state with numbers no scroll can be calculated with.
    pub fn install_display_list_update(
        &self,
        context_id: CompositorContextId,
        update: PreparedDisplayListInstallation,
        now: MonotonicTime,
    ) -> bool {
        let _entered = self.enter();

        let context = self.context_if_present(context_id).expect("context exists");
        self.finish_document_captures_before_replacing_frame(context_id, now);
        let installed = context.borrow_mut().install_display_list_update(update, now);
        if installed {
            self.tell_context_its_still_canvases(context);
            self.request_layer_plan(context_id);
        }
        self.finish_entry(now);
        installed
    }

    fn update_context<R>(&self, context_id: CompositorContextId, update: impl FnOnce(&mut ContextState) -> R) -> R {
        let _entered = self.enter();

        update(
            &mut self
                .context_if_present(context_id)
                .expect("context exists")
                .borrow_mut(),
        )
    }

    /// Tells the host which fonts, image frames, video sinks, SVG images, clip paths and layer filters the context
    /// draws, now that it took a display list or a visual context tree. The host keeps those for it, and lets go of the
    /// others.
    pub fn keep_only_drawn_resources(&self, context_id: CompositorContextId) {
        let _entered = self.enter();
        self.keep_only_drawn_resources_inner(context_id);
    }

    fn keep_only_drawn_resources_inner(&self, context_id: CompositorContextId) {
        self.update_still_images_drawn_by(context_id);
        self.update_animated_images_in_view_of(context_id);
        let Some(context) = self.context_if_present(context_id) else {
            return;
        };
        let context = context.borrow();
        let display_list = context.display_list();
        let summary = display_list
            .as_ref()
            .map(|display_list| display_list.storage().summary());
        let presenting = self.presenting_of(context_id);
        let previous_list = display_list
            .as_ref()
            .and_then(|list| presenting?.borrow().previous_display_list(list).cloned());
        let previous_summary = previous_list.as_ref().map(|list| list.storage().summary());
        with_drawn_resources(
            summary,
            previous_summary,
            context.image_frame_ids_drawn(),
            &context.clip_path_identities_drawn(),
            &context.layer_filter_cache_keys_drawn(),
            |ids| self.raster.keep_only_drawn_resources(context_id, &ids),
        );
        if let Some(presenting) = presenting {
            presenting.borrow().forget_vector_images_other_than(&union_of_drawn_ids(
                summary.map_or(&[][..], |summary| &summary.vector_image_ids[..]),
                previous_summary.map_or(&[][..], |summary| &summary.vector_image_ids[..]),
            ));
        }
        self.schedule_update_of_unpainted_video_sinks_if_needed();
    }

    // Returns false for a tree that does not fit the installed display list, of which only the scroll state is taken.
    pub fn update_visual_context_tree(
        &self,
        context_id: CompositorContextId,
        visual_context_tree: PreparedVisualContextTree,
        scroll_state_snapshot: ScrollStateSnapshot,
        keyboard_scroll_state: KeyboardScrollState,
        now: MonotonicTime,
    ) -> bool {
        let _entered = self.enter();

        let context = self.context_if_present(context_id).expect("context exists");
        let replaced = context.borrow_mut().update_visual_context_tree(
            visual_context_tree,
            scroll_state_snapshot,
            keyboard_scroll_state,
            now,
        );
        if replaced {
            self.request_layer_plan(context_id);
        }
        self.finish_entry(now);
        replaced
    }

    // Ends the fling of a context that is hidden, whether or not it was visible. Answers whether the context became
    // visible.
    pub fn set_visibility(&self, context_id: CompositorContextId, visibility: ContextVisibility, now: MonotonicTime) {
        let _entered = self.enter();

        let Some(context) = self.context_if_present(context_id) else {
            return;
        };
        if visibility == ContextVisibility::Hidden {
            let event = context.borrow_mut().end_scroll_fling();
            self.dispatch_scroll_fling_step(context_id, context, event, now);
        }
        let visibility_changes = context.borrow().visibility() != visibility;
        let became_visible = visibility_changes && visibility == ContextVisibility::Visible;
        context.borrow_mut().set_visibility(visibility);
        if visibility == ContextVisibility::Visible {
            self.root_context_is_shown(context_id);
        } else if visibility_changes {
            self.root_context_was_hidden(context_id);
        }
        if became_visible {
            self.resume_presentation_after_becoming_visible(context_id, now);
            self.update_animated_images_later();
        }
        self.finish_entry(now);
    }

    pub fn timer_fired(&self, number: u64, now: MonotonicTime) {
        let _entered = self.enter();

        match self.host.timer_of_number(number) {
            Some(Timer::Context(context_id, timer)) => self.context_timer_fired(context_id, timer, now),
            Some(Timer::SynchronizedResizeHold) => self.synchronized_resize_hold_timed_out(),
            Some(Timer::ReleaseContentWindowServerLetGoOf) => self.release_content_window_server_let_go_of(),
            Some(Timer::RemoteLayerAwaitsFrame(remote_layer_id)) => {
                self.remote_layer_awaited_frame_too_long(remote_layer_id);
            }
            Some(Timer::CanvasesComeToRest) => self.canvases_coming_to_rest_timer_fired(now),
            Some(Timer::CheckOfWebGLContexts) => self.check_webgl_contexts(),
            Some(Timer::CanvasFrameIsDueForCapture) => self.capture_due_canvas_frames(now),
            Some(Timer::UnpaintedVideoSinksAreDueForUpdate) => self.unpainted_video_sinks_are_due_for_update(now),
            Some(Timer::StillImagesAreDue) => self.still_images_are_due(),
            Some(Timer::AnimatedImagesAreDue) => self.update_animated_images(now),
            Some(Timer::ScreenshotsMayBeReady | Timer::ScreenshotWaitedLongEnough) => {
                self.check_waiting_screenshots(now);
            }
            Some(Timer::ClientPaintedLongEnough(client, call)) => self.host.client_painted_long_enough(client, call),
            None => {}
        }
        self.finish_entry(now);
    }

    fn context_timer_fired(&self, context_id: CompositorContextId, timer: ContextTimer, now: MonotonicTime) {
        let Some(context) = self.context_if_present(context_id) else {
            return;
        };
        match timer {
            ContextTimer::BackingStoreShrink => {
                if let Some(presenting) = self.presenting_of(context_id) {
                    presenting.borrow_mut().finish_window_resize();
                }
                self.resize_backing_stores_if_needed(context_id, now);
            }
            ContextTimer::SurplusStoreRetirement => self.retire_idle_surplus_backing_stores(context_id),
            ContextTimer::HiddenSurfaceRelease => {
                self.release_surfaces_of_hidden_context(context_id, PurgeableTiles::Keep);
            }
            ContextTimer::HiddenPurgeableTileDrop => {
                self.release_surfaces_of_hidden_context(context_id, PurgeableTiles::Drop);
            }
            ContextTimer::SpareTileEviction => {
                if let Some(presenting) = self.presenting_of(context_id) {
                    let environment = self.environment(
                        context_id,
                        &presenting.borrow(),
                        now,
                        &libcompositing_rust::display_list::replay::NoCompositedContexts,
                    );
                    presenting.borrow_mut().spare_tile_eviction_timer_fired(&environment);
                }
            }
            ContextTimer::TileRasterScratchSurfaceRelease => {
                if let Some(presenting) = self.presenting_of(context_id) {
                    presenting
                        .borrow_mut()
                        .tile_raster_scratch_surface_release_timer_fired();
                }
            }
            _ => {
                if context.borrow_mut().timer_fired(timer, now) {
                    self.request_present_at_presented_viewport_rect(context_id);
                }
            }
        }
    }

    pub(super) fn context_still_nested_in(
        &self,
        containing_context_id: CompositorContextId,
        context_id: Option<CompositorContextId>,
    ) -> Option<&RefCell<ContextState>> {
        let context_id = context_id?;
        let context = self.context_if_present(context_id)?;
        if !self.is_nested_in(containing_context_id, context) {
            return None;
        }
        Some(context)
    }

    // Whether a context nested in the context `context_id` scrolled since the last frame its WebContent presented: the lane
    // of the context's document hands a pointer move to the lane of a same-process iframe, which hit tests it in the iframe.
    pub(super) fn nested_context_scrolled_since_last_frame(&self, context_id: CompositorContextId) -> bool {
        for context in self.contexts.values() {
            if context.borrow().scrolled_since_last_frame() && self.is_nested_in(context_id, context) {
                return true;
            }
        }
        false
    }

    pub(super) fn is_nested_in(
        &self,
        containing_context_id: CompositorContextId,
        context: &RefCell<ContextState>,
    ) -> bool {
        // A walk up the parents that outlasts the number of contexts went around a loop.
        let mut ancestor = Some(context);
        for _ in 0..self.contexts.len() {
            let Some(current_ancestor) = ancestor else { break };
            let Some(parent_context_id) = current_ancestor.borrow().parent_context_id() else {
                return false;
            };
            if parent_context_id == containing_context_id {
                return true;
            }
            ancestor = self.context_if_present(parent_context_id);
        }
        false
    }

    // Hands the context's async scroll updates to its WebContent process as soon as they exist,
    // so a rendering update reads them locally instead of asking for them over a synchronous call.
    pub(super) fn publish_pending_async_scroll_updates(&self, context: &RefCell<ContextState>) {
        context.borrow_mut().publish_pending_async_scroll_updates();
    }

    pub(super) fn request_present(&self, context_id: CompositorContextId, frame: &PendingFrame) {
        self.present_requests.borrow_mut().push(PresentRequest {
            context_id,
            viewport_rect: Some(frame.viewport_rect),
            scheduling: PresentScheduling::OnNextDisplayTick,
        });
    }

    pub(super) fn display_tick_inner(
        &self,
        context_id: CompositorContextId,
        frame_time: MonotonicTime,
        now: MonotonicTime,
        inputs: &DisplayTickInputs,
    ) -> DisplayTickResult {
        let context = self.context_if_present(context_id).expect("context exists");

        let has_active_animation_on_display =
            context.borrow_mut().needs_animation_frames(now) && inputs.context_is_on_tick_display;
        let presents_on_display = inputs.present_is_scheduled_on_tick_display || has_active_animation_on_display;
        let present_with_this_tick = |viewport_rect| {
            self.present_requests.borrow_mut().push(PresentRequest {
                context_id,
                viewport_rect,
                scheduling: PresentScheduling::WithDisplayTickInProgress,
            });
        };
        if presents_on_display {
            if inputs.context_is_on_tick_display {
                let event = context.borrow_mut().take_scroll_fling_step(frame_time);
                self.dispatch_scroll_fling_step(context_id, context, event, frame_time);
            }
            let (_, display_refresh_rate) = self.display_of(context_id);
            let next_refresh_time = frame_time + Duration::from_seconds_f64(1.0 / display_refresh_rate);
            let animation_frame = context.borrow_mut().advance_smooth_scroll_animations(next_refresh_time);
            if animation_frame.is_some() {
                present_with_this_tick(animation_frame);
            }
            let rebound_frame = context.borrow_mut().advance_elastic_overscroll_rebounds(frame_time);
            if rebound_frame.is_some() {
                present_with_this_tick(rebound_frame);
            }
            if context.borrow_mut().advance_scrollbar_fades(frame_time) {
                present_with_this_tick(None);
            }
        }

        // A render clock tick goes to the process's render clock thread, beside what its main thread is doing, with
        // where the compositor has scrolled to for this vsync, which that main thread may not have taken in yet.
        if let Some(interval) = inputs.clock_tick_interval_in_milliseconds {
            context.borrow().post_clock_tick(frame_time, interval);
        }

        if presents_on_display {
            self.publish_pending_async_scroll_updates(context);
            let needs_frame = context.borrow_mut().visual_animations_need_frame(now);
            if needs_frame && context.borrow_mut().advance_visual_animations(frame_time) {
                present_with_this_tick(None);
            }
            if context.borrow_mut().advance_overlay_fades(frame_time) {
                present_with_this_tick(None);
            }
            if context.borrow_mut().compositor_layers_overlay_needs_frame(frame_time) {
                present_with_this_tick(None);
            }
        }
        DisplayTickResult {
            presents_on_display,
            needs_animation_frames: context.borrow_mut().needs_animation_frames(now),
        }
    }

    pub(super) fn context_if_present(&self, context_id: CompositorContextId) -> Option<&RefCell<ContextState>> {
        self.contexts.get(&context_id)
    }

    pub(super) fn contexts_of_client(
        &self,
        client: WebContentClientId,
    ) -> impl Iterator<Item = (CompositorContextId, &RefCell<ContextState>)> {
        self.contexts
            .iter()
            .filter(move |(_, context)| context.borrow().is_owned_by(client))
            .map(|(&context_id, context)| (context_id, context))
    }

    pub(super) fn apply_context_update_result(
        &self,
        context_id: CompositorContextId,
        context: &RefCell<ContextState>,
        result: &ContextUpdateResult,
    ) -> bool {
        if let Some(frame) = result.frame_to_present {
            self.request_present(context_id, &frame);
            self.raster
                .did_receive_input_that_next_frame_shows(self.display_of(context_id).0);
        }
        self.publish_pending_async_scroll_updates(context);
        if result.should_request_rendering_update {
            context.borrow_mut().request_rendering_update();
        }
        result.accepted
    }

    fn enter(&self) -> Entered<'_> {
        Entered::new(&self.is_entered)
    }
}
