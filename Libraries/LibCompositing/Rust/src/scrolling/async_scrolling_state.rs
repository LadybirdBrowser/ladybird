/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The scrolling state a display list carries for the compositor: scroll nodes, snap containers, wheel regions and
//! scrollbars.

use super::scroll_snap_selection::{SnapAlign, SnapAreaGeometry, SnapAxes, SnapContainerGeometry, SnapStrictness};
use super::{
    AsyncScrollNodeKind, AsyncScrollNodeStableID, AsyncScrollOffset, CompositorContextId, CompositorScrollNodeKind,
    ContextRef, DisplayList, InputRoutingDecision, SnapAreaIdentity, SpatialNodeIndex, UniqueNodeId,
};
use crate::css_pixels::{CssPixelPoint, CssPixelRect};
use crate::display_list::builder::read_command;
use crate::display_list::commands::*;
use crate::visual_context::{
    CompositorScrollNodeRecord, CompositorSnapAreaRecord, CompositorSnapContainerRecord, VISUAL_VIEWPORT_NODE_INDEX,
    VisualContextTree,
};
use libgfx_rust::{CornerRadii, FloatPoint, FloatRect, IntRect};

pub type AsyncScrollOperationID = u64;

impl AsyncScrollOffset {
    pub fn merge_later_scroll(&mut self, later: &Self) {
        // The offset and the delta are in the device pixels per CSS pixel of the report, which a zoom changes.
        if later.device_pixels_per_css_pixel != self.device_pixels_per_css_pixel {
            let scale = later.device_pixels_per_css_pixel / self.device_pixels_per_css_pixel;
            self.last_relative_scroll_delta = self.last_relative_scroll_delta.scaled(scale as f32);
            self.device_pixels_per_css_pixel = later.device_pixels_per_css_pixel;
        }
        self.compositor_scroll_offset = later.compositor_scroll_offset;
        // The last of the main thread's scroll requests for the box that the compositor applied before it reported this.
        self.applied_scroll_request_id = later.applied_scroll_request_id;
        // How many times the compositor had scrolled the box for user input of its own when it reported this.
        self.user_input_scroll_count = later.user_input_scroll_count;
        // The scale the visual viewport was zoomed to, which only its scroll node reports.
        if later.visual_viewport_scale.is_some() {
            self.visual_viewport_scale = later.visual_viewport_scale;
        }
        // The most recent nonzero delta of a relative scroll in each axis, such as a wheel or panning scroll. Absolute
        // scrolls, such as dragging a scrollbar thumb, leave it as it is.
        if later.last_relative_scroll_delta.x != 0.0 {
            self.last_relative_scroll_delta.x = later.last_relative_scroll_delta.x;
        }
        if later.last_relative_scroll_delta.y != 0.0 {
            self.last_relative_scroll_delta.y = later.last_relative_scroll_delta.y;
        }
    }
}

// One scrollable area from the paint snapshot, or a scroll container with nothing to scroll that keeps its scrolls.
#[derive(Clone, Copy)]
pub struct AsyncScrollNode {
    pub scroll_node_index: SpatialNodeIndex,
    pub stable_node_id: AsyncScrollNodeStableID,
    pub parent_scroll_node_index: Option<SpatialNodeIndex>,
    pub scrollport_rect: IntRect,
    pub page_step: FloatPoint,
    pub min_scroll_offset: FloatPoint,
    pub max_scroll_offset: FloatPoint,
    pub is_viewport: bool,
    pub can_be_wheel_scrolled_horizontally: bool,
    pub can_be_wheel_scrolled_vertically: bool,
    // Whether a scroll the scroller cannot scroll by is passed on to the scrollers around it.
    pub chains_scroll_to_ancestors_horizontally: bool,
    pub chains_scroll_to_ancestors_vertically: bool,
    // Whether a touchpad may pull the scroller past the edges of its scroll range.
    pub shows_overscroll_effect_horizontally: bool,
    pub shows_overscroll_effect_vertically: bool,
}

// A region with a non-passive wheel listener. Wheels inside it must stay on the main thread because script may cancel.
#[derive(Clone, Copy, Default)]
pub struct BlockingWheelEventRegion {
    pub context: ContextRef,
    pub rect: FloatRect,
}

#[derive(Clone, Copy, Default)]
pub struct WheelHitTestTarget {
    pub context: ContextRef,
    pub rect: FloatRect,
    pub corner_radii: CornerRadii,
    pub target_scroll_node_index: Option<SpatialNodeIndex>,
    // Position among the wheel hit test targets and scrollbars of the display list, which are recorded in paint order.
    pub paint_order_index: u32,
}

