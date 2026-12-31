/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The scroll and input state of one compositor context.

mod frames_and_viewport;
mod gestures_and_scrollbars;
mod keys_and_pointer;
mod motion_of_transforms;
mod scroller_moves;
mod scrolling;
mod use_of_scrollers;
mod wheel;

use crate::async_scroll_update_outbox::{
    AsyncScrollUpdateOutbox, FIRST_OPERATION_ID_THE_MAIN_THREAD_REQUESTS, UserScrollGestureState,
};
use crate::context_scene::{ContextScene, PreparedVisualContextTree};
use crate::display_list_coverage_watch::{DisplayListCoverageWatch, ShownOfDisplayList};
use crate::elastic_overscroll_controller::ElasticOverscrollController;
use crate::frame_inputs::FrameInputs;
use crate::host::{ContextTimer, Host, PendingFrame, PresentationId, WebContentClientId};
use crate::input_event::is_keyboard_scroll_key;
use crate::keyboard_scroll_controller::{KeyRelease, KeyStep, KeyboardScrollController};
use crate::overlays::{ContextOverlays, DragImage, UIOverlays};
use crate::presenting::pacing::PacedTickRequest;
use crate::scroll_fling_controller::ScrollFlingController;
use crate::scroll_snap_controller::{ScrollSnapController, SnapScrollStart, StepDecision};
use crate::scrollbar_controller::{Drag, ScrollbarController};
use crate::scrollers_in_use::ScrollersInUse;
use crate::transforms_in_motion::TransformsInMotion;
use crate::wheel_gesture_routing::{ResolvedLatch, WheelGestureIdAllocator, WheelGestureRouting};
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::css_pixels::CssPixels;
use libcompositing_rust::display_list::commands::{CanvasId, EffectNodeIndex};
use libcompositing_rust::display_list::replay::layer_filter_cache_key;
use libcompositing_rust::ipc_types::render_clock_server::messages::RequestWorkerDisplayTickResponse;
use libcompositing_rust::ipc_types::{
    Compositing_AsyncScrollOperationTracking as AsyncScrollOperationTracking,
    Compositing_ContextVisibility as ContextVisibility, Compositing_RequestedRelativeScroll as RequestedRelativeScroll,
    Compositing_SmoothScrollInitiator as SmoothScrollInitiator, Web_CompositorScrollOffset as CompositorScrollOffset,
    Web_InputTraceRecord as InputTraceRecord, Web_InputTraceStage as InputTraceStage, compositor_web_content_client,
    render_clock_client,
};
use libcompositing_rust::scrolling::smooth_scroll_animation::{Sample, SmoothScrollAnimation};
use libcompositing_rust::scrolling::wheel_gesture_identity::TouchpadGestureEnd;
use libcompositing_rust::scrolling::*;
use libcompositing_rust::visual_context::{ClipNodeData, EffectNodeData, VisualContextTree, WorldTransforms};
use libgfx_rust::{AffineTransform, FloatPoint, IntRect, IntSize, Orientation};
use scroller_moves::{ScrollerMoveCause, VisualViewportMoveCause};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

pub struct PreparedDisplayListInstallation {
    display_list: DisplayList,
    tree: PreparedVisualContextTree,
    scroll_state_snapshot: ScrollStateSnapshot,
    keyboard_scroll_state: KeyboardScrollState,
    async_scrolling_state: Option<AsyncScrollingState>,
    caret_blink_cycle_start_time_ns: Option<i64>,
}

impl PreparedDisplayListInstallation {
    pub fn new(
        display_list: DisplayList,
        tree: PreparedVisualContextTree,
        mut scroll_state_snapshot: ScrollStateSnapshot,
        keyboard_scroll_state: KeyboardScrollState,
    ) -> Self {
        assert_eq!(
            display_list.compatible_visual_context_tree_structural_epoch(),
            tree.published.structural_epoch
        );
        let async_scrolling_state = async_scrolling_state_from(&display_list, &tree.published);
        let async_scrolling_state = (scroll_state_snapshot.has_only_finite_offsets()
            && async_scrolling_state.has_only_numbers_scrolls_can_be_calculated_with())
        .then_some(async_scrolling_state);
        let mut caret_blink_cycle_start_time_ns = None;
        if async_scrolling_state.is_some() {
            scroll_state_snapshot.set_node_count(tree.published.spatial_nodes.len());
            // These transforms can be used for wheel hit testing if the compositor keeps this tree and its offsets.
            let _ = scroll_state_snapshot.world_transforms(&tree.published);
            display_list.for_each_caret(|caret| {
                if caret.should_blink {
                    caret_blink_cycle_start_time_ns = Some(caret.blink_cycle_start_time_ns);
                }
            });
        }
        Self {
            display_list,
            tree,
            scroll_state_snapshot,
            keyboard_scroll_state,
            async_scrolling_state,
            caret_blink_cycle_start_time_ns,
        }
    }
}

/// A wheel step that goes to a context nested in this one: the first step of a gesture over the content of the
/// nested context, or a step of a gesture latched to a context nested here.
pub struct NestedContextWheelStep {
    pub context_id: CompositorContextId,
    /// Where the first step lands in the content of the nested context.
    pub hit: Option<NestedContextHit>,
}

/// An operation that a wheel step asked to follow, whose end the scroll updates of the context report.
#[derive(Clone, Copy)]
pub struct TrackedScrollOperation {
    pub context_id: CompositorContextId,
    pub operation_id: AsyncScrollOperationID,
}

// The wheel steps of gestures the page let through that scrolled a box after the last scroll request the page had made
// for it. Requests up to that one come before those steps, even where they arrive after them.
#[derive(Clone, Copy, Default)]
struct WheelStepsAfterScrollRequests {
    last_request_id: u64,
    delta_in_css_pixels: FloatPoint,
    wheel_delta_precision: Option<WheelDeltaPrecision>,
    is_momentum: bool,
}

impl WheelStepsAfterScrollRequests {
    fn add(&mut self, step: &WheelStepAfterScrollRequests) {
        if step.delta_in_css_pixels == FloatPoint::default() {
            return;
        }
        self.delta_in_css_pixels.x += step.delta_in_css_pixels.x;
        self.delta_in_css_pixels.y += step.delta_in_css_pixels.y;
        self.wheel_delta_precision = Some(step.wheel_delta_precision);
        self.is_momentum = step.scroll_gesture_phase == ScrollGesturePhase::Momentum;
    }
}

pub struct WheelStepAfterScrollRequests {
    pub delta_in_css_pixels: FloatPoint,
    pub wheel_delta_precision: WheelDeltaPrecision,
    pub scroll_gesture_phase: ScrollGesturePhase,
}

