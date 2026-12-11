/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! When the frames of the contexts are presented, the frames in flight on the GPU, and whom each is delivered to.

use super::CompositorCore;
use crate::backing_stores::{StorePublication, StoreResizeOutcome};
use crate::context_state::ContextState;
use crate::host::{PendingFrame, PresentScheduling, Timer, WebContentClientId};
use crate::layer_plan::StackPreparationTask;
use crate::presenting::pacing::PacedTickRequest;
use crate::presenting::{ContextPresenting, LayerPlanRequest, NestedContexts, PresentingEnvironment};
use crate::raster_host::{FrameHandOff, RasterHost};
use crate::remote_layers::{RemoteLayer, ResizeNotice};
use crate::surfaces::gpu_composition;
use crate::surfaces::painting_surface::PaintingSurface;
use crate::window_server::{Frame, FrameSublayer};
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::commands::CompositorContextId;
use libcompositing_rust::display_list::replay::{
    CompositedContextUnavailable, CompositedContexts, NoCompositedContexts, ResolvedCompositedContext,
};
use libcompositing_rust::ipc_types::{
    Compositing_ContextVisibility as ContextVisibility,
    Compositing_RenderingOpportunityFrameTime as RenderingOpportunityFrameTime, compositor_presentation_client,
    compositor_web_content_client,
};
use libcompositing_rust::scrolling::wheel_gesture_identity::TouchpadGestureEnd;
use libgfx_rust::{FloatMatrix4x4, FloatRect, IntPoint, IntRect, IntSize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::rc::Rc;

/// How long the renderer of wgpu submits no work before it gives back the memory that frames make again cheaply, and
/// the spare textures.
const RENDERER_IDLE_TIME: Duration = Duration::from_milliseconds(1000);

/// A frame submitted to the GPU, which is delivered once its work is done, or once it is scheduled where the window
/// server waits for it.
pub(crate) struct PendingAsyncPresent {
    token: u64,
    was_cancelled: bool,
    was_delivered: bool,
    delivery: Delivery,
}

// What delivering a frame needs of its pending present.
struct Delivery {
    context_id: CompositorContextId,
    viewport_rect: IntRect,
    damage_rect: IntRect,
    bitmap_id: i32,
    device_pixel_ratio: f64,
    // A frame that started rendering before its context was bound has no published buffer to present to.
    publish_to_presentation: bool,
    shows_in_remote_layer: bool,
    // A frame that changes only what the window server shows by itself.
    keeps_shown_store: bool,
    // A frame the window server shows every layer of by itself, with no store below them.
    shows_no_store: bool,
    // What the window server shows of the frame by itself, which holds its content as it is until it is shown.
    sublayers: Vec<FrameSublayer>,
}

/// What a presentation makes of the frames and the scrolling of the contexts it shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PresentationCapabilities {
    pub synthesizes_scroll_momentum: bool,
    pub scrolls_elastically: bool,
    // Whether a press on a scrollbar track beside the thumb jumps there rather than paging toward it.
    pub scrollbar_track_press_jumps: bool,
    pub scrollbars_always_shown: bool,
    pub reduces_motion: bool,
}

// The frames of the contexts nested in a context, which its replay draws, painted at once where they are behind.
struct ContextsNestedIn<'a> {
    core: &'a CompositorCore,
    parent_context_id: CompositorContextId,
    now: MonotonicTime,
    surfaces: RefCell<HashMap<CompositorContextId, Rc<PaintingSurface>>>,
}

impl NestedContexts for ContextsNestedIn<'_> {
    fn frame_generation_of(&self, child_context_id: CompositorContextId) -> Option<u64> {
        let child_state = self.core.context_if_present(child_context_id)?;
        if child_state.try_borrow().ok()?.parent_context_id() != Some(self.parent_context_id) {
            return None;
        }
        let child_presenting = self.core.presenting_of(child_context_id)?.try_borrow().ok()?;
        Some(child_presenting.frame_generation())
    }
}

impl CompositedContexts for ContextsNestedIn<'_> {
    fn resolve(
        &self,
        child_context_id: u64,
        destination_rect: FloatRect,
        canvas_matrix: &FloatMatrix4x4,
        visible_device_rect: IntRect,
    ) -> Result<Option<ResolvedCompositedContext>, CompositedContextUnavailable> {
        if destination_rect.is_empty() || visible_device_rect.is_empty() {
            return Ok(None);
        }
        let child_context_id = CompositorContextId(child_context_id);
        let child_state = self
            .core
            .context_if_present(child_context_id)
            .ok_or(CompositedContextUnavailable)?;
        let parent = child_state
            .try_borrow()
            .map_err(|_| CompositedContextUnavailable)?
            .parent_context_id();
        if parent != Some(self.parent_context_id) {
            return Err(CompositedContextUnavailable);
        }
        // A context nested in itself, through others, is already being painted.
        let mut child_presenting = self
            .core
            .presenting_of(child_context_id)
            .ok_or(CompositedContextUnavailable)?
            .try_borrow_mut()
            .map_err(|_| CompositedContextUnavailable)?;
        child_presenting.update_composited_raster_transform(destination_rect, canvas_matrix, visible_device_rect);
        child_state
            .try_borrow_mut()
            .map_err(|_| CompositedContextUnavailable)?
            .report_raster_scale_of_embedding(child_presenting.raster_scale());
        if child_presenting.needs_rasterization() {
            let (display_list, frame_inputs) = {
                let mut child_state = child_state.try_borrow_mut().map_err(|_| CompositedContextUnavailable)?;
                let layer_plan = child_state.with_layer_plan_viewport(
                    child_presenting.layer_plan_viewport(),
                    |scene, viewport, offsets| {
                        child_presenting.layer_plan_for_frame(scene, viewport, offsets, LayerPlanRequest::PaintByParent)
                    },
                );
                (
                    child_state.display_list(),
                    child_state.frame_inputs(self.now, layer_plan, child_presenting.viewport_to_frame()),
                )
            };
            let nested_contexts = ContextsNestedIn {
                core: self.core,
                parent_context_id: child_context_id,
                now: self.now,
                surfaces: RefCell::default(),
            };
            let environment = self.core.environment(child_context_id, self.now, &nested_contexts);
            child_presenting.paint_frame_drawn_by_parent(&environment, display_list.as_ref(), frame_inputs);
        }
        let Some((surface, context)) = child_presenting.composited_surface()? else {
            return Ok(None);
        };
        self.surfaces.borrow_mut().insert(child_context_id, surface.clone());
        Ok(Some(context))
    }
}

impl CompositorCore {
    pub(super) fn presenting_of(&self, context_id: CompositorContextId) -> Option<&RefCell<ContextPresenting>> {
        self.presenting.get(&context_id)
    }