// A region that must always use main-thread wheel routing even without a blocking listener, such as a nested navigable.
#[derive(Clone, Copy, Default)]
pub struct MainThreadWheelEventRegion {
    pub context: ContextRef,
    pub rect: FloatRect,
}

// Where a nested context's content is painted. A wheel inside it that no wheel hit test target painted later covers
// can be handed to the nested context.
#[derive(Clone, Copy, Default)]
pub struct NestedContextWheelRegion {
    pub context: ContextRef,
    pub rect: FloatRect,
    // Where the viewport of the nested context is drawn, clipped to `rect`.
    pub viewport_rect: FloatRect,
    pub corner_radii: CornerRadii,
    pub child_context_id: CompositorContextId,
    pub paint_order_index: u32,
}

#[derive(Clone, Copy, Default)]
pub struct AsyncScrollbar {
    pub scroller_stable_node_id: Option<AsyncScrollNodeStableID>,
    pub scroll_node_index: SpatialNodeIndex,
    // The rects of a scrollbar the display list paints are in the space of this context.
    pub context: ContextRef,
    pub paint_order_index: u32,
    pub thumb_rect: IntRect,
    pub track_rect: IntRect,
    pub expanded_gutter_rect: IntRect,
    pub expanded_thumb_rect: IntRect,
    pub scroll_size: f64,
    pub expanded_scroll_size: f64,
    pub min_scroll_offset: f32,
    pub max_scroll_offset: f32,
    pub vertical: bool,
    // The page takes no pointer input on a scrollbar of the viewport, which the compositor drags by itself.
    pub scrolls_viewport: bool,
    // A scrollbar that the main thread wouldn't hit test (an inert scroller's, e.g.) still fades, but takes no input.
    pub ignores_pointer_input: bool,
}

// A scroll node that is a snap container, with the geometry snap positions are selected from.
pub struct AsyncSnapContainer {
    pub scroll_node_index: SpatialNodeIndex,
    pub geometry: SnapContainerGeometry,
    pub areas: Vec<SnapAreaGeometry>,
}

pub struct AsyncScrollingState {
    pub document_id: Option<UniqueNodeId>,
    pub scroll_nodes: Vec<AsyncScrollNode>,
    pub snap_containers: Vec<AsyncSnapContainer>,
    pub wheel_hit_test_targets: Vec<WheelHitTestTarget>,
    pub main_thread_wheel_event_regions: Vec<MainThreadWheelEventRegion>,
    pub nested_context_wheel_regions: Vec<NestedContextWheelRegion>,
    pub scrollbars: Vec<AsyncScrollbar>,

    // Non-passive wheel listeners can cancel scrolling, so async scrolling must treat them as hard barriers.
    // Viewport-wide barriers cover listeners on the root targets; element regions let input hit-testing accept
    // async scrolling elsewhere.
    pub blocking_wheel_event_regions: Vec<BlockingWheelEventRegion>,
    pub viewport_rect: IntRect,

    // Bumped whenever wheel listener state changes so queued compositor snapshots
    // cannot re-enable async wheel routing after a non-passive listener has been
    // added.
    pub wheel_event_listener_state_generation: u64,
    pub has_blocking_wheel_event_listeners: bool,
    pub has_blocking_wheel_event_region_covering_viewport: bool,
    pub viewport_keeps_horizontal_scrolls: bool,
    pub viewport_keeps_vertical_scrolls: bool,
    pub device_pixels_per_css_pixel: f64,
}

impl Default for AsyncScrollingState {
    fn default() -> Self {
        Self {
            document_id: Default::default(),
            scroll_nodes: Default::default(),
            snap_containers: Default::default(),
            wheel_hit_test_targets: Default::default(),
            main_thread_wheel_event_regions: Default::default(),
            nested_context_wheel_regions: Default::default(),
            scrollbars: Default::default(),
            blocking_wheel_event_regions: Default::default(),
            viewport_rect: Default::default(),
            wheel_event_listener_state_generation: Default::default(),
            has_blocking_wheel_event_listeners: false,
            has_blocking_wheel_event_region_covering_viewport: false,
            viewport_keeps_horizontal_scrolls: false,
            viewport_keeps_vertical_scrolls: false,
            device_pixels_per_css_pixel: 1.0,
        }
    }
}