#[derive(Default)]
pub struct ContextUpdateResult {
    pub accepted: bool,
    pub frame_to_present: Option<PendingFrame>,
    pub should_request_rendering_update: bool,
    /// Whether a key event found nothing to scroll by the compositor's scroll range, which may lag behind the page's.
    pub key_found_nothing_to_scroll: bool,
    pub scrollbar_dragged_by_compositor: Option<ScrollbarDraggedByCompositor>,
    /// Why a wheel or mouse event was taken or turned away, and the scroller it was routed to.
    pub routing_decision: Option<InputRoutingDecision>,
    pub routed_scroller: Option<AsyncScrollNodeStableID>,
    /// How the first step of a wheel gesture went by a nested context, ahead of `routing_decision`.
    pub nested_context_hand_off: Option<InputRoutingDecision>,
    /// Set instead of everything else for a wheel step that a nested context is to take.
    pub nested_context_wheel_step: Option<NestedContextWheelStep>,
    /// Set, with at most the frame of the scrollbar the pointer left here, for a mouse event that the nested context
    /// under the pointer is to take.
    pub nested_context_mouse_hit: Option<NestedContextHit>,
    pub tracked_scroll_operation: Option<TrackedScrollOperation>,
}

impl ContextUpdateResult {
    pub fn declined(decision: InputRoutingDecision) -> Self {
        Self {
            routing_decision: Some(decision),
            ..Default::default()
        }
    }
}

/// A step of a wheel gesture at a position in this context's device pixels. The delta is in CSS pixels.
pub struct WheelStep {
    pub position: FloatPoint,
    pub delta_in_css_pixels: FloatPoint,
    pub wheel_delta_precision: WheelDeltaPrecision,
    pub scroll_gesture_phase: ScrollGesturePhase,
    /// The gesture the step is in, which the latch a context takes for the step is for. A context nested in another
    /// one takes it for the gesture of the containing context.
    pub gesture_id: Option<u64>,
    pub operation_tracking: AsyncScrollOperationTracking,
}

/// What the wheel event listeners of the page that dispatches a gesture's wheel events let through without waiting
/// for the page. That page may be the page of a context nested in this one.
#[derive(Default)]
pub struct WheelEventListenerGate {
    /// The page dispatched a step of the gesture and did not cancel it, and the listeners are as they were then.
    pub page_let_the_gesture_through: bool,
    /// Why the listeners hold the steps of a latched gesture back for the page, if they do.
    pub reason_to_hold_latched_steps_back: Option<InputRoutingDecision>,
}

/// What may hold a step back for the page before this context scrolls by it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WheelStepAdmission {
    /// The wheel event listeners of this context's page see the step, which waits for the page if they may cancel it.
    ByThisPage,
    /// A context nested in this one passed the step on. Only the page of that context sees the step.
    PassedOnByNestedContext,
    /// The page let the gesture through. Nothing holds the step back, and a step that finds nothing to scroll is done
    /// with all the same, so that the page is not asked about the gesture again.
    LetThroughByThePage,
}

/// Where the first step of a gesture that the containing context hands in goes in this context. A nested context
/// passes a step on to the document around it unless one of its scrollers takes or keeps it.
pub struct FirstWheelStepRoute {
    pub kind: FirstWheelStepRouteKind,
    pub decision: InputRoutingDecision,
    pub scroll_node_index: Option<SpatialNodeIndex>,
    pub scroller: Option<AsyncScrollNodeStableID>,
    pub nested_context_hit: Option<NestedContextHit>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FirstWheelStepRouteKind {
    Declined,
    ScrollNode,
    NestedContext,
    Kept,
    PassedOn,
}

/// What a presenting context keeps of the contexts nested in it that the pointer is in, with positions in the device
/// pixels of those contexts.
#[derive(Clone, Copy, Default)]
pub struct PointerInNestedContexts {
    /// The context whose scrollbar the pointer is dragging, which takes the pointer wherever it goes until the drag
    /// ends.
    pub context_with_captured_scrollbar: Option<CompositorContextId>,
    pub last_position_in_context_with_captured_scrollbar: FloatPoint,
    pub context_under_pointer: Option<CompositorContextId>,
}

/// What this context noted of a wheel event as the event arrived.
pub struct NotedWheelEvent {
    pub wheel_gesture_mark: WheelGestureMark,
    /// Only the first step of a gesture that moves anything goes to a nested context.
    pub is_first_wheel_event_with_delta: bool,
}

/// What the presentation a context is shown through makes of the user's scrolling.
pub struct ScrollCapabilities {
    pub synthesizes_scroll_momentum: bool,
    pub scrolls_elastically: bool,
    pub scrollbar_track_press_jumps: bool,
    pub scrollbars_always_shown: bool,
    // Whether user scrolls jump to their destinations rather than animating there, as reduced motion asks.
    pub user_scrolls_jump: bool,
    pub touchpad_gesture_end: TouchpadGestureEnd,
}

impl Default for ScrollCapabilities {
    fn default() -> Self {
        Self {
            synthesizes_scroll_momentum: false,
            scrolls_elastically: false,
            scrollbar_track_press_jumps: false,
            scrollbars_always_shown: false,
            user_scrolls_jump: false,
            touchpad_gesture_end: TouchpadGestureEnd::AfterIdleDelay,
        }
    }
}

pub struct ScreenshotInputs {
    pub frame_inputs: FrameInputs,
    /// Whether a scrollbar fade changed for the screenshot, which a frame then presents on screen.
    pub scrollbar_fades_changed: bool,
}

/// An offset in device pixels at `from_scale` device pixels per CSS pixel, taken to `to_scale` through the CSS pixels
/// the main thread holds offsets in, so that it comes out as the main thread would give it at that scale.
fn device_offset_at_another_scale(offset: FloatPoint, from_scale: f64, to_scale: f64) -> FloatPoint {
    let take = |value: f32| {
        let css_value = CssPixels::nearest_value_for(value as f64 / from_scale);
        css_value.to_float() * to_scale as f32
    };
    FloatPoint {
        x: take(offset.x),
        y: take(offset.y),
    }
}

struct ActiveSmoothScrollAnimation {
    stable_node_id: AsyncScrollNodeStableID,
    operation_id: AsyncScrollOperationID,
    animation: SmoothScrollAnimation,
    started_at: MonotonicTime,
    last_sampled_at: MonotonicTime,
    is_user_scroll: bool,
    heads_to_end_of_scroll_range: bool,
}

impl ActiveSmoothScrollAnimation {
    fn sample(&mut self, frame_time: MonotonicTime) -> Sample {
        self.last_sampled_at = frame_time;
        self.animation.sample(frame_time - self.started_at)
    }