    pub(super) fn environment<'a>(
        &'a self,
        context_id: CompositorContextId,
        now: MonotonicTime,
        nested_contexts: &'a dyn NestedContexts,
    ) -> PresentingEnvironment<'a> {
        PresentingEnvironment {
            context_id,
            remote_layer: self
                .remote_layers
                .borrow()
                .layer_of(context_id)
                .map(RemoteLayer::layer_of_context),
            raster: &self.raster,
            host: &self.host,
            now,
            has_gpu: self.has_gpu,
            window_server_may_show_high_dynamic_range: self.window_server_may_show_high_dynamic_range.get(),
            nested_contexts,
        }
    }

    fn nesting_depth_of(&self, context_id: CompositorContextId) -> usize {
        let mut depth = 0;
        let mut current = context_id;
        while depth < self.contexts.len() {
            let Some(parent) = self
                .context_if_present(current)
                .and_then(|context| context.borrow().parent_context_id())
                .filter(|parent| self.context_if_present(*parent).is_some())
            else {
                break;
            };
            depth += 1;
            current = parent;
        }
        depth
    }

    fn context_ids_nested_before_their_parents(&self) -> Vec<CompositorContextId> {
        let mut context_ids: Vec<CompositorContextId> = self.contexts.keys().copied().collect();
        context_ids.sort_by_cached_key(|&context_id| std::cmp::Reverse(self.nesting_depth_of(context_id)));
        context_ids
    }

    fn root_context_id_of(&self, context_id: CompositorContextId) -> CompositorContextId {
        let mut current = context_id;
        for _ in 0..=self.contexts.len() {
            let Some(parent) = self
                .context_if_present(current)
                .and_then(|context| context.borrow().parent_context_id())
            else {
                return current;
            };
            if self.context_if_present(parent).is_none() {
                return current;
            }
            current = parent;
        }
        current
    }

    pub(super) fn context_is_effectively_visible_inner(&self, context_id: CompositorContextId) -> bool {
        self.context_if_present(self.root_context_id_of(context_id))
            .is_some_and(|root| root.borrow().visibility() == ContextVisibility::Visible)
    }

    // The display a context is shown on and its refresh rate: its own, or those of the nearest context it is nested in
    // that knows its display.
    pub(super) fn display_of(&self, context_id: CompositorContextId) -> (Option<u64>, f64) {
        let own_refresh_rate = self
            .presenting_of(context_id)
            .map_or(60.0, |presenting| presenting.borrow().display_refresh_rate);
        let mut current = Some(context_id);
        for _ in 0..=self.contexts.len() {
            let Some(id) = current else { break };
            if let Some(presenting) = self.presenting_of(id) {
                let presenting = presenting.borrow();
                if presenting.display_id.is_some() {
                    return (presenting.display_id, presenting.display_refresh_rate);
                }
            }
            current = self
                .context_if_present(id)
                .and_then(|context| context.borrow().parent_context_id());
        }
        (None, own_refresh_rate)
    }

    fn request_vsync_for(&self, context_id: CompositorContextId) {
        let (display_id, refresh_rate) = self.display_of(context_id);
        self.raster.request_vsync(display_id, refresh_rate);
    }

    /// Schedules the frames and display ticks that the call that is ending asked for.
    pub(super) fn finish_entry(&self, now: MonotonicTime) {
        loop {
            let requests = std::mem::take(&mut *self.present_requests.borrow_mut());
            let display_tick_requests = self.host.take_display_tick_requests();
            if requests.is_empty() && display_tick_requests.is_empty() {
                break;
            }
            for context_id in display_tick_requests {
                if self.presenting_of(context_id).is_some() && self.context_is_effectively_visible_inner(context_id) {
                    self.request_vsync_for(context_id);
                }
            }
            for request in requests {
                let Some(presenting) = self.presenting_of(request.context_id) else {
                    continue;
                };
                let viewport_rect = request
                    .viewport_rect
                    .or_else(|| presenting.borrow().viewport_rect_of_current_frame());
                let Some(viewport_rect) = viewport_rect else {
                    continue;
                };
                let frame = PendingFrame::within(viewport_rect);
                match request.scheduling {
                    PresentScheduling::OnNextDisplayTick => self.schedule_present_frame(request.context_id, frame, now),
                    PresentScheduling::WithDisplayTickInProgress => presenting.borrow_mut().queue_present_frame(frame),
                }
            }
        }
        if let Some(composition) = gpu_composition::main_composition()
            && composition.needs_idle_release()
        {
            self.host.schedule(Timer::RendererIdle, RENDERER_IDLE_TIME);
        }
    }

    pub(super) fn schedule_present_frame(
        &self,
        context_id: CompositorContextId,
        frame: PendingFrame,
        now: MonotonicTime,
    ) {
        let Some(presenting) = self.presenting_of(context_id) else {
            return;
        };
        presenting.borrow_mut().queue_present_frame(frame);
        self.schedule_pending_present_frame(context_id, now);
    }

    /// Schedules a frame that repaints its store in full, and that is presented even where it shows nothing new.
    fn schedule_present_frame_in_full(
        &self,
        context_id: CompositorContextId,
        viewport_rect: IntRect,
        now: MonotonicTime,
    ) {
        let Some(presenting) = self.presenting_of(context_id) else {
            return;
        };
        presenting.borrow_mut().present_next_frame_in_full();
        self.schedule_present_frame(context_id, PendingFrame::within(viewport_rect), now);
    }

    pub(super) fn present_current_frame(&self, context_id: CompositorContextId, now: MonotonicTime) {
        let Some(presenting) = self.presenting_of(context_id) else {
            return;
        };
        let frame_rect = presenting.borrow().frame_rect_to_repaint();
        if let Some(frame_rect) = frame_rect {
            self.schedule_present_frame_in_full(context_id, frame_rect, now);
        }
    }

    fn present_changes_to_current_frame(&self, context_id: CompositorContextId, now: MonotonicTime) {
        let Some(presenting) = self.presenting_of(context_id) else {
            return;
        };
        let frame_rect = presenting.borrow().frame_rect_to_repaint();
        if let Some(frame_rect) = frame_rect {
            self.schedule_present_frame(context_id, PendingFrame::within(frame_rect), now);
        }
    }

    pub(super) fn schedule_pending_present_frame(&self, context_id: CompositorContextId, now: MonotonicTime) {
        let Some(presenting) = self.presenting_of(context_id) else {
            return;
        };
        if !presenting.borrow().presents_to_client {
            // A nested context is presented through its containing context, but its own async animations still need a
            // vsync source. The containing frame may already be up to date (and therefore not schedule a new present),
            // so explicitly keep the effective display's scheduler ticking while a nested animation is active.
            if let Some(parent) = self
                .context_if_present(context_id)
                .and_then(|context| context.borrow().parent_context_id())
            {
                self.present_changes_to_current_frame(parent, now);
            }
            self.schedule_animation_frames_if_needed(context_id, now);
            return;
        }
        if !self.context_is_effectively_visible_inner(context_id)
            || presenting.borrow().is_waiting_for_stack_preparation()
        {
            return;
        }
        let mut presenting = presenting.borrow_mut();
        presenting.mark_pending_present_frame_scheduled();
        // NB: A context presented to a client asks for the ticks of its own display, which is the one it knows.
        self.raster
            .request_vsync(presenting.display_id, presenting.display_refresh_rate);
    }

    fn schedule_animation_frames_if_needed(&self, context_id: CompositorContextId, now: MonotonicTime) {
        let Some(context) = self.context_if_present(context_id) else {
            return;
        };
        let needs_animation_frames = context.borrow_mut().needs_animation_frames(now);
        if needs_animation_frames && self.context_is_effectively_visible_inner(context_id) {
            self.request_vsync_for(context_id);
        }
    }

    pub(super) fn schedule_pending_present_frame_if_unblocked(
        &self,
        context_id: CompositorContextId,
        now: MonotonicTime,
    ) {
        let Some(presenting) = self.presenting_of(context_id) else {
            return;
        };
        if !presenting.borrow().can_schedule_pending_present_frame_if_unblocked() {
            return;
        }
        if self.try_present_frame_during_resize(context_id, now) {
            return;
        }
        self.schedule_pending_present_frame(context_id, now);
    }

    pub fn stack_preparation_completed(
        &self,
        client: WebContentClientId,
        context_id: CompositorContextId,
        now: MonotonicTime,
    ) {
        let _entered = self.enter();
        if !self
            .context_if_present(context_id)
            .is_some_and(|context| context.borrow().is_owned_by(client))
        {
            return;
        }
        let Some(presenting) = self.presenting_of(context_id) else {
            return;
        };
        if !presenting.borrow_mut().queue_frame_for_ready_stack_preparation()
            || !self.context_is_effectively_visible_inner(context_id)
        {
            return;
        }
        self.add_backing_store_for_pending_frame_if_needed(context_id);
        let pending_frame = presenting.borrow_mut().take_pending_present_frame_if_unblocked();
        if let Some(pending_frame) = pending_frame {
            self.present_frame(context_id, pending_frame, now);
        }
        self.finish_entry(now);
    }

    pub(super) fn try_present_frame_during_resize(&self, context_id: CompositorContextId, now: MonotonicTime) -> bool {
        let Some(presenting) = self.presenting_of(context_id) else {
            return false;
        };
        {
            let presenting = presenting.borrow();
            if !presenting.window_resize_in_progress() || !presenting.presents_to_client {
                return false;
            }
        }
        if !self.context_is_effectively_visible_inner(context_id) {
            return false;
        }
        let pending_frame = presenting.borrow_mut().take_pending_present_frame_if_unblocked();
        let Some(pending_frame) = pending_frame else {
            return false;
        };
        // Rasterize resize frames as soon as a backing store is available, so the previous size does not remain
        // visible for another display tick. Preparing the frame owns requeuing any blocked frame.
        self.present_frame(context_id, pending_frame, now);
        // The display tick does more than present frames, such as updating the video sinks that are painted.
        self.request_vsync_for(context_id);
        true
    }

    /// Presents the frame that a remote layer awaits from the context it started to show without waiting for a display
    /// tick, so that the layer shows the frame of another tab no longer than it takes to present this one.
    pub(super) fn present_frame_awaited_by_remote_layer_at_once(
        &self,
        context_id: CompositorContextId,
        now: MonotonicTime,
    ) {
        let remote_layer_awaits_frame = self
            .remote_layers
            .borrow()
            .layer_showing(context_id)
            .is_some_and(|remote_layer| !remote_layer.shows_frame_of_shown_context());
        if !remote_layer_awaits_frame || !self.context_is_effectively_visible_inner(context_id) {
            return;
        }
        let Some(presenting) = self.presenting_of(context_id) else {
            return;
        };
        self.add_backing_store_for_pending_frame_if_needed(context_id);
        let pending_frame = presenting.borrow_mut().take_pending_present_frame_if_unblocked();
        let Some(pending_frame) = pending_frame else {
            return;
        };
        self.present_frame(context_id, pending_frame, now);
        // The display tick does more than present frames, such as updating the video sinks that are painted.
        self.request_vsync_for(context_id);
    }

    pub(super) fn request_layer_plan(&self, context_id: CompositorContextId) {
        let (Some(context), Some(presenting)) = (self.context_if_present(context_id), self.presenting_of(context_id))
        else {
            return;
        };
        let mut presenting = presenting.borrow_mut();
        let mut context = context.borrow_mut();
        if !presenting.presents_to_client && context.parent_context_id().is_none() {
            return;
        }
        let client = context.web_content_client_id();
        context.with_layer_plan_viewport(presenting.layer_plan_viewport(), |scene, viewport, offsets| {
            presenting.request_layer_plan(scene, viewport, offsets, &|task| {
                self.submit_stack_work(client, context_id, task);
            });
        });
    }

    fn submit_stack_work(&self, client: WebContentClientId, context: CompositorContextId, task: StackPreparationTask) {
        let host = self.client_work_queue_host.clone();
        self.client_work_queues.submit_detached(client, move || {
            if task() {
                host.stack_preparation_completed(client, context);
            }
        });
    }

    pub(super) fn present_frame(
        &self,
        context_id: CompositorContextId,
        pending_frame: PendingFrame,
        now: MonotonicTime,
    ) {
        let Some(context) = self.context_if_present(context_id) else {
            return;
        };
        let Some(presenting) = self.presenting_of(context_id) else {
            return;
        };
        let mut presenting = presenting.borrow_mut();
        let (display_list, frame_inputs, bound_presentation, client) = {
            let mut context = context.borrow_mut();
            let client = context.web_content_client_id();
            let layer_plan =
                context.with_layer_plan_viewport(presenting.layer_plan_viewport(), |scene, viewport, offsets| {
                    presenting.layer_plan_for_frame(
                        scene,
                        viewport,
                        offsets,
                        LayerPlanRequest::Present(&|task| {
                            self.submit_stack_work(client, context_id, task);
                        }),
                    )
                });
            (
                context.display_list(),
                context.frame_inputs(now, layer_plan, presenting.viewport_to_frame()),
                context.bound_presentation(),
                client,
            )
        };
        let nested_contexts = ContextsNestedIn {
            core: self,
            parent_context_id: context_id,
            now,
            surfaces: RefCell::default(),
        };
        let environment = self.environment(context_id, now, &nested_contexts);
        let held_previous_list = display_list
            .as_ref()
            .is_some_and(|list| presenting.previous_display_list(list).is_some());
        let prepared_frame = presenting.prepare_frame(
            &environment,
            pending_frame,
            display_list.as_ref(),
            frame_inputs,
            &|task| self.submit_stack_work(client, context_id, task),
        );
        if let Some(presentation_id) = bound_presentation
            && let Some(layers) = presenting.take_description_of_layers_to_publish(now)
        {
            self.host.post_to_presentation(
                presentation_id,
                compositor_presentation_client::messages::DidUpdateCompositorLayers { context_id, layers },
            );
        }
        // If the frame was not painted, as while the stores are not valid, the overlay is still that of an earlier
        // frame, which can need frames until a time that is past.
        let layer_overlay_needs_frames_until = presenting
            .layer_overlay_needs_frames_until()
            .filter(|&until| until > now);
        context
            .borrow_mut()
            .set_compositor_layers_overlay_needs_frames_until(layer_overlay_needs_frames_until);
        if layer_overlay_needs_frames_until.is_some() {
            self.host.request_display_ticks(context_id);
        }
        let switched_lists = held_previous_list
            && display_list
                .as_ref()
                .is_some_and(|list| presenting.previous_display_list(list).is_none());
        let Some(prepared_frame) = prepared_frame else {
            drop(presenting);
            if switched_lists {
                self.keep_only_drawn_resources_inner(context_id, true);
            }
            return;
        };

        // A frame without a store still waits for what was drawn into the surfaces that the window server shows above
        // the store, such as a canvas that presented.
        let shows_in_remote_layer = presenting.store_publication() == StorePublication::ShownInRemoteLayer;
        let token = self.raster.submit_frame(
            context_id,
            prepared_frame.rendered_surface.as_ref(),
            shows_in_remote_layer,
        );
        self.async_presents.borrow_mut().push(PendingAsyncPresent {
            token,
            was_cancelled: false,
            was_delivered: false,
            delivery: Delivery {
                context_id,
                viewport_rect: pending_frame.viewport_rect,
                damage_rect: prepared_frame.damage_rect,
                bitmap_id: prepared_frame.bitmap_id,
                device_pixel_ratio: prepared_frame.device_pixel_ratio,
                publish_to_presentation: !shows_in_remote_layer && bound_presentation.is_some(),
                shows_in_remote_layer,
                keeps_shown_store: prepared_frame.rendered_surface.is_none(),
                shows_no_store: prepared_frame.window_server_shows_every_layer,
                sublayers: prepared_frame.sublayers,
            },
        });
        presenting.did_submit_prepared_frame(pending_frame.viewport_rect);
        // Handing the frame to the client before its GPU work finishes keeps it ahead of the window server's deadline for
        // the next refresh. A client that reads frames from CPU memory does not wait for that work, so it gets each frame
        // once it is done.
        let hands_off_early = presenting.presents_to_client
            && self.has_gpu
            && !presenting.presents_from_cpu_memory
            && self.frame_hand_off(context_id) == FrameHandOff::OnceGpuWorkIsScheduled;
        drop(presenting);
        if switched_lists {
            self.keep_only_drawn_resources_inner(context_id, true);
        }
        if hands_off_early {
            self.raster.hand_off_once_gpu_work_is_scheduled(token);
        }
    }

    fn take_delivery(&self, present: &mut PendingAsyncPresent) -> Option<Delivery> {
        if present.was_cancelled
            && present.delivery.keeps_shown_store
            && !present.was_delivered
            && let Some(presenting) = self.presenting_of(present.delivery.context_id)
        {
            presenting.borrow_mut().did_deliver_frame_without_store();
        }
        if present.was_cancelled || std::mem::replace(&mut present.was_delivered, true) {
            return None;
        }
        Some(Delivery {
            sublayers: std::mem::take(&mut present.delivery.sublayers),
            ..present.delivery
        })
    }

    pub fn gpu_work_finished(&self, token: u64, now: MonotonicTime) {
        let _entered = self.enter();

        let present = {
            let mut presents = self.async_presents.borrow_mut();
            let index = presents.iter().position(|present| present.token == token);
            index.map(|index| presents.remove(index))
        };
        if let Some(mut present) = present
            && let Some(delivery) = self.take_delivery(&mut present)
        {
            self.deliver_rendered_frame(delivery, now);
        }
        self.finish_entry(now);
    }

    pub fn frame_ready_for_hand_off(&self, token: u64, now: MonotonicTime) {
        let _entered = self.enter();

        let delivery = self
            .async_presents
            .borrow_mut()
            .iter_mut()
            .find(|present| present.token == token)
            .and_then(|present| self.take_delivery(present));
        if let Some(delivery) = delivery {
            self.deliver_rendered_frame(delivery, now);
        }
        self.finish_entry(now);
    }

    fn deliver_rendered_frame(&self, mut delivery: Delivery, now: MonotonicTime) {
        let context_id = delivery.context_id;
        let (Some(context), Some(presenting)) = (self.context_if_present(context_id), self.presenting_of(context_id))
        else {
            return;
        };
        let viewport_size = IntSize {
            width: delivery.viewport_rect.width,
            height: delivery.viewport_rect.height,
        };
        let presents_to_client = {
            let mut presenting = presenting.borrow_mut();
            if delivery.keeps_shown_store {
                presenting.did_deliver_frame_without_store();
            } else {
                presenting.did_finish_gpu_present(delivery.bitmap_id, viewport_size);
            }
            presenting.presents_to_client
        };
        let (bound_presentation, page_id) = {
            let context = context.borrow();
            (context.bound_presentation(), context.page_id())
        };
        let presentation = if delivery.publish_to_presentation {
            bound_presentation
        } else {
            None
        };
        let damage_rect = delivery.damage_rect;
        let log_presented_frame = || {
            if let Some(page_id) = page_id {
                self.raster.log_presented_frame(page_id, damage_rect);
            }
        };
        if delivery.shows_in_remote_layer {
            log_presented_frame();
            self.show_frame_in_remote_layer(&mut delivery, viewport_size, now);
        } else if presents_to_client && presentation.is_none() {
            // Nobody shows the frame, so it is released on another turn, as a presentation would release it.
            self.raster.release_store_later(context_id, delivery.bitmap_id);
        } else if presents_to_client && let Some(presentation) = presentation {
            log_presented_frame();
            self.host.post_to_presentation(
                presentation,
                compositor_presentation_client::messages::DidPresentFrame {
                    context_id,
                    content_rect: delivery.viewport_rect,
                    damage_rect: delivery.damage_rect,
                    bitmap_id: delivery.bitmap_id,
                    device_pixel_ratio: delivery.device_pixel_ratio,
                },
            );
        }
        self.resize_backing_stores_if_needed(context_id, now);
        self.schedule_pending_present_frame_if_unblocked(context_id, now);
    }

    fn show_frame_in_remote_layer(&self, delivery: &mut Delivery, viewport_size: IntSize, now: MonotonicTime) {
        let context_id = delivery.context_id;
        let shown_in = self
            .remote_layers
            .borrow()
            .layer_showing(context_id)
            .map(|remote_layer| {
                (
                    remote_layer.layer_of_context(),
                    remote_layer.presentation(),
                    remote_layer.fit_within(),
                    remote_layer.shows_frame_of_shown_context(),
                )
            });
        let Some((remote_layer, presentation, fit_within, layer_shows_frame_of_context)) = shown_in else {
            // The layer that the context belongs to shows another one. The context keeps what it rendered, and presents
            // it once the layer shows it.
            if self.remote_layers.borrow().layer_of(context_id).is_none() {
                self.context_left_remote_layer(context_id, now);
            }
            return;
        };
        let presenting = self.presenting_of(context_id);
        let laid_out_by_page = presenting
            .as_ref()
            .is_some_and(|presenting| presenting.borrow().size_laid_out_by_page == viewport_size);
        let latest_rendered_store = || {
            presenting.as_ref().and_then(|presenting| {
                presenting
                    .borrow()
                    .window_server_surface_of_latest_rendered_store()
                    .cloned()
            })
        };
        let store = if !delivery.keeps_shown_store {
            Some(
                latest_rendered_store()
                    .expect("a frame shown in a remote layer was rendered into a store the window server shows"),
            )
        } else if layer_shows_frame_of_context || delivery.shows_no_store {
            None
        } else if let Some(store) = latest_rendered_store() {
            // The store that the layer shows is of the context it showed before, so the frame brings the one it left as
            // it was.
            Some(store)
        } else {
            // No store holds what the frame left as it was, so the frame is painted again into a new one.
            if let Some(presenting) = presenting {
                presenting.borrow_mut().invalidate_backing_stores();
            }
            self.resize_backing_stores_if_needed(context_id, now);
            return;
        };
        let frame = Frame {
            store: store.map(|store| store.lease()),
            shows_no_store: delivery.shows_no_store,
            painted_size: viewport_size,
            device_pixel_ratio: delivery.device_pixel_ratio,
            fit_within,
            sublayers: std::mem::take(&mut delivery.sublayers),
        };
        if !remote_layer.layer.show_frame(frame) {
            let _ = writeln!(
                std::io::stderr(),
                "Compositor: A remote layer failed to show a frame, which its presentation shows again"
            );
            self.remote_layers
                .borrow_mut()
                .remove_context_from_its_layer(context_id);
            self.context_left_remote_layer(context_id, now);
            return;
        }
        let held = self
            .remote_layers
            .borrow_mut()
            .did_show_frame(context_id, viewport_size, laid_out_by_page);
        self.tell_of_held_synchronized_resize_frames(held);
        self.release_content_window_server_let_go_of();
        self.host.post_to_presentation(
            presentation,
            compositor_presentation_client::messages::DidPresentFrameInRemoteLayer {
                context_id,
                content_rect: delivery.viewport_rect,
                damage_rect: delivery.damage_rect,
                device_pixel_ratio: delivery.device_pixel_ratio,
            },
        );
    }

    pub(super) fn tell_of_held_synchronized_resize_frames(&self, held: Vec<ResizeNotice>) {
        for notice in held {
            self.host.post_to_presentation(
                notice.presentation,
                compositor_presentation_client::messages::DidHoldSynchronizedResizeFrame {
                    remote_layer_id: notice.remote_layer_id,
                    token: notice.token,
                },
            );
        }
    }

    pub(super) fn frame_hand_off(&self, context_id: CompositorContextId) -> FrameHandOff {
        match self.remote_layers.borrow().layer_of(context_id) {
            Some(remote_layer) => remote_layer.layer_of_context().window_server.frame_hand_off(),
            None => RasterHost::frame_hand_off_through_presentation(),
        }
    }

    // The frames were drawn into stores of the way the context was shown before, so they are released without being
    // shown.
    fn stop_delivering_in_flight_frames_to_their_viewer(&self, context_id: CompositorContextId) {
        for present in self.async_presents.borrow_mut().iter_mut() {
            if present.delivery.context_id == context_id {
                present.delivery.publish_to_presentation = false;
                present.delivery.shows_in_remote_layer = false;
            }
        }
    }

    pub(super) fn cancel_pending_async_presents_for_context(&self, context_id: CompositorContextId) {
        for present in self.async_presents.borrow_mut().iter_mut() {
            if present.delivery.context_id == context_id {
                present.was_cancelled = true;
            }
        }
    }

    /// The presentation of the context shows its frames from now on, from stores it shares with it.
    pub(super) fn context_left_remote_layer(&self, context_id: CompositorContextId, now: MonotonicTime) {
        let Some(presenting) = self.presenting_of(context_id) else {
            return;
        };
        presenting.borrow_mut().belongs_to_remote_layer = false;
        self.stop_delivering_in_flight_frames_to_their_viewer(context_id);
        presenting.borrow_mut().invalidate_backing_stores();
        self.resize_backing_stores_if_needed(context_id, now);
        self.schedule_pending_present_frame_if_unblocked(context_id, now);
    }

    /// The context renders its frames for the window server of the layer from now on, whether the layer shows it or
    /// another of its contexts.
    pub(super) fn context_joined_remote_layer(&self, context_id: CompositorContextId, now: MonotonicTime) {
        let Some(presenting) = self.presenting_of(context_id) else {
            return;
        };
        presenting.borrow_mut().belongs_to_remote_layer = true;
        self.stop_delivering_in_flight_frames_to_their_viewer(context_id);
        // The presentation no longer shows the stores it was given, so none of them is waiting to be released by it.
        if let Some(presenting) = self.presenting_of(context_id) {
            presenting.borrow_mut().release_all_presented_stores();
        }
        presenting.borrow_mut().invalidate_backing_stores();
        self.resize_backing_stores_if_needed(context_id, now);
        self.schedule_pending_present_frame_if_unblocked(context_id, now);
    }

    pub(super) fn resize_backing_stores_if_needed(
        &self,
        context_id: CompositorContextId,
        now: MonotonicTime,
    ) -> StoreResizeOutcome {
        let (Some(context), Some(presenting)) = (self.context_if_present(context_id), self.presenting_of(context_id))
        else {
            return StoreResizeOutcome::Unchanged;
        };
        // A hidden context renders nothing into its stores, so they are fitted to it once it is shown again.
        if presenting.borrow().stores_are_retired_while_hidden() {
            return StoreResizeOutcome::Unchanged;
        }
        let (bound_presentation, display_list) = {
            let context = context.borrow();
            (context.bound_presentation(), context.display_list())
        };
        let held_previous_list = display_list
            .as_ref()
            .is_some_and(|list| presenting.borrow().previous_display_list(list).is_some());
        let publication = if presenting.borrow().belongs_to_remote_layer {
            StorePublication::ShownInRemoteLayer
        } else if bound_presentation.is_some() {
            StorePublication::Published
        } else {
            StorePublication::Unpublished
        };
        let gpu_sharing_allowed = !presenting.borrow().presents_from_cpu_memory;
        let environment = self.environment(context_id, now, &NoCompositedContexts);
        let outcome = presenting.borrow_mut().resize_backing_stores_if_needed(
            &environment,
            publication,
            gpu_sharing_allowed,
            bound_presentation.map(|presentation| presentation.0),
        );
        if outcome != StoreResizeOutcome::Unchanged && held_previous_list {
            self.keep_only_drawn_resources_inner(context_id, true);
        }
        match outcome {
            StoreResizeOutcome::Unchanged | StoreResizeOutcome::ReallocatedOffscreen => {}
            StoreResizeOutcome::ReallocatedForViewer => self.present_current_frame(context_id, now),
            StoreResizeOutcome::Failed => {
                self.remote_layers
                    .borrow_mut()
                    .remove_context_from_its_layer(context_id);
                self.context_left_remote_layer(context_id, now);
            }
        }
        outcome
    }

    pub(super) fn add_backing_store_for_pending_frame_if_needed(&self, context_id: CompositorContextId) {
        let (Some(context), Some(presenting)) = (self.context_if_present(context_id), self.presenting_of(context_id))
        else {
            return;
        };
        let (bound_presentation, display_list) = {
            let context = context.borrow();
            (context.bound_presentation(), context.display_list())
        };
        let mut presenting = presenting.borrow_mut();
        if bound_presentation.is_none() && !presenting.belongs_to_remote_layer {
            return;
        }
        if !presenting.wants_backing_store_for_pending_frame(display_list.as_ref()) {
            return;
        }
        let publishing_presentation = bound_presentation
            .filter(|_| presenting.store_publication() == StorePublication::Published)
            .map(|presentation| presentation.0);
        if presenting.add_store_if_window_server_still_reads_every_released_store(
            &self.raster,
            context_id,
            publishing_presentation,
        ) {
            presenting.schedule_surplus_store_retirement(context_id, &self.host);
        }
    }

    pub(super) fn retire_idle_surplus_backing_stores(&self, context_id: CompositorContextId) {
        let (Some(context), Some(presenting)) = (self.context_if_present(context_id), self.presenting_of(context_id))
        else {
            return;
        };
        let bound_presentation = context.borrow().bound_presentation();
        let mut presenting = presenting.borrow_mut();
        presenting.surplus_store_retirement_fired();
        let publishing_presentation = bound_presentation
            .filter(|_| presenting.store_publication() == StorePublication::Published)
            .map(|presentation| presentation.0);
        if presenting.retire_idle_surplus_stores(&self.raster, context_id, publishing_presentation) {
            presenting.schedule_surplus_store_retirement(context_id, &self.host);
        }
    }

    pub(super) fn retire_backing_stores_of_hidden_context(&self, context_id: CompositorContextId) {
        let (Some(context), Some(presenting)) = (self.context_if_present(context_id), self.presenting_of(context_id))
        else {
            return;
        };
        if context.borrow().visibility() == ContextVisibility::Visible {
            return;
        }
        let bound_presentation = context.borrow().bound_presentation();
        let mut presenting = presenting.borrow_mut();
        if !presenting.presents_to_client {
            return;
        }
        presenting.start_retiring_stores_while_hidden();
        let publishing_presentation = bound_presentation
            .filter(|_| presenting.store_publication() == StorePublication::Published)
            .map(|presentation| presentation.0);
        if presenting.retire_stores_of_hidden_context(&self.raster, context_id, publishing_presentation) {
            presenting.retry_hidden_store_retirement(context_id, &self.host);
        }
    }

    pub(super) fn retire_every_backing_store_of_hidden_context(&self, context_id: CompositorContextId) {
        let (Some(context), Some(presenting)) = (self.context_if_present(context_id), self.presenting_of(context_id))
        else {
            return;
        };
        if context.borrow().visibility() == ContextVisibility::Visible {
            return;
        }
        let bound_presentation = context.borrow().bound_presentation();
        let mut presenting = presenting.borrow_mut();
        if !presenting.presents_to_client {
            return;
        }
        // The stores are allocated anew once the context is shown, as stores retired while it was hidden are.
        presenting.start_retiring_stores_while_hidden();
        let publishing_presentation = bound_presentation
            .filter(|_| presenting.store_publication() == StorePublication::Published)
            .map(|presentation| presentation.0);
        if !presenting.retire_every_store_of_hidden_context(&self.raster, context_id, publishing_presentation) {
            presenting.retry_hidden_last_store_retirement(context_id, &self.host);
        }
    }

    /// Drops the tiles of a hidden context and of the contexts nested in it, and the textures of the images they draw.
    /// Their frames make both again once the context is shown.
    pub(super) fn drop_tiles_and_images_of_hidden_context(&self, context_id: CompositorContextId) {
        let (Some(context), Some(presenting)) = (self.context_if_present(context_id), self.presenting_of(context_id))
        else {
            return;
        };
        if context.borrow().visibility() == ContextVisibility::Visible || !presenting.borrow().presents_to_client {
            return;
        }
        // A remote layer that shows the context shows its layers from the surfaces of the tiles, with no store that
        // holds the frame, so the tiles stay for as long as the layer shows them. A layer that shows another of its
        // contexts holds nothing of this one. Once it shows this one again, it keeps the frame of the other until this
        // one has rastered its tiles anew.
        let window_server_shows_tiles = presenting.borrow().window_server_shows_layers_of_latest_frame()
            && self.remote_layers.borrow().layer_showing(context_id).is_some();
        for (id, hidden_context) in &self.contexts {
            if *id != context_id && !self.is_nested_in(context_id, hidden_context) {
                continue;
            }
            self.raster.forget_images_of_image_frames(*id);
            if !window_server_shows_tiles && let Some(presenting) = self.presenting_of(*id) {
                presenting.borrow_mut().drop_tiles_while_hidden();
            }
        }
        // Skia keeps the surfaces of the tiles for the surfaces made next, and only lets go of them after a flush.
        self.raster.purge_unused_gpu_resources_once_idle();
    }

    /// A hidden context kept its tiles for as long as the layer showed them, so it drops them once it has stayed hidden
    /// for as long again as a context is before it drops its tiles.
    pub(super) fn remote_layer_stopped_showing_context(&self, context_id: CompositorContextId) {
        let (Some(context), Some(presenting)) = (self.context_if_present(context_id), self.presenting_of(context_id))
        else {
            return;
        };
        if context.borrow().visibility() == ContextVisibility::Hidden {
            presenting.borrow().schedule_hidden_tile_drop(context_id, &self.host);
        }
    }

    /// Gives a context that is shown again the stores it retired while it was hidden, before it presents.
    pub(super) fn restore_backing_stores_retired_while_hidden(
        &self,
        context_id: CompositorContextId,
        now: MonotonicTime,
    ) {
        let (Some(context), Some(presenting)) = (self.context_if_present(context_id), self.presenting_of(context_id))
        else {
            return;
        };
        if !presenting.borrow_mut().stop_retiring_stores_as_shown() {
            return;
        }
        // Stores that no longer fit the context, as its viewport or how it is shown changed while it was hidden, are
        // allocated anew.
        if self.resize_backing_stores_if_needed(context_id, now) != StoreResizeOutcome::Unchanged {
            return;
        }
        let bound_presentation = context.borrow().bound_presentation();
        let publishing_presentation = bound_presentation
            .filter(|_| presenting.borrow().store_publication() == StorePublication::Published)
            .map(|presentation| presentation.0);
        if presenting.borrow_mut().restore_stores_retired_while_hidden(
            &self.raster,
            context_id,
            publishing_presentation,
        ) {
            return;
        }
        presenting.borrow_mut().invalidate_backing_stores();
        self.resize_backing_stores_if_needed(context_id, now);
    }

    // A context scrolls elastically, takes presses on scrollbar tracks, and ends touchpad gestures as the presentation of
    // its root context does. A platform that reports the momentum of a flick reports when the fingers lift for it.
    pub(super) fn update_scroll_capabilities(&self, now: MonotonicTime) {
        for (&context_id, context) in &self.contexts {
            let root = self.root_context_id_of(context_id);
            let capabilities = self
                .context_if_present(root)
                .and_then(|root| root.borrow().bound_presentation())
                .and_then(|presentation| self.presentations.borrow().get(&presentation).copied());
            let mut scroll_capabilities = crate::context_state::ScrollCapabilities {
                scrollbars_always_shown: self.scrollbars_always_shown,
                ..Default::default()
            };
            if let Some(capabilities) = capabilities {
                scroll_capabilities.synthesizes_scroll_momentum = capabilities.synthesizes_scroll_momentum;
                scroll_capabilities.scrolls_elastically = capabilities.scrolls_elastically;
                scroll_capabilities.scrollbar_track_press_jumps = capabilities.scrollbar_track_press_jumps;
                scroll_capabilities.scrollbars_always_shown |= capabilities.scrollbars_always_shown;
                scroll_capabilities.user_scrolls_jump = capabilities.reduces_motion;
                scroll_capabilities.touchpad_gesture_end = if capabilities.synthesizes_scroll_momentum {
                    TouchpadGestureEnd::AfterIdleDelay
                } else {
                    TouchpadGestureEnd::WhenFingersLift
                };
            }
            let visibility_changed = context.borrow_mut().set_scroll_capabilities(&scroll_capabilities, now);
            if visibility_changed {
                self.request_present_at_presented_viewport_rect(context_id);
            }
        }
    }

    pub(super) fn unbind_presentation_inner(&self, context_id: CompositorContextId, now: MonotonicTime) {
        let Some(context) = self.context_if_present(context_id) else {
            return;
        };
        if context.borrow().bound_presentation().is_none() {
            return;
        }
        context.borrow_mut().set_bound_presentation(None);
        for present in self.async_presents.borrow_mut().iter_mut() {
            if present.delivery.context_id == context_id {
                present.delivery.publish_to_presentation = false;
            }
        }
        // Nobody is left to release the buffers the presentation was showing.
        if let Some(presenting) = self.presenting_of(context_id) {
            presenting.borrow_mut().release_all_presented_stores();
        }
        self.update_scroll_capabilities(now);
        if let Some(presenting) = self.presenting_of(context_id) {
            presenting.borrow_mut().invalidate_backing_stores();
        }
        self.resize_backing_stores_if_needed(context_id, now);
        self.schedule_pending_present_frame_if_unblocked(context_id, now);
    }

    /// Asks for the display ticks that the context and the contexts nested in it wait for, on the display each is shown
    /// on now: their animations, render clocks and rendering opportunities, which a tick of a display they left, or one
    /// they missed while hidden, never delivers.
    pub(super) fn resume_display_ticks_of_contexts_nested_in(
        &self,
        context_id: CompositorContextId,
        now: MonotonicTime,
    ) {
        let context_ids: Vec<CompositorContextId> = self
            .contexts
            .iter()
            .filter(|(id, context)| **id == context_id || self.is_nested_in(context_id, context))
            .map(|(id, _)| *id)
            .collect();
        for id in context_ids {
            self.schedule_animation_frames_if_needed(id, now);
            let wants_ticks = self.presenting_of(id).is_some_and(|presenting| {
                let presenting = presenting.borrow();
                presenting.rendering_opportunity_request.is_requested()
                    || presenting.clock_tick_request.is_requested()
                    || presenting.worker_display_tick_request.is_requested()
            });
            if wants_ticks && self.context_is_effectively_visible_inner(id) {
                self.request_vsync_for(id);
            }
        }
    }

    pub(super) fn resume_presentation_after_becoming_visible(
        &self,
        root_context_id: CompositorContextId,
        now: MonotonicTime,
    ) {
        self.resume_display_ticks_of_contexts_nested_in(root_context_id, now);
        let frame_rect = self
            .presenting_of(root_context_id)
            .and_then(|presenting| presenting.borrow().frame_rect_to_repaint());
        if let Some(frame_rect) = frame_rect {
            self.schedule_present_frame_in_full(root_context_id, frame_rect, now);
        }
        self.present_frame_awaited_by_remote_layer_at_once(root_context_id, now);
    }

    pub(super) fn set_parent_context_inner(
        &self,
        context_id: CompositorContextId,
        mut parent_context_id: Option<CompositorContextId>,
        now: MonotonicTime,
    ) {
        let Some(context) = self.context_if_present(context_id) else {
            return;
        };
        if let Some(parent) = parent_context_id {
            assert!(!context.borrow().presents_to_client());
            assert_ne!(parent, context_id);
            // The parent's context belongs to the process hosting the parent, which can destroy it before this
            // context's process hears that the parent is gone. The context is left without a parent then, as destroying
            // the parent would have left it.
            match self.context_if_present(parent) {
                None => parent_context_id = None,
                // A parent nested in the context would close a loop, which presenting a frame follows up the parents
                // without end. The process that asked may be the honest one of the two, so it is not blamed.
                Some(parent_context) if self.is_nested_in(context_id, parent_context) => {
                    let _ = writeln!(
                        std::io::stderr(),
                        "Compositor: Leaving context {} without a parent, as its parent {} is nested in it",
                        context_id.0,
                        parent.0
                    );
                    parent_context_id = None;
                }
                Some(_) => {}
            }
        }
        let current_parent_context_id = context.borrow().parent_context_id();
        if current_parent_context_id == parent_context_id {
            return;
        }
        self.clear_parent_context(context_id, now);
        context.borrow_mut().set_parent_context(parent_context_id);
        self.update_scroll_capabilities(now);
        // The context can be shown now, or on another display.
        self.resume_display_ticks_of_contexts_nested_in(context_id, now);
        let Some(parent_context_id) = parent_context_id else {
            return;
        };
        let has_frame = self.presenting_of(context_id).is_some_and(|presenting| {
            let presenting = presenting.borrow();
            presenting.has_surface_drawn_by_parent() || presenting.needs_rasterization()
        });
        if has_frame {
            self.present_current_frame(parent_context_id, now);
        }
    }

    pub(super) fn clear_parent_context(&self, context_id: CompositorContextId, now: MonotonicTime) {
        let Some(context) = self.context_if_present(context_id) else {
            return;
        };
        let Some(parent_context_id) = context.borrow().parent_context_id() else {
            return;
        };
        context.borrow_mut().set_parent_context(None);
        self.present_current_frame(parent_context_id, now);
    }

    fn post_rendering_opportunity(
        &self,
        context: &RefCell<ContextState>,
        context_id: CompositorContextId,
        frame_time: MonotonicTime,
        frame_interval: f64,
        display_refresh_rate: f64,
        frame_time_kind: RenderingOpportunityFrameTime,
    ) {
        let web_content_client_id = context.borrow().web_content_client_id();
        self.host.post_to_web_content(
            web_content_client_id,
            compositor_web_content_client::messages::RenderingOpportunity {
                context_id,
                frame_time_nanoseconds: frame_time.nanoseconds(),
                frame_interval_milliseconds: frame_interval,
                display_interval_milliseconds: 1000.0 / display_refresh_rate,
                frame_time_kind,
            },
        );
    }

    pub fn request_rendering_opportunity(
        &self,
        context_id: CompositorContextId,
        maximum_frames_per_second: f64,
        now: MonotonicTime,
    ) {
        let _entered = self.enter();

        let (Some(context), Some(presenting)) = (self.context_if_present(context_id), self.presenting_of(context_id))
        else {
            return;
        };
        if !presenting
            .borrow_mut()
            .rendering_opportunity_request
            .request(maximum_frames_per_second)
        {
            return;
        }
        if !self.context_is_effectively_visible_inner(context_id) {
            return;
        }
        let (display_id, display_refresh_rate) = self.display_of(context_id);
        // INTEROP: Like Chromium's missed BeginFrame delivery, reuse a recent display tick when a context requests its
        //          next opportunity after the tick has already happened. This keeps heavy frames from waiting an extra
        //          tick.
        if let Some(frame_time) = self.raster.most_recent_tick_time(display_id, now, display_refresh_rate) {
            let delivery = presenting
                .borrow_mut()
                .rendering_opportunity_request
                .deliver_if_due(frame_time, display_refresh_rate);
            if let Some(frame_interval) = delivery {
                self.post_rendering_opportunity(
                    context,
                    context_id,
                    frame_time,
                    frame_interval,
                    display_refresh_rate,
                    RenderingOpportunityFrameTime::DisplayTick,
                );
                return;
            }
        }
        self.raster.request_vsync(display_id, display_refresh_rate);
    }

    // Answers whether the context can have a display tick. A request that comes just after a tick takes that tick.
    pub fn request_worker_display_tick(&self, context_id: CompositorContextId, now: MonotonicTime) -> bool {
        let _entered = self.enter();

        let (Some(context), Some(presenting)) = (self.context_if_present(context_id), self.presenting_of(context_id))
        else {
            return false;
        };
        let (display_id, refresh_rate) = self.display_of(context_id);
        if !presenting
            .borrow_mut()
            .worker_display_tick_request
            .request(refresh_rate)
            || !self.context_is_effectively_visible_inner(context_id)
        {
            return true;
        }
        if let Some(frame_time) = self.raster.most_recent_tick_time(display_id, now, refresh_rate)
            && presenting
                .borrow_mut()
                .worker_display_tick_request
                .deliver_if_due(frame_time, refresh_rate)
                .is_some()
        {
            context.borrow().post_worker_display_tick();
            return true;
        }
        self.raster.request_vsync(display_id, refresh_rate);
        true
    }

    // Delivers the rendering opportunity a context requested now rather than at the next display tick: a viewport
    // change that arrived while an animation's opportunity was outstanding starts its update at once.
    pub fn hurry_rendering_opportunity(&self, context_id: CompositorContextId, now: MonotonicTime) {
        let _entered = self.enter();

        let (Some(context), Some(presenting)) = (self.context_if_present(context_id), self.presenting_of(context_id))
        else {
            return;
        };
        if !presenting.borrow().rendering_opportunity_request.is_requested()
            || !self.context_is_effectively_visible_inner(context_id)
        {
            return;
        }
        let (_, display_refresh_rate) = self.display_of(context_id);
        let frame_interval = {
            let mut presenting = presenting.borrow_mut();
            let frame_interval = presenting
                .rendering_opportunity_request
                .frame_interval(display_refresh_rate);
            presenting.rendering_opportunity_request.did_deliver(now);
            frame_interval
        };
        self.post_rendering_opportunity(
            context,
            context_id,
            now,
            frame_interval,
            display_refresh_rate,
            RenderingOpportunityFrameTime::BetweenDisplayTicks,
        );
    }

    pub fn vsync(&self, display_id: Option<u64>, frame_time: MonotonicTime, now: MonotonicTime) {
        let _entered = self.enter();

        for context_id in self.raster.update_video_sinks() {
            self.present_changed_live_content(context_id, now);
        }
        let context_ids = self.context_ids_nested_before_their_parents();

        // Keep this display's vsync ticking while any sink painted on it may require updates.
        for &context_id in &context_ids {
            let (context_display_id, display_refresh_rate) = self.display_of(context_id);
            if context_display_id != display_id || !self.context_is_effectively_visible_inner(context_id) {
                continue;
            }
            if self.raster.context_video_sinks_require_updates(context_id) {
                self.raster.request_vsync(display_id, display_refresh_rate);
            }
        }

        for context_id in context_ids {
            let (Some(context), Some(presenting)) =
                (self.context_if_present(context_id), self.presenting_of(context_id))
            else {
                continue;
            };
            if !self.context_is_effectively_visible_inner(context_id) {
                presenting.borrow_mut().unschedule_pending_present_frame();
                continue;
            }
            let (context_display_id, display_refresh_rate) = self.display_of(context_id);
            let context_is_on_tick_display = context_display_id == display_id;

            let deliver_requested_tick = |request: &mut PacedTickRequest| {
                if !request.is_requested() || !context_is_on_tick_display {
                    return None;
                }
                let frame_interval = request.deliver_if_due(frame_time, display_refresh_rate);
                if frame_interval.is_none() {
                    self.raster.request_vsync(display_id, display_refresh_rate);
                }
                frame_interval
            };
            let rendering_opportunity =
                deliver_requested_tick(&mut presenting.borrow_mut().rendering_opportunity_request);
            if let Some(frame_interval) = rendering_opportunity {
                self.post_rendering_opportunity(
                    context,
                    context_id,
                    frame_time,
                    frame_interval,
                    display_refresh_rate,
                    RenderingOpportunityFrameTime::DisplayTick,
                );
            }
            if deliver_requested_tick(&mut presenting.borrow_mut().worker_display_tick_request).is_some() {
                context.borrow().post_worker_display_tick();
            }

            let present_is_scheduled_on_tick_display = {
                let presenting = presenting.borrow();
                presenting.pending_present_frame_scheduled() && presenting.display_id == display_id
            };
            let clock_tick_interval_in_milliseconds =
                deliver_requested_tick(&mut presenting.borrow_mut().clock_tick_request);
            let tick = self.display_tick_inner(
                context_id,
                frame_time,
                now,
                &crate::host::DisplayTickInputs {
                    context_is_on_tick_display,
                    present_is_scheduled_on_tick_display,
                    clock_tick_interval_in_milliseconds,
                },
            );
            self.finish_entry(now);
            if !tick.presents_on_display {
                continue;
            }
            // What the tick advanced asked for a frame with it. An animation that showed nothing new at this tick, as
            // between two steps of a stepped easing, asks only for the next tick.
            if !presenting.borrow().presents_to_client {
                let has_pending_present_frame = presenting.borrow().has_pending_present_frame();
                if has_pending_present_frame {
                    self.schedule_pending_present_frame(context_id, now);
                } else if tick.needs_animation_frames {
                    self.schedule_animation_frames_if_needed(context_id, now);
                }
                continue;
            }

            self.add_backing_store_for_pending_frame_if_needed(context_id);
            let pending_frame = presenting.borrow_mut().take_pending_present_frame_if_unblocked();
            let Some(pending_frame) = pending_frame else {
                let present_is_scheduled = {
                    let presenting = presenting.borrow();
                    presenting.pending_present_frame_scheduled() && presenting.display_id == display_id
                };
                if present_is_scheduled || (tick.needs_animation_frames && context_is_on_tick_display) {
                    self.raster.request_vsync(display_id, display_refresh_rate);
                }
                continue;
            };
            if tick.needs_animation_frames {
                self.request_vsync_for(context_id);
            }
            self.present_frame(context_id, pending_frame, now);
        }
        self.finish_entry(now);
    }

    pub(super) fn paint_screenshot_inner(
        &self,
        context_id: CompositorContextId,
        target: &Rc<PaintingSurface>,
        origin: IntPoint,
        now: MonotonicTime,
    ) -> bool {
        let (Some(context), Some(presenting)) = (self.context_if_present(context_id), self.presenting_of(context_id))
        else {
            return false;
        };
        let Some(display_list) = context.borrow().display_list() else {
            return false;
        };
        let target_size = target.size();
        let rect_shown = IntRect::new(origin.x, origin.y, target_size.width, target_size.height);
        let screenshot_inputs = context.borrow_mut().frame_inputs_for_screenshot(now, rect_shown);
        let nested_contexts = ContextsNestedIn {
            core: self,
            parent_context_id: context_id,
            now,
            surfaces: RefCell::default(),
        };
        let environment = self.environment(context_id, now, &nested_contexts);
        presenting.borrow_mut().paint_screenshot(
            &environment,
            target,
            origin,
            &display_list,
            &screenshot_inputs.frame_inputs,
        );
        if screenshot_inputs.scrollbar_fades_changed {
            let viewport_rect = presenting.borrow().viewport_rect_of_current_frame();
            if let Some(viewport_rect) = viewport_rect {
                self.schedule_present_frame(context_id, PendingFrame::within(viewport_rect), now);
            }
        }
        true
    }

    pub fn presented_frame_for_snapshot(
        &self,
        context_id: CompositorContextId,
        now: MonotonicTime,
    ) -> Option<(Rc<PaintingSurface>, IntSize)> {
        let _entered = self.enter();

        let presenting = self.presenting_of(context_id)?;
        if !presenting.borrow().presents_to_client {
            return None;
        }
        let environment = self.environment(context_id, now, &NoCompositedContexts);
        presenting.borrow_mut().presented_frame_for_snapshot(&environment)
    }

    // A video, canvas or image that the context draws changed, so its next frame shows the change.
    pub(super) fn present_changed_live_content(&self, context_id: CompositorContextId, now: MonotonicTime) {
        if !self.context_is_effectively_visible_inner(context_id) {
            return;
        }
        let rect = self
            .presenting_of(context_id)
            .and_then(|presenting| presenting.borrow().self_present_rect());
        if let Some(rect) = rect {
            self.schedule_present_frame(context_id, PendingFrame::within(rect), now);
        }
    }

    pub(super) fn maximum_display_refresh_rate(&self) -> f64 {
        self.presenting
            .values()
            .map(|presenting| presenting.borrow().display_refresh_rate)
            .fold(60.0, f64::max)
    }
}