impl AsyncScrollingState {
    // Scroll offsets and the durations of scroll animations are calculated from these, and a number that is not finite,
    // or a scale that is not positive, leaves them with no value.
    pub fn has_only_numbers_scrolls_can_be_calculated_with(&self) -> bool {
        let is_finite = |point: FloatPoint| point.x.is_finite() && point.y.is_finite();
        self.device_pixels_per_css_pixel.is_finite()
            && self.device_pixels_per_css_pixel > 0.0
            && self
                .scroll_nodes
                .iter()
                .all(|node| is_finite(node.min_scroll_offset) && is_finite(node.max_scroll_offset))
            && self.scrollbars.iter().all(|scrollbar| {
                scrollbar.scroll_size.is_finite()
                    && scrollbar.expanded_scroll_size.is_finite()
                    && scrollbar.min_scroll_offset.is_finite()
                    && scrollbar.max_scroll_offset.is_finite()
            })
    }
}

pub fn async_scroll_node_kind_for(kind: CompositorScrollNodeKind) -> AsyncScrollNodeKind {
    match kind {
        CompositorScrollNodeKind::Viewport => AsyncScrollNodeKind::Viewport,
        CompositorScrollNodeKind::Element => AsyncScrollNodeKind::Element,
        CompositorScrollNodeKind::PseudoElement => AsyncScrollNodeKind::PseudoElement,
    }
}

fn stable_scroll_node_id_for(
    scrollable_node_id: UniqueNodeId,
    kind: CompositorScrollNodeKind,
    pseudo_element_type: u8,
) -> AsyncScrollNodeStableID {
    AsyncScrollNodeStableID {
        node_id: scrollable_node_id,
        kind: async_scroll_node_kind_for(kind),
        pseudo_element_type,
    }
}

fn async_scroll_node_from(node: &CompositorScrollNodeRecord) -> AsyncScrollNode {
    let parent_scroll_node_index =
        (node.parent_scroll_node_index != VISUAL_VIEWPORT_NODE_INDEX).then_some(node.parent_scroll_node_index);
    AsyncScrollNode {
        scroll_node_index: node.scroll_node_index,
        stable_node_id: stable_scroll_node_id_for(
            node.scrollable_node_id,
            node.scroll_node_kind,
            node.pseudo_element_type,
        ),
        parent_scroll_node_index,
        scrollport_rect: node.scrollport_rect,
        page_step: node.page_step,
        min_scroll_offset: node.min_scroll_offset,
        max_scroll_offset: node.max_scroll_offset,
        is_viewport: node.is_viewport,
        can_be_wheel_scrolled_horizontally: node.can_be_wheel_scrolled_horizontally,
        can_be_wheel_scrolled_vertically: node.can_be_wheel_scrolled_vertically,
        chains_scroll_to_ancestors_horizontally: node.chains_scroll_to_ancestors_horizontally,
        chains_scroll_to_ancestors_vertically: node.chains_scroll_to_ancestors_vertically,
        shows_overscroll_effect_horizontally: node.shows_overscroll_effect_horizontally,
        shows_overscroll_effect_vertically: node.shows_overscroll_effect_vertically,
    }
}

fn snap_strictness_from(value: u8) -> Option<SnapStrictness> {
    match value {
        0 => Some(SnapStrictness::None),
        1 => Some(SnapStrictness::Proximity),
        2 => Some(SnapStrictness::Mandatory),
        _ => None,
    }
}

fn snap_align_from(value: u8) -> Option<SnapAlign> {
    match value {
        0 => Some(SnapAlign::None),
        1 => Some(SnapAlign::Start),
        2 => Some(SnapAlign::End),
        3 => Some(SnapAlign::Center),
        _ => None,
    }
}

fn async_snap_container_from(container: &CompositorSnapContainerRecord) -> Option<AsyncSnapContainer> {
    Some(AsyncSnapContainer {
        scroll_node_index: container.scroll_node_index,
        geometry: SnapContainerGeometry {
            snapport: container.snapport.into(),
            min_scroll_offset: container.min_scroll_offset.into(),
            max_scroll_offset: container.max_scroll_offset.into(),
            strictness: snap_strictness_from(container.strictness)?,
            axes: SnapAxes {
                x: container.snaps_x,
                y: container.snaps_y,
            },
            horizontal_writing_mode: container.horizontal_writing_mode,
        },
        areas: Vec::new(),
    })
}

fn snap_area_geometry_from(area: &CompositorSnapAreaRecord) -> Option<SnapAreaGeometry> {
    Some(SnapAreaGeometry {
        identity: SnapAreaIdentity {
            node_id: area.area_node_id,
            pseudo_element_type: area.pseudo_element_type,
        },
        rect: area.rect.into(),
        align_x: snap_align_from(area.align_x)?,
        align_y: snap_align_from(area.align_y)?,
        always_stop: area.always_stop,
    })
}