    fn retarget_from_last_sample(&mut self, destination_offset: FloatPoint) {
        self.animation
            .retarget(destination_offset, self.last_sampled_at - self.started_at);
    }
}

struct KeyScroll {
    step: KeyStep,
    // Empty if every box the key could scroll is at the end of its scroll range.
    target_scroll_node_index: Option<SpatialNodeIndex>,
}

#[derive(PartialEq, Eq)]
enum VisualViewportPanning {
    // The step is in the pixels of the scroller, and only scrolls it.
    No,
    // The step is in screen pixels, and pans the visual viewport of a zoomed page before it scrolls anything.
    BeforeScrolling,
}

#[derive(Default)]
struct WheelScrollOutcome {
    operation_id: Option<AsyncScrollOperationID>,
    // The viewport to present, when the step panned the visual viewport, moved a scrolling box or started a snap
    // scroll of one.
    viewport_rect_to_present: Option<IntRect>,
    // What is presented differs only by an elastic overscroll, which WebContent has nothing to update for.
    only_elastic_overscroll_changed: bool,
}

struct NodeScrollByWheelDelta {
    outcome: WheelScrollOutcome,
    // Empty when a wheel animation or a snap scroll took the delta, and when it scrolled an ancestor of the node.
    delta_the_node_did_not_scroll_by: Option<FloatPoint>,
}

struct WheelGestureLatchAttempt {
    decision: InputRoutingDecision,
    latched_scroll_node_index: Option<SpatialNodeIndex>,
}

#[derive(Clone, Copy, Default)]
struct ScrollbarPaging {
    direction: i32,
    primary_position: f32,
}

/// Collects the routing decisions of input events while a test asks for them.
#[derive(Default)]
pub struct InputTraceRecorder {
    records: Option<Vec<InputTraceRecord>>,
}

impl InputTraceRecorder {
    pub fn begin(&mut self) {
        self.records = Some(Vec::new());
    }
    pub fn record(
        &mut self,
        input_event_id: u64,
        decision: InputRoutingDecision,
        scroller: Option<AsyncScrollNodeStableID>,
    ) {
        // A test that never takes its trace must not grow it without bound.
        let Some(records) = self.records.as_mut().filter(|records| records.len() < 10_000) else {
            return;
        };
        records.push(InputTraceRecord {
            input_event_id,
            stage: InputTraceStage::Compositor,
            decision,
            scroller,
            dom_target: None,
        });
    }
    pub fn record_routing_of(&mut self, input_event_id: u64, result: &ContextUpdateResult) {
        if let Some(decision) = result.nested_context_hand_off {
            self.record(input_event_id, decision, None);
        }
        if let Some(decision) = result.routing_decision {
            self.record(input_event_id, decision, result.routed_scroller);
        }
    }
    /// Returns what was recorded since the trace began, and stops recording.
    pub fn take(&mut self) -> Vec<InputTraceRecord> {
        self.records.take().unwrap_or_default()
    }
}

// Who nested a context in its parent: the process owning both, or the browser, for a parent in another process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParentLinkMaker {
    ContextOwner,
    Browser,
}

/// The latest drag of the pointer with the primary button held, as the mouse events from the UI tell of it.
#[derive(Default)]
struct PointerDrag {
    /// The input event that pressed the button.
    press: u64,
    /// The latest input event that moved the pointer, and where to.
    latest_move: Option<(u64, FloatPoint)>,
}

pub struct ContextState {
    host: Rc<Host>,
    web_content_client_id: WebContentClientId,
    context_id: CompositorContextId,
    page_id: Option<u64>,
    bound_presentation: Option<PresentationId>,

    parent_context_id: Option<CompositorContextId>,
    parent_link_maker: ParentLinkMaker,

    scene: ContextScene,
    presents_to_client: bool,
    viewport_size: IntSize,
    device_pixel_ratio: f64,
    overlays: ContextOverlays,
    scroll_state_snapshot: ScrollStateSnapshot,
    display_list_coverage_watch: DisplayListCoverageWatch,

    async_scroll_tree: AsyncScrollTree,
    scrollbar_controller: ScrollbarController,
    scroll_snap_controller: ScrollSnapController,

    async_scroll_update_outbox: AsyncScrollUpdateOutbox,
    // The last of the main thread's scroll requests applied to each box, which the box's reported offsets are marked with.
    applied_scroll_request_ids: HashMap<AsyncScrollNodeStableID, u64>,
    // How many times this context scrolled each box for user input of its own, which the reports are marked with too.
    user_input_scroll_counts: HashMap<AsyncScrollNodeStableID, u64>,
    context_user_input_scroll_count: u64,
    wheel_steps_after_scroll_requests: HashMap<AsyncScrollNodeStableID, WheelStepsAfterScrollRequests>,
    scrollers_in_use: ScrollersInUse,
    transforms_in_motion: TransformsInMotion,
    // The boxes the last frame brought, whose offsets came from that frame's snapshot.
    scroll_nodes_seeded_by_last_frame: HashSet<AsyncScrollNodeStableID>,
    scroll_offsets_differ_from_last_frame: bool,
    sticky_offsets_are_stale: bool,
    // The document whose visual viewport this context zoomed or panned, which it presents as it left it from then on.
    visual_viewport_document_id: Option<UniqueNodeId>,
    pinch_gesture_was_let_through: bool,
    keyboard_scroll_controller: KeyboardScrollController,
    // The boxes that the keys held since none was have scrolled, whose gesture lasts until the last of them is released.
    boxes_scrolled_by_held_keys: Vec<AsyncScrollNodeStableID>,
    wheel_gesture_routing: WheelGestureRouting,
    smooth_scroll_animations: Vec<ActiveSmoothScrollAnimation>,
    // The smooth scroll that a press beside the thumb of the captured scrollbar started.
    scrollbar_press_scroll_operation: Option<AsyncScrollOperationID>,
    scrollbar_paging: Option<ScrollbarPaging>,
    scrollbar_track_press_jumps: bool,
    user_scrolls_jump: bool,
    presentation_synthesizes_scroll_momentum: bool,
    scrollbar_paging_timer_is_armed: bool,
    pointer_in_nested_contexts: PointerInNestedContexts,
    pointer_position: Option<FloatPoint>,
    pointer_drag: PointerDrag,
    animated_content_was_under_pointer: bool,
    scroll_fling_controller: ScrollFlingController,
    last_reported_scroll_momentum_step: Option<MouseEvent>,
    reported_scroll_momentum_was_interrupted: bool,
    elastic_overscroll_controller: ElasticOverscrollController,
    async_scrolling_viewport_rect: IntRect,
    has_async_scrolling_state: bool,

    caret_blink_cycle_start_time_ns: Option<i64>,
    input_trace: InputTraceRecorder,
    visibility: ContextVisibility,
    released_surfaces_while_hidden: bool,

    pub display_id: Option<u64>,
    pub display_refresh_rate: f64,
    /// None on a display that never shows high dynamic range.
    pub display_high_dynamic_range_headroom: Option<f32>,
    /// Whether the presentation shows this context's frames from CPU memory for now, as when the UI paints it itself.
    pub presents_from_cpu_memory: bool,
    pub scales_frames_to_fit: bool,
    /// The viewport size of the frame that the page presented last, which it laid out at.
    pub size_laid_out_by_page: Option<IntSize>,
    pub rendering_opportunity_request: PacedTickRequest,
    pub clock_tick_request: PacedTickRequest,
    pub worker_display_tick_request: PacedTickRequest,
    pub worker_display_tick_reply: Option<libipc_rust::Reply<RequestWorkerDisplayTickResponse>>,
}

// INTEROP: Holding a press beside the thumb pages again after these delays, as in Chromium and Firefox.
const SCROLLBAR_PAGING_INITIAL_DELAY: Duration = Duration::from_milliseconds(250);
const SCROLLBAR_PAGING_REPEAT_INTERVAL: Duration = Duration::from_milliseconds(50);

// After this long without a step of a pinch, frames raster at the scale for the zoom at rest.
const ZOOM_SETTLES_AFTER: Duration = Duration::from_milliseconds(150);

// INTEROP: The modifier that makes a press beside the thumb page instead of jumping there or the other way around, as in
//          Chromium and Firefox.
#[cfg(target_os = "macos")]
const SCROLLBAR_TRACK_PRESS_INVERTING_MODIFIER: KeyModifier = KeyModifier::Mod_Alt;
#[cfg(not(target_os = "macos"))]
const SCROLLBAR_TRACK_PRESS_INVERTING_MODIFIER: KeyModifier = KeyModifier::Mod_Shift;

// The offset of the visual viewport in the layout viewport, in device pixels of the content it scales.
fn visual_viewport_stable_node_id(document_id: UniqueNodeId) -> AsyncScrollNodeStableID {
    AsyncScrollNodeStableID {
        node_id: document_id,
        kind: AsyncScrollNodeKind::VisualViewport,
        pseudo_element_type: 0,
    }
}

fn visual_viewport_scroll_offset(transform: &TransformWithOrigin) -> FloatPoint {
    let scale = transform.matrix.elements[0][0];
    FloatPoint {
        x: -transform.matrix.elements[0][3],
        y: -transform.matrix.elements[1][3],
    }
    .scaled(1.0 / scale)
}

fn clamp_visual_viewport_transform_to_viewport(transform: &mut TransformWithOrigin, viewport_rect: IntRect) {
    let scale = transform.matrix.elements[0][0];
    if scale <= 1.0 {
        transform.matrix.elements[0][3] = 0.0;
        transform.matrix.elements[1][3] = 0.0;
        return;
    }
    let min_x = -(viewport_rect.width as f32) * (scale - 1.0);
    let min_y = -(viewport_rect.height as f32) * (scale - 1.0);
    transform.matrix.elements[0][3] = clamp(transform.matrix.elements[0][3], min_x, 0.0);
    transform.matrix.elements[1][3] = clamp(transform.matrix.elements[1][3], min_y, 0.0);
}