pub fn async_scrolling_state_from(
    display_list: &DisplayList,
    visual_context_tree: &VisualContextTree,
) -> AsyncScrollingState {
    let mut async_scrolling_state = AsyncScrollingState::default();
    let mut next_paint_order_index = 0u32;
    if let Some(metadata) = display_list.async_scrolling_metadata() {
        async_scrolling_state.document_id = metadata.document_id;
        async_scrolling_state.viewport_rect = metadata.viewport_rect;
        async_scrolling_state.wheel_event_listener_state_generation = metadata.wheel_event_listener_state_generation;
        async_scrolling_state.has_blocking_wheel_event_listeners = metadata.has_blocking_wheel_event_listeners;
        async_scrolling_state.has_blocking_wheel_event_region_covering_viewport =
            metadata.has_blocking_wheel_event_region_covering_viewport;
        async_scrolling_state.viewport_keeps_horizontal_scrolls = metadata.viewport_keeps_horizontal_scrolls;
        async_scrolling_state.viewport_keeps_vertical_scrolls = metadata.viewport_keeps_vertical_scrolls;
        async_scrolling_state.device_pixels_per_css_pixel = metadata.device_pixels_per_css_pixel;
    }
    let scroll_table = visual_context_tree.compositor_scroll_table();
    async_scrolling_state
        .scroll_nodes
        .extend(scroll_table.nodes.iter().map(async_scroll_node_from));
    for container in scroll_table.snap_containers.iter() {
        let Some(mut snap_container) = async_snap_container_from(container) else {
            continue;
        };
        let first_area_index = container.first_area_index as usize;
        let areas = &scroll_table.snap_areas[first_area_index..first_area_index + container.area_count as usize];
        snap_container
            .areas
            .extend(areas.iter().filter_map(snap_area_geometry_from));
        async_scrolling_state.snap_containers.push(snap_container);
    }
    display_list.for_each_compositor_metadata(|context, command_type, payload| {
        let mut append_wheel_hit_test_target = |target_scroll_node_index: SpatialNodeIndex, rect, corner_radii| {
            let target_scroll_node_index = if target_scroll_node_index.0 != 0 {
                Some(target_scroll_node_index)
            } else {
                None
            };
            async_scrolling_state.wheel_hit_test_targets.push(WheelHitTestTarget {
                context,
                rect,
                corner_radii,
                target_scroll_node_index,
                paint_order_index: next_paint_order_index,
            });
            next_paint_order_index = next_paint_order_index.wrapping_add(1);
        };
        match command_type {
            DisplayListCommandType::CompositorBlockingWheelEventRegion => {
                let command = read_command::<CompositorBlockingWheelEventRegion>(payload);
                async_scrolling_state.has_blocking_wheel_event_listeners = true;
                async_scrolling_state
                    .blocking_wheel_event_regions
                    .push(BlockingWheelEventRegion {
                        context,
                        rect: command.rect,
                    });
            }
            DisplayListCommandType::CompositorWheelHitTestTarget => {
                let command = read_command::<CompositorWheelHitTestTarget>(payload);
                append_wheel_hit_test_target(command.target_scroll_node_index, command.rect, CornerRadii::default());
            }
            DisplayListCommandType::CompositorWheelHitTestTargetWithCornerRadii => {
                let command = read_command::<CompositorWheelHitTestTargetWithCornerRadii>(payload);
                append_wheel_hit_test_target(command.target_scroll_node_index, command.rect, command.corner_radii);
            }
            DisplayListCommandType::CompositorMainThreadWheelEventRegion => {
                let command = read_command::<CompositorMainThreadWheelEventRegion>(payload);
                async_scrolling_state
                    .main_thread_wheel_event_regions
                    .push(MainThreadWheelEventRegion {
                        context,
                        rect: command.rect,
                    });
            }
            DisplayListCommandType::CompositorNestedContextWheelRegion => {
                let command = read_command::<CompositorNestedContextWheelRegion>(payload);
                async_scrolling_state
                    .nested_context_wheel_regions
                    .push(NestedContextWheelRegion {
                        context,
                        rect: command.rect,
                        viewport_rect: command.viewport_rect,
                        corner_radii: command.corner_radii,
                        child_context_id: command.child_context_id,
                        paint_order_index: next_paint_order_index,
                    });
                next_paint_order_index = next_paint_order_index.wrapping_add(1);
            }
            DisplayListCommandType::CompositorScrollbar => {
                let command = read_command::<CompositorScrollbar>(payload);
                async_scrolling_state.scrollbars.push(AsyncScrollbar {
                    scroller_stable_node_id: None,
                    scroll_node_index: command.scroll_node_index,
                    context,
                    paint_order_index: next_paint_order_index,
                    thumb_rect: command.thumb_rect,
                    track_rect: command.track_rect,
                    expanded_gutter_rect: command.expanded_gutter_rect,
                    expanded_thumb_rect: command.expanded_thumb_rect,
                    scroll_size: command.scroll_size,
                    expanded_scroll_size: command.expanded_scroll_size,
                    min_scroll_offset: command.min_scroll_offset,
                    max_scroll_offset: command.max_scroll_offset,
                    vertical: command.vertical,
                    scrolls_viewport: false,
                    ignores_pointer_input: command.ignores_pointer_input,
                });
                next_paint_order_index = next_paint_order_index.wrapping_add(1);
            }
            _ => {}
        }
    });
    for scrollbar in &mut async_scrolling_state.scrollbars {
        for scroll_node in &async_scrolling_state.scroll_nodes {
            if scroll_node.scroll_node_index == scrollbar.scroll_node_index {
                scrollbar.scroller_stable_node_id = Some(scroll_node.stable_node_id);
                scrollbar.scrolls_viewport = scroll_node.is_viewport;
                break;
            }
        }
    }
    async_scrolling_state
}