impl ContextState {
    pub fn new(
        context_id: CompositorContextId,
        page_id: Option<u64>,
        web_content_client_id: WebContentClientId,
        host: Rc<Host>,
        wheel_gesture_id_allocator: Rc<WheelGestureIdAllocator>,
        scrollbars_always_shown: bool,
    ) -> Self {
        Self {
            host,
            web_content_client_id,
            context_id,
            page_id,
            bound_presentation: Default::default(),
            parent_context_id: Default::default(),
            parent_link_maker: ParentLinkMaker::ContextOwner,
            scene: Default::default(),
            presents_to_client: page_id.is_some(),
            viewport_size: Default::default(),
            device_pixel_ratio: 1.0,
            overlays: Default::default(),
            scroll_state_snapshot: Default::default(),
            display_list_coverage_watch: Default::default(),
            async_scroll_tree: Default::default(),
            scrollbar_controller: ScrollbarController::new(scrollbars_always_shown),
            scroll_snap_controller: Default::default(),
            async_scroll_update_outbox: Default::default(),
            applied_scroll_request_ids: Default::default(),
            user_input_scroll_counts: Default::default(),
            wheel_steps_after_scroll_requests: Default::default(),
            scrollers_in_use: Default::default(),
            transforms_in_motion: Default::default(),
            context_user_input_scroll_count: Default::default(),
            scroll_nodes_seeded_by_last_frame: Default::default(),
            scroll_offsets_differ_from_last_frame: Default::default(),
            sticky_offsets_are_stale: Default::default(),
            visual_viewport_document_id: Default::default(),
            pinch_gesture_was_let_through: Default::default(),
            keyboard_scroll_controller: Default::default(),
            boxes_scrolled_by_held_keys: Default::default(),
            wheel_gesture_routing: WheelGestureRouting::new(wheel_gesture_id_allocator),
            smooth_scroll_animations: Default::default(),
            scrollbar_press_scroll_operation: Default::default(),
            scrollbar_paging: Default::default(),
            scrollbar_track_press_jumps: Default::default(),
            user_scrolls_jump: Default::default(),
            presentation_synthesizes_scroll_momentum: Default::default(),
            scrollbar_paging_timer_is_armed: Default::default(),
            pointer_in_nested_contexts: Default::default(),
            pointer_position: Default::default(),
            pointer_drag: Default::default(),
            animated_content_was_under_pointer: Default::default(),
            scroll_fling_controller: Default::default(),
            last_reported_scroll_momentum_step: Default::default(),
            reported_scroll_momentum_was_interrupted: Default::default(),
            elastic_overscroll_controller: Default::default(),
            async_scrolling_viewport_rect: Default::default(),
            has_async_scrolling_state: Default::default(),
            caret_blink_cycle_start_time_ns: Default::default(),
            input_trace: Default::default(),
            visibility: ContextVisibility::Visible,
            released_surfaces_while_hidden: false,
            display_id: None,
            display_refresh_rate: 60.0,
            display_high_dynamic_range_headroom: None,
            presents_from_cpu_memory: false,
            scales_frames_to_fit: false,
            size_laid_out_by_page: None,
            rendering_opportunity_request: PacedTickRequest::default(),
            clock_tick_request: PacedTickRequest::default(),
            worker_display_tick_request: PacedTickRequest::default(),
            worker_display_tick_reply: None,
        }
    }
    pub fn web_content_client_id(&self) -> WebContentClientId {
        self.web_content_client_id
    }
    pub fn can_dispatch_input_to_web_content(&self) -> bool {
        self.page_id.is_some()
    }
    pub fn page_id(&self) -> Option<u64> {
        self.page_id
    }
    pub fn set_bound_presentation(&mut self, presentation_id: Option<PresentationId>) {
        self.bound_presentation = presentation_id;
    }
    pub fn bound_presentation(&self) -> Option<PresentationId> {
        self.bound_presentation
    }
    pub fn presents_to_client(&self) -> bool {
        self.presents_to_client
    }
    pub fn display_list(&self) -> Option<Rc<DisplayList>> {
        self.scene.display_list().clone()
    }
    pub fn visual_context_tree(&self) -> Option<Arc<VisualContextTree>> {
        self.scene.visual_context_tree().clone()
    }
    /// The part of the layout viewport, in its device pixels, that frames show through the visual viewport.
    pub fn part_of_layout_viewport_frames_show(&self) -> Option<IntRect> {
        self.scene.part_of_layout_viewport_frames_show(self.viewport_rect())
    }
    pub fn raster_scale_of_frames(&self) -> i32 {
        self.scene.raster_scale_of_frames()
    }
    pub fn world_transforms(&self, tree: &Arc<VisualContextTree>) -> Arc<WorldTransforms> {
        self.scroll_state_snapshot.world_transforms(tree)
    }
    /// The ids of the image frames that the display list and the filters of the visual context tree draw.
    pub fn image_frame_ids_drawn(&self) -> Vec<u64> {
        let mut image_frame_ids = match self.scene.display_list() {
            Some(display_list) => display_list.storage().summary().image_frame_ids.clone(),
            None => Vec::new(),
        };
        if let Some(visual_context_tree) = self.scene.visual_context_tree() {
            visual_context_tree.for_each_effects_filter_image_frame_id(&mut |id| image_frame_ids.push(id));
        }
        image_frame_ids
    }
    /// The identities of the paths that the clips of the visual context tree clip to.
    pub fn clip_path_identities_drawn(&self) -> Vec<u64> {
        let Some(visual_context_tree) = self.scene.visual_context_tree() else {
            return Vec::new();
        };
        visual_context_tree
            .clip_nodes
            .iter()
            .filter_map(|node| match &node.data {
                ClipNodeData::Path(clip_path) => Some(clip_path.path.identity()),
                _ => None,
            })
            .collect()
    }
    /// The keys that replay gives the layers of the effects of the visual context tree that hold a filter or a
    /// backdrop filter.
    pub fn layer_filter_cache_keys_drawn(&self) -> Vec<u64> {
        let Some(visual_context_tree) = self.scene.visual_context_tree() else {
            return Vec::new();
        };
        let tree = visual_context_tree;
        tree.effect_nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| {
                matches!(&node.data, EffectNodeData::Effects(effects)
                    if effects.filter.is_some() || effects.backdrop_filter.is_some())
            })
            .map(|(effect_index, _)| layer_filter_cache_key(tree, EffectNodeIndex(effect_index as u32)))
            .collect()
    }
    pub fn context_id(&self) -> CompositorContextId {
        self.context_id
    }
    pub fn parent_context_id(&self) -> Option<CompositorContextId> {
        self.parent_context_id
    }
    pub fn has_captured_scrollbar(&self) -> bool {
        self.scrollbar_controller.has_captured_scrollbar()
    }
    pub fn pointer_in_nested_contexts(&self) -> PointerInNestedContexts {
        self.pointer_in_nested_contexts
    }
    pub fn set_pointer_in_nested_contexts(&mut self, pointer: PointerInNestedContexts) {
        self.pointer_in_nested_contexts = pointer;
    }
    pub fn wheel_gesture_id(&self) -> Option<u64> {
        self.wheel_gesture_routing.gesture_id()
    }
    pub fn wheel_step_was_overtaken(&self, phase: ScrollGesturePhase, step_number: u64) -> bool {
        self.wheel_gesture_routing.step_was_overtaken(phase, step_number)
    }
    pub fn wheel_event_listener_context(&self) -> Option<CompositorContextId> {
        self.wheel_gesture_routing.wheel_event_listener_context()
    }
    pub fn set_wheel_event_listener_context(&mut self, context_id: CompositorContextId) {
        self.wheel_gesture_routing.set_wheel_event_listener_context(context_id);
    }
    pub fn note_page_let_wheel_gesture_through(&mut self, gesture_id: u64) {
        self.wheel_gesture_routing.note_page_let_gesture_through(gesture_id);
    }
    pub fn note_wheel_step_the_page_let_through(
        &mut self,
        scroller: AsyncScrollNodeStableID,
        last_request_id: u64,
        step: &WheelStepAfterScrollRequests,
    ) {
        // A box the page never asked to scroll has no request for the step to come after.
        if last_request_id == 0 || step.delta_in_css_pixels == FloatPoint::default() {
            return;
        }
        let steps = self.wheel_steps_after_scroll_requests.entry(scroller).or_default();
        if last_request_id > steps.last_request_id {
            *steps = WheelStepsAfterScrollRequests {
                last_request_id,
                ..Default::default()
            };
        }
        steps.add(step);
    }
    // A later step of a gesture the page let through skips the page, and comes after the same requests.
    pub fn note_later_wheel_step_of_gesture_the_page_let_through(
        &mut self,
        scroller: AsyncScrollNodeStableID,
        step: &WheelStepAfterScrollRequests,
    ) {
        if let Some(steps) = self.wheel_steps_after_scroll_requests.get_mut(&scroller) {
            steps.add(step);
        }
    }
    pub fn forget_page_let_wheel_gesture_through(&mut self, gesture_id: u64) {
        self.wheel_gesture_routing.forget_page_let_gesture_through(gesture_id);
    }
    pub fn take_wheel_delta_left_to_the_page(&mut self, delta_in_css_pixels: FloatPoint) -> bool {
        self.wheel_gesture_routing
            .take_delta_left_to_the_page(delta_in_css_pixels)
    }
    pub fn has_wheel_latch_for_gesture(&self, gesture_id: Option<u64>) -> bool {
        self.wheel_gesture_routing.has_latch_for_gesture(gesture_id)
    }
    pub fn nested_context_of_wheel_latch(&self) -> Option<CompositorContextId> {
        self.wheel_gesture_routing.nested_context_of_latch()
    }
    pub fn wheel_latched_scroller(&self) -> Option<AsyncScrollNodeStableID> {
        self.wheel_gesture_routing.latched_scroller()
    }
    pub fn forget_wheel_latch_of_gesture(&mut self, gesture_id: u64) {
        self.wheel_gesture_routing.clear_latch_of_gesture(gesture_id);
    }
    pub fn end_wheel_gesture_stretch(&mut self, now: MonotonicTime) {
        self.elastic_overscroll_controller.end_gesture(now);
    }
    pub fn pinch_gesture_was_let_through(&self) -> bool {
        self.pinch_gesture_was_let_through
    }
    pub fn user_input_scroll_count(&self) -> u64 {
        self.context_user_input_scroll_count
    }
    pub fn set_pinch_gesture_was_let_through(&mut self, was_let_through: bool) {
        self.pinch_gesture_was_let_through = was_let_through;
    }
    pub fn forget_wheel_gesture_latch(&mut self) {
        self.wheel_gesture_routing.clear_latch();
    }
    pub fn document_id(&self) -> Option<UniqueNodeId> {
        self.async_scroll_tree.document_id()
    }
    pub fn needs_animation_frames(&mut self, now: MonotonicTime) -> bool {
        self.has_active_smooth_scroll_animations()
            || self.has_active_scroll_fling()
            || self.elastic_overscroll_controller.has_rebound()
            || self.visual_animations_need_frame(now)
            || self.scrollbar_controller.fades_need_frame(now)
            || self.overlays.fades_or_compositor_layers_overlay_need_frame()
    }
    pub fn has_active_scroll_fling(&self) -> bool {
        self.scroll_fling_controller.is_active()
    }
    pub fn presentation_synthesizes_scroll_momentum(&self) -> bool {
        self.presentation_synthesizes_scroll_momentum
    }
    pub fn input_trace_mut(&mut self) -> &mut InputTraceRecorder {
        &mut self.input_trace
    }

    pub fn did_receive_page_frame(&mut self, viewport_rect: IntRect) {
        self.size_laid_out_by_page = Some(crate::presenting::size_of(viewport_rect));
        self.async_scrolling_viewport_rect = viewport_rect;
    }

    pub fn viewport_size(&self) -> IntSize {
        self.viewport_size
    }
    pub fn visibility(&self) -> ContextVisibility {
        self.visibility
    }
    pub fn released_surfaces_while_hidden(&self) -> bool {
        self.released_surfaces_while_hidden
    }
    pub fn did_release_surfaces_while_hidden(&mut self) {
        self.released_surfaces_while_hidden = true;
    }
    fn has_active_smooth_scroll_animations(&self) -> bool {
        !self.smooth_scroll_animations.is_empty()
    }

    pub fn is_owned_by(&self, web_content_client_id: WebContentClientId) -> bool {
        self.web_content_client_id == web_content_client_id
    }

    pub fn set_still_canvases(&mut self, still_canvases: Vec<CanvasId>) -> bool {
        self.scene.set_still_canvases(still_canvases)
    }

    pub fn request_display_ticks_if_needed(&mut self, now: MonotonicTime) {
        if self.needs_animation_frames(now) {
            self.host.request_display_ticks(self.context_id);
        }
    }

    /// Answers whether the timer asks for a frame, as each blink of a caret does.
    pub fn timer_fired(&mut self, timer: ContextTimer, now: MonotonicTime) -> bool {
        match timer {
            ContextTimer::ScrollStepGestureInput => self.end_scroll_step_gestures_whose_input_ran_out(now),
            ContextTimer::ScrollbarPaging => {
                self.scrollbar_paging_timer_is_armed = false;
                if self.scrollbar_paging.is_none() || !self.scrollbar_controller.has_captured_scrollbar() {
                    self.stop_scrollbar_paging();
                    return false;
                }
                // Once the thumb reaches the pointer, paging waits for the pointer to move.
                if self.page_captured_scrollbar(now).is_none() {
                    return false;
                }
                self.request_rendering_update();
                self.request_display_ticks_if_needed(now);
                self.host.set_timer(
                    self.context_id,
                    ContextTimer::ScrollbarPaging,
                    SCROLLBAR_PAGING_REPEAT_INTERVAL,
                );
                self.scrollbar_paging_timer_is_armed = true;
            }
            ContextTimer::ScrollbarFadeOut => self.request_display_ticks_if_needed(now),
            ContextTimer::RasterScaleOfZoomSettles => return self.scene.settle_raster_scale(),
            // The frame plans layers for the scrollers now in use.
            ContextTimer::PointerRest => return self.pointer_came_to_rest(),
            ContextTimer::CheckOfScrollersInUse => return self.check_scrollers_in_use(),
            ContextTimer::CheckOfTransformsInMotion => return self.check_transforms_in_motion(now),
            ContextTimer::CaretBlink => {
                self.schedule_next_caret_blink(now);
                // The frame finds what the blink changes in the content hashes of what draws each caret.
                return true;
            }
            // The core handles the timers of presenting.
            ContextTimer::BackingStoreShrink
            | ContextTimer::SurplusStoreRetirement
            | ContextTimer::HiddenSurfaceRelease
            | ContextTimer::HiddenPurgeableTileDrop
            | ContextTimer::SpareTileEviction
            | ContextTimer::TileRasterScratchSurfaceRelease => {}
        }
        false
    }

    pub fn request_rendering_update(&mut self) {
        // The rendering update this asks for adopts the scroll updates it finds pushed by then. What is pending here goes
        // ahead of the request on the wire, so that an update run on the request never misses it.
        self.publish_pending_async_scroll_updates();
        self.host.post_to_web_content(
            self.web_content_client_id,
            compositor_web_content_client::messages::RequestRenderingUpdate {},
        );
    }

    pub fn post_clock_tick(&self, frame_time: MonotonicTime, frame_interval_milliseconds: f64) {
        self.host.post_to_render_clock_of_web_content(
            self.web_content_client_id,
            render_clock_client::messages::ClockTick {
                context_id: self.context_id,
                frame_time_nanoseconds: frame_time.nanoseconds(),
                frame_interval_milliseconds,
                scroll_offsets: self.scroll_offsets(),
            },
        );
    }

    pub fn dispatch_mouse_event_to_web_content(
        &self,
        event: &MouseEvent,
        nested_context_scrolled_since_last_frame: bool,
    ) {
        assert!(self.page_id.is_some());
        self.host.post_to_web_content(
            self.web_content_client_id,
            compositor_web_content_client::messages::MouseEvent {
                page_id: self.page_id.unwrap(),
                event: event.clone(),
            },
        );
        // The render clock hears where the pointer went too, without waiting for WebContent's main thread, so that hover
        // can follow the pointer while that thread runs a task. The lanes hit test it in the frames on screen, which a
        // scroll since, here or in a nested context, has moved. A button going up ends the drag a lane follows, whether or
        // not a move comes after it.
        if matches!(event.r#type, MouseEventType::MouseMove | MouseEventType::MouseUp) {
            self.host.post_to_render_clock_of_web_content(
                self.web_content_client_id,
                render_clock_client::messages::PointerMoved {
                    context_id: self.context_id,
                    position: event.position,
                    buttons: event.buttons.0 as u32,
                    scrolled_since_frame: self.scrolled_since_last_frame() || nested_context_scrolled_since_last_frame,
                    input_event_id: event.id,
                },
            );
        } else if event.r#type == MouseEventType::MouseLeave {
            self.host.post_to_render_clock_of_web_content(
                self.web_content_client_id,
                render_clock_client::messages::PointerLeft {
                    context_id: self.context_id,
                    input_event_id: event.id,
                },
            );
        }
    }

    /// Whether the scroll offsets here moved past those of the last frame WebContent presented.
    pub fn scrolled_since_last_frame(&self) -> bool {
        self.scroll_offsets_differ_from_last_frame
            || self.has_active_smooth_scroll_animations()
            || self.has_active_scroll_fling()
    }

    pub fn did_finish_keyboard_scroll(&self, dispatch_id: u64, accepted: bool, scroll_count: Option<u64>) {
        self.host.post_to_web_content(
            self.web_content_client_id,
            compositor_web_content_client::messages::DidFinishKeyboardScroll {
                dispatch_id,
                performed_default_action: accepted && scroll_count.is_none(),
                user_input_scroll_count_with_nothing_to_scroll: scroll_count,
            },
        );
    }

    pub fn dispatch_pinch_event_to_web_content(&self, event: &PinchEvent) {
        assert!(self.page_id.is_some());
        self.host.post_to_web_content(
            self.web_content_client_id,
            compositor_web_content_client::messages::PinchEvent {
                page_id: self.page_id.unwrap(),
                event: event.clone(),
            },
        );
    }

    pub fn stop_presenting_to_client(&mut self) {
        self.pointer_in_nested_contexts = Default::default();
        self.end_keyboard_scroll_gesture();
        self.elastic_overscroll_controller.forget();
        self.presents_to_client = false;
    }

    pub fn parent_link_maker(&self) -> ParentLinkMaker {
        self.parent_link_maker
    }

    pub fn set_parent_context(&mut self, parent_context_id: Option<CompositorContextId>, maker: ParentLinkMaker) {
        self.parent_context_id = parent_context_id;
        self.parent_link_maker = maker;
    }

    /// Returns false, leaving everything as it was, for scrolling state with numbers no scroll can be calculated with.
    pub fn install_display_list_update(&mut self, update: PreparedDisplayListInstallation, now: MonotonicTime) -> bool {
        let Some(async_scrolling_state) = update.async_scrolling_state else {
            return false;
        };
        let scroll_offsets_of_known_nodes = self.scroll_offsets_by_stable_id();
        let previous_tree = self.scene.visual_context_tree().clone();
        self.scene.install(Rc::new(update.display_list), update.tree, now);
        // NB: The transforms of one document have nothing to do with those at the same places in the tree of the next.
        if async_scrolling_state.document_id == self.async_scroll_tree.document_id() {
            self.note_transforms_the_page_changed(previous_tree, now);
        } else {
            self.forget_transforms_in_motion();
        }
        self.keyboard_scroll_controller.forget_target();
        let previous_scroll_state = std::mem::replace(&mut self.scroll_state_snapshot, update.scroll_state_snapshot);
        self.restart_caret_blink(update.caret_blink_cycle_start_time_ns, now);
        // The visual viewport of another document is where that document's visual context tree has it.
        if self.scene.has_async_visual_viewport_transform()
            && async_scrolling_state.document_id != self.visual_viewport_document_id
        {
            self.scene.drop_async_visual_viewport_transform();
            self.visual_viewport_document_id = None;
        }
        // NB: What the page of one document let through of a pinch says nothing about the page of the next.
        if async_scrolling_state.document_id != self.async_scroll_tree.document_id() {
            self.pinch_gesture_was_let_through = false;
        }
        self.adopt_scrolling_state(
            async_scrolling_state,
            &scroll_offsets_of_known_nodes,
            Some(previous_scroll_state),
        );
        self.adopt_keyboard_scroll_state(update.keyboard_scroll_state);
        true
    }

    fn adopt_scrolling_state(
        &mut self,
        async_scrolling_state: AsyncScrollingState,
        scroll_offsets_of_known_nodes: &HashMap<AsyncScrollNodeStableID, FloatPoint>,
        previous_scroll_state: Option<ScrollStateSnapshot>,
    ) {
        if self.size_laid_out_by_page.is_none() {
            self.async_scrolling_viewport_rect = async_scrolling_state.viewport_rect;
        }
        self.wheel_gesture_routing
            .did_install_scrolling_state(&async_scrolling_state);
        let box_of_dragged_scrollbar = self.box_of_captured_scrollbar();
        self.scrollbar_controller
            .set_scrollbars(&async_scrolling_state.scrollbars);
        if !self.scrollbar_controller.has_captured_scrollbar() {
            self.stop_scrollbar_paging();
        }
        self.note_user_scroll_gesture_end_if_drag_ended(box_of_dragged_scrollbar);
        let device_pixels_per_css_pixel_before = self.async_scroll_tree.device_pixels_per_css_pixel();
        self.async_scroll_tree.set_state(async_scrolling_state);
        self.elastic_overscroll_controller
            .did_install_scrolling_state(&self.async_scroll_tree);
        self.scroll_snap_controller
            .did_install_scrolling_state(&self.async_scroll_tree);
        let device_pixels_per_css_pixel = self.async_scroll_tree.device_pixels_per_css_pixel();
        let rescaled_scroll_offsets_of_known_nodes;
        let scroll_offsets_of_known_nodes = if device_pixels_per_css_pixel != device_pixels_per_css_pixel_before {
            for &stable_node_id in scroll_offsets_of_known_nodes.keys() {
                self.scroll_snap_controller.did_move_scroller(stable_node_id);
            }
            // The offsets kept and those of running scrolls are in device pixels of the scale before: a box keeps where
            // it is in CSS pixels, as the main thread has it, when a zoom changes the scale.
            let to_scale = |offset| {
                device_offset_at_another_scale(offset, device_pixels_per_css_pixel_before, device_pixels_per_css_pixel)
            };
            for running in &mut self.smooth_scroll_animations {
                running.animation.take_to_scale(device_pixels_per_css_pixel, to_scale);
            }
            rescaled_scroll_offsets_of_known_nodes = scroll_offsets_of_known_nodes
                .iter()
                .map(|(&stable_node_id, &offset)| (stable_node_id, to_scale(offset)))
                .collect::<HashMap<_, _>>();
            &rescaled_scroll_offsets_of_known_nodes
        } else {
            scroll_offsets_of_known_nodes
        };
        self.keep_scroll_offsets_of_known_nodes(scroll_offsets_of_known_nodes);
        if let Some(previous_scroll_state) = previous_scroll_state {
            // The scene can keep its previous tree. Reuse its transforms if the retained scroll offsets also agree.
            let tree = self.scene.visual_context_tree_for_compositing();
            self.scroll_state_snapshot
                .reuse_world_transforms_from(previous_scroll_state, tree);
        }
        self.rebuild_wheel_hit_test_targets();
        self.has_async_scrolling_state = true;
    }

    fn restart_caret_blink(&mut self, blink_cycle_start_time_ns: Option<i64>, now: MonotonicTime) {
        if blink_cycle_start_time_ns == self.caret_blink_cycle_start_time_ns {
            return;
        }
        self.caret_blink_cycle_start_time_ns = blink_cycle_start_time_ns;
        self.host.cancel_timer(self.context_id, ContextTimer::CaretBlink);
        if self.caret_blink_cycle_start_time_ns.is_none() {
            return;
        }
        self.schedule_next_caret_blink(now);
    }

    fn schedule_next_caret_blink(&self, now: MonotonicTime) {
        let Some(start) = self.caret_blink_cycle_start_time_ns else {
            return;
        };
        let now_ns = now.nanoseconds();
        let elapsed_ns = if now_ns > start { now_ns - start } else { 0 };
        let delay_ns = 500_000_000 - elapsed_ns % 500_000_000;
        self.host.set_timer(
            self.context_id,
            ContextTimer::CaretBlink,
            Duration::from_nanoseconds(delay_ns),
        );
    }

    /// scroll state that pairs with it.
    pub fn update_visual_context_tree(
        &mut self,
        visual_context_tree: PreparedVisualContextTree,
        scroll_state_snapshot: ScrollStateSnapshot,
        keyboard_scroll_state: KeyboardScrollState,
        now: MonotonicTime,
    ) -> bool {
        let scroll_offsets_of_known_nodes = self.scroll_offsets_by_stable_id();
        let previous_visual_context_tree = self.scene.visual_context_tree().clone();
        if !self.scene.replace_visual_context_tree(visual_context_tree, now) {
            return false;
        }
        self.note_transforms_the_page_changed(previous_visual_context_tree.clone(), now);
        let compositor_scroll_table_changed = previous_visual_context_tree.is_some_and(|previous| {
            previous.compositor_scroll_table()
                != self
                    .scene
                    .visual_context_tree()
                    .as_ref()
                    .unwrap()
                    .compositor_scroll_table()
        });
        self.update_scroll_state_with_known_offsets(
            scroll_state_snapshot,
            keyboard_scroll_state,
            &scroll_offsets_of_known_nodes,
            compositor_scroll_table_changed,
        );
        true
    }

    /// Returns false, leaving everything as it was, for a scroll state built for a visual context tree of another
    /// structure than the installed one.
    pub fn update_scroll_state(
        &mut self,
        visual_context_tree_structural_epoch: u64,
        scroll_state_snapshot: ScrollStateSnapshot,
        keyboard_scroll_state: KeyboardScrollState,
    ) -> bool {
        if self
            .scene
            .visual_context_tree()
            .as_ref()
            .is_none_or(|tree| tree.structural_epoch != visual_context_tree_structural_epoch)
        {
            return false;
        }
        let scroll_offsets_of_known_nodes = self.scroll_offsets_by_stable_id();
        self.update_scroll_state_with_known_offsets(
            scroll_state_snapshot,
            keyboard_scroll_state,
            &scroll_offsets_of_known_nodes,
            false,
        );
        true
    }

    fn update_scroll_state_with_known_offsets(
        &mut self,
        scroll_state_snapshot: ScrollStateSnapshot,
        keyboard_scroll_state: KeyboardScrollState,
        scroll_offsets_of_known_nodes: &HashMap<AsyncScrollNodeStableID, FloatPoint>,
        compositor_scroll_table_changed: bool,
    ) {
        // Newly adopted stable ids must start at the offsets in the snapshot that pairs with this tree.
        self.scroll_state_snapshot = scroll_state_snapshot;
        self.scroll_state_snapshot.set_node_count(
            self.scene
                .visual_context_tree()
                .as_ref()
                .map_or(0, |tree| tree.spatial_nodes.len()),
        );
        if !self.has_async_scrolling_state {
            return;
        }
        if compositor_scroll_table_changed {
            let async_scrolling_state = async_scrolling_state_from(
                self.scene.display_list().as_ref().unwrap(),
                self.scene.visual_context_tree().as_ref().unwrap(),
            );
            self.adopt_scrolling_state(async_scrolling_state, scroll_offsets_of_known_nodes, None);
        } else {
            self.keep_scroll_offsets_of_known_nodes(scroll_offsets_of_known_nodes);
            self.rebuild_wheel_hit_test_targets();
        }
        self.adopt_keyboard_scroll_state(keyboard_scroll_state);
    }

    pub fn invalidate_wheel_event_listener_state(&mut self, generation: u64) {
        self.wheel_gesture_routing
            .invalidate_wheel_event_listener_state(generation);
    }
    pub fn invalidate_keyboard_scroll_state(&mut self, generation: u64) {
        self.keyboard_scroll_controller.invalidate_state(generation);
    }

    fn adopt_keyboard_scroll_state(&mut self, state: KeyboardScrollState) {
        let visual_context_tree_structural_epoch = self
            .scene
            .visual_context_tree()
            .as_ref()
            .map_or(0, |tree| tree.structural_epoch);
        if self
            .keyboard_scroll_controller
            .adopt_state(state, visual_context_tree_structural_epoch)
            && !self.keyboard_scroll_controller.has_target()
        {
            self.end_keyboard_scroll_gesture();
        }
    }

    fn end_keyboard_scroll_gesture(&mut self) {
        if !self.keyboard_scroll_controller.release_all_keys() {
            return;
        }
        self.end_user_scroll_gesture_of_held_keys();
        self.request_rendering_update();
    }
}

fn clamp<T: PartialOrd>(value: T, min: T, max: T) -> T {
    if value > max {
        max
    } else if value < min {
        min
    } else {
        value
    }
}

fn max<T: PartialOrd>(a: T, b: T) -> T {
    if a < b { b } else { a }
}