fn snap_strictness_name(strictness: SnapStrictness) -> &'static str {
    match strictness {
        SnapStrictness::None => "none",
        SnapStrictness::Proximity => "proximity",
        SnapStrictness::Mandatory => "mandatory",
    }
}

fn snap_align_name(align: SnapAlign) -> &'static str {
    match align {
        SnapAlign::None => "none",
        SnapAlign::Start => "start",
        SnapAlign::End => "end",
        SnapAlign::Center => "center",
    }
}

fn rect_to_json(rect: CssPixelRect) -> String {
    format!(
        r#"{{"x":{},"y":{},"width":{},"height":{}}}"#,
        rect.x.to_double(),
        rect.y.to_double(),
        rect.width.to_double(),
        rect.height.to_double()
    )
}

fn point_to_json(point: CssPixelPoint) -> String {
    format!(r#"{{"x":{},"y":{}}}"#, point.x.to_double(), point.y.to_double())
}

fn int_rect_to_json(rect: IntRect) -> String {
    format!(
        r#"{{"x":{},"y":{},"width":{},"height":{}}}"#,
        rect.x, rect.y, rect.width, rect.height
    )
}

fn float_point_to_json(point: FloatPoint) -> String {
    format!(r#"{{"x":{},"y":{}}}"#, point.x, point.y)
}

pub fn async_scrolling_state_to_json(state: &AsyncScrollingState) -> String {
    let mut scroll_nodes = Vec::new();
    for scroll_node in &state.scroll_nodes {
        scroll_nodes.push(format!(
            r#"{{"scrollNodeIndex":{},"parentScrollNodeIndex":{},"isViewport":{},"scrollportRect":{},"minScrollOffset":{},"maxScrollOffset":{}}}"#,
            scroll_node.scroll_node_index.0,
            scroll_node.parent_scroll_node_index.map_or(0, |index| index.0),
            scroll_node.is_viewport,
            int_rect_to_json(scroll_node.scrollport_rect),
            float_point_to_json(scroll_node.min_scroll_offset),
            float_point_to_json(scroll_node.max_scroll_offset)
        ));
    }
    let mut snap_containers = Vec::new();
    for snap_container in &state.snap_containers {
        let mut areas = Vec::new();
        for snap_area in &snap_container.areas {
            areas.push(format!(
                r#"{{"nodeID":{},"pseudoElementType":{},"rect":{},"alignX":"{}","alignY":"{}","alwaysStop":{}}}"#,
                snap_area.identity.node_id.0,
                snap_area.identity.pseudo_element_type,
                rect_to_json(snap_area.rect),
                snap_align_name(snap_area.align_x),
                snap_align_name(snap_area.align_y),
                snap_area.always_stop
            ));
        }
        snap_containers.push(format!(r#"{{"scrollNodeIndex":{},"snapport":{},"minScrollOffset":{},"maxScrollOffset":{},"strictness":"{}","snapsX":{},"snapsY":{},"horizontalWritingMode":{},"areas":[{}]}}"#,
            snap_container.scroll_node_index.0, rect_to_json(snap_container.geometry.snapport), point_to_json(snap_container.geometry.min_scroll_offset),
            point_to_json(snap_container.geometry.max_scroll_offset), snap_strictness_name(snap_container.geometry.strictness), snap_container.geometry.axes.x,
            snap_container.geometry.axes.y, snap_container.geometry.horizontal_writing_mode, areas.join(",")));
    }
    format!(
        r#"{{"documentID":{},"scrollNodeCount":{},"scrollNodes":[{}],"snapContainers":[{}],"devicePixelsPerCssPixel":{},"hasBlockingWheelEventListeners":{},"blockingWheelEventRegionCount":{},"mainThreadWheelEventRegionCount":{},"nestedContextWheelRegionCount":{},"wheelEventListenerStateGeneration":{},"hasBlockingWheelEventRegionCoveringViewport":{}}}"#,
        state
            .document_id
            .map_or_else(|| "null".to_owned(), |id| id.0.to_string()),
        state.scroll_nodes.len(),
        scroll_nodes.join(","),
        snap_containers.join(","),
        if state.device_pixels_per_css_pixel.is_finite() {
            state.device_pixels_per_css_pixel.to_string()
        } else {
            "null".to_owned()
        },
        state.has_blocking_wheel_event_listeners,
        state.blocking_wheel_event_regions.len(),
        state.main_thread_wheel_event_regions.len(),
        state.nested_context_wheel_regions.len(),
        state.wheel_event_listener_state_generation,
        state.has_blocking_wheel_event_region_covering_viewport
    )
}

pub fn wheel_routing_refusal_for(state: &AsyncScrollingState) -> Option<InputRoutingDecision> {
    if state.has_blocking_wheel_event_region_covering_viewport {
        return Some(InputRoutingDecision::BlockingWheelEventListeners);
    }
    if state.scroll_nodes.is_empty() {
        return Some(InputRoutingDecision::NoScrollNode);
    }
    None
}

// A scrolling state recorded before the newest change to the page's blocking wheel event listeners is refused as stale,
// as the state may not have the regions that change made.
pub fn wheel_routing_refusal_for_with_generation(
    state: &AsyncScrollingState,
    newest_wheel_event_listener_state_generation: u64,
) -> Option<InputRoutingDecision> {
    if state.wheel_event_listener_state_generation < newest_wheel_event_listener_state_generation {
        return Some(InputRoutingDecision::StaleWheelEventListeners);
    }
    wheel_routing_refusal_for(state)
}

impl crate::ipc_types::Compositing_RequestedRelativeScroll {
    pub fn applied_to(&self, offset: FloatPoint) -> FloatPoint {
        FloatPoint {
            x: clamp_to(offset.x + self.delta.x, self.lower_bound.x, self.upper_bound.x),
            y: clamp_to(offset.y + self.delta.y, self.lower_bound.y, self.upper_bound.y),
        }
    }

    /// A later scroll by a distance, which goes on from where this one leaves the box.
    pub fn then(&mut self, later: &Self) {
        self.lower_bound = later.applied_to(self.lower_bound);
        self.upper_bound = later.applied_to(self.upper_bound);
        self.delta = FloatPoint {
            x: self.delta.x + later.delta.x,
            y: self.delta.y + later.delta.y,
        };
    }
}

fn clamp_to(value: f32, min: f32, max: f32) -> f32 {
    debug_assert!(max >= min);
    if value > max {
        max
    } else if value < min {
        min
    } else {
        value
    }
}

impl crate::ipc_types::Compositing_RequestedSmoothScroll {
    pub fn relative_scroll(&self) -> crate::ipc_types::Compositing_RequestedRelativeScroll {
        assert!(self.destination_is_relative);
        crate::ipc_types::Compositing_RequestedRelativeScroll {
            delta: self.destination_offset,
            lower_bound: self.relative_lower_bound,
            upper_bound: self.relative_upper_bound,
        }
    }
    /// A later scroll of the same operation goes on from where this one was headed.
    pub fn fold_later(&mut self, later: &Self) {
        assert_eq!(later.operation_id, self.operation_id);
        let earlier = core::mem::replace(self, later.clone());
        self.retargets_operation |= earlier.retargets_operation;
        if !later.destination_is_relative {
            return;
        }
        if !earlier.destination_is_relative {
            self.destination_offset = later.relative_scroll().applied_to(earlier.destination_offset);
            self.destination_is_relative = false;
            return;
        }
        let mut folded = earlier.relative_scroll();
        folded.then(&later.relative_scroll());
        self.destination_offset = folded.delta;
        self.relative_lower_bound = folded.lower_bound;
        self.relative_upper_bound = folded.upper_bound;
    }
}

impl crate::ipc_types::Compositing_ScrollRequest {
    /// A request made later in the same frame aborts the smooth scroll of this one, which never got under way.
    pub fn fold_later(&mut self, later: Self) {
        self.request_id = later.request_id;
        self.takes_over_from_momentum |= later.takes_over_from_momentum;
        if later.jump_offset.is_some() || later.relative_scroll.is_some() {
            self.instant_scroll_is_for_user_input = later.instant_scroll_is_for_user_input;
        }
        if later.jump_offset.is_some() {
            self.jump_offset = later.jump_offset;
            if later.visual_viewport_scale.is_some() {
                self.visual_viewport_scale = later.visual_viewport_scale;
            }
            self.relative_scroll = later.relative_scroll;
            self.relative_scroll_moves_visual_viewport_first = later.relative_scroll_moves_visual_viewport_first;
        } else if let Some(later_relative_scroll) = &later.relative_scroll {
            // A box is scrolled by distances of one kind: the viewport by its position in the page, the rest by offset.
            if let Some(relative_scroll) = self.relative_scroll.as_mut() {
                assert_eq!(
                    self.relative_scroll_moves_visual_viewport_first,
                    later.relative_scroll_moves_visual_viewport_first
                );
                relative_scroll.then(later_relative_scroll);
            } else {
                self.relative_scroll = later.relative_scroll;
                self.relative_scroll_moves_visual_viewport_first = later.relative_scroll_moves_visual_viewport_first;
            }
        }
        match (self.smooth_scroll.as_mut(), later.smooth_scroll) {
            (Some(smooth_scroll), Some(later_smooth_scroll))
                if smooth_scroll.operation_id == later_smooth_scroll.operation_id =>
            {
                smooth_scroll.fold_later(&later_smooth_scroll);
            }
            (_, later_smooth_scroll) => self.smooth_scroll = later_smooth_scroll,
        }
    }
}

#[cfg(test)]
mod scroll_request_tests {
    use crate::display_list::commands::UniqueNodeId;
    use crate::ipc_types::{
        Compositing_RequestedRelativeScroll, Compositing_RequestedSmoothScroll, Compositing_ScrollAnimationKind,
        Compositing_ScrollRequest, Compositing_SmoothScrollInitiator, Web_AsyncScrollNodeKind,
        Web_AsyncScrollNodeStableID,
    };
    use libgfx_rust::FloatPoint;

    fn scroll_by(delta: f32, minimum: f32, maximum: f32) -> Compositing_RequestedRelativeScroll {
        Compositing_RequestedRelativeScroll {
            delta: FloatPoint { x: 0.0, y: delta },
            lower_bound: FloatPoint { x: 0.0, y: minimum },
            upper_bound: FloatPoint { x: 0.0, y: maximum },
        }
    }

    // Applying each scroll in turn, clamped to the range it had.
    fn scrolled_in_turn(mut offset: f32, scrolls: &[Compositing_RequestedRelativeScroll]) -> f32 {
        for scroll in scrolls {
            offset = scroll.applied_to(FloatPoint { x: 0.0, y: offset }).y;
        }
        offset
    }

    fn request(
        request_id: u64,
        jump_offset: Option<f32>,
        relative_scroll: Compositing_RequestedRelativeScroll,
    ) -> Compositing_ScrollRequest {
        Compositing_ScrollRequest {
            stable_node_id: Web_AsyncScrollNodeStableID {
                node_id: UniqueNodeId(0),
                kind: Web_AsyncScrollNodeKind::Viewport,
                pseudo_element_type: 0,
            },
            request_id,
            jump_offset: jump_offset.map(|y| FloatPoint { x: 0.0, y }),
            visual_viewport_scale: None,
            relative_scroll: Some(relative_scroll),
            relative_scroll_moves_visual_viewport_first: false,
            instant_scroll_is_for_user_input: false,
            smooth_scroll: None,
            takes_over_from_momentum: false,
        }
    }

    fn smooth_scroll(
        destination_y: f32,
        destination_is_relative: bool,
        retargets_operation: bool,
    ) -> Compositing_RequestedSmoothScroll {
        Compositing_RequestedSmoothScroll {
            operation_id: (1 << 63) + 1,
            destination_offset: FloatPoint {
                x: 0.0,
                y: destination_y,
            },
            destination_is_relative,
            relative_lower_bound: FloatPoint {
                x: f32::NEG_INFINITY,
                y: f32::NEG_INFINITY,
            },
            relative_upper_bound: FloatPoint {
                x: f32::INFINITY,
                y: f32::INFINITY,
            },
            animation_kind: Compositing_ScrollAnimationKind::SmoothScroll,
            initiator: Compositing_SmoothScrollInitiator::UserInput,
            retargets_operation,
            settled_user_input_scroll_count: None,
        }
    }

    #[test]
    fn folded_relative_scrolls_clamp_where_each_did() {
        let scrolls = [
            scroll_by(300.0, 0.0, 500.0),
            scroll_by(-450.0, 0.0, 500.0),
            scroll_by(100.0, 0.0, 800.0),
        ];
        let mut folded = scrolls[0].clone();
        folded.then(&scrolls[1]);
        folded.then(&scrolls[2]);

        for offset in [0.0, 100.0, 250.0, 400.0, 500.0, 700.0] {
            assert_eq!(
                folded.applied_to(FloatPoint { x: 0.0, y: offset }).y,
                scrolled_in_turn(offset, &scrolls)
            );
        }
    }

    #[test]
    fn relative_scroll_after_a_jump_replaces_the_one_before() {
        let mut scroll_request = request(1, None, scroll_by(100.0, 0.0, 500.0));
        scroll_request.fold_later(request(2, Some(40.0), scroll_by(10.0, 0.0, 500.0)));

        assert_eq!(scroll_request.request_id, 2);
        assert_eq!(scroll_request.jump_offset, Some(FloatPoint { x: 0.0, y: 40.0 }));
        let relative_scroll = scroll_request.relative_scroll.expect("the jump has a relative scroll");
        assert_eq!(relative_scroll.applied_to(FloatPoint { x: 0.0, y: 40.0 }).y, 50.0);
    }

    #[test]
    fn later_relative_scroll_folds_into_the_one_before() {
        let mut scroll_request = request(1, Some(40.0), scroll_by(500.0, 0.0, 500.0));
        scroll_request.fold_later(request(2, None, scroll_by(-100.0, 0.0, 500.0)));

        assert_eq!(scroll_request.jump_offset, Some(FloatPoint { x: 0.0, y: 40.0 }));
        let relative_scroll = scroll_request
            .relative_scroll
            .expect("the request has a relative scroll");
        assert_eq!(relative_scroll.applied_to(FloatPoint { x: 0.0, y: 40.0 }).y, 400.0);
    }

    #[test]
    fn later_step_of_an_unsent_operation_goes_on_from_where_it_was_headed() {
        let mut by_a_distance = smooth_scroll(100.0, true, false);
        by_a_distance.fold_later(&smooth_scroll(100.0, true, true));
        assert_eq!(by_a_distance.destination_offset, FloatPoint { x: 0.0, y: 200.0 });
        assert!(by_a_distance.destination_is_relative);
        assert!(by_a_distance.retargets_operation);

        let mut to_an_offset = smooth_scroll(300.0, false, false);
        to_an_offset.fold_later(&smooth_scroll(100.0, true, true));
        assert_eq!(to_an_offset.destination_offset, FloatPoint { x: 0.0, y: 400.0 });
        assert!(!to_an_offset.destination_is_relative);

        let mut then_to_an_offset = smooth_scroll(100.0, true, true);
        then_to_an_offset.fold_later(&smooth_scroll(50.0, false, false));
        assert_eq!(then_to_an_offset.destination_offset, FloatPoint { x: 0.0, y: 50.0 });
        assert!(!then_to_an_offset.destination_is_relative);
        assert!(then_to_an_offset.retargets_operation);
    }

    #[test]
    fn step_past_the_end_of_the_scroll_range_takes_nothing_from_the_later_step_of_an_unsent_operation() {
        let step = |delta: f32| {
            let mut scroll = smooth_scroll(delta, true, true);
            scroll.relative_lower_bound = FloatPoint { x: 0.0, y: 0.0 };
            scroll.relative_upper_bound = FloatPoint { x: 0.0, y: 1000.0 };
            scroll
        };

        let mut from_the_start = step(-100.0);
        from_the_start.fold_later(&step(100.0));
        for (offset, expected) in [(0.0, 100.0), (500.0, 500.0), (1000.0, 1000.0)] {
            assert_eq!(
                from_the_start
                    .relative_scroll()
                    .applied_to(FloatPoint { x: 0.0, y: offset }),
                FloatPoint { x: 0.0, y: expected }
            );
        }

        let mut to_an_offset = smooth_scroll(950.0, false, false);
        to_an_offset.fold_later(&step(100.0));
        assert_eq!(to_an_offset.destination_offset, FloatPoint { x: 0.0, y: 1000.0 });
        to_an_offset.fold_later(&step(-100.0));
        assert_eq!(to_an_offset.destination_offset, FloatPoint { x: 0.0, y: 900.0 });
    }
}
