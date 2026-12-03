/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libcompositing_rust::animation_timing::time_value::{max, min};
use libcompositing_rust::display_list::replay::{ScrollbarShownByFrame, thumb_rect_kept_inside_track};
use libcompositing_rust::scrolling::overlay_fade::OverlayFade;
use libcompositing_rust::scrolling::{
    AsyncScrollNodeStableID, AsyncScrollTree, AsyncScrollbar, ClipBehavior, CompositorContextId,
    OverlayScrollbarVisibility, ScrollStateSnapshot, ScrollbarDraggedByCompositor, SpatialNodeIndex,
};
use libcompositing_rust::time::{Duration, MonotonicTime};
use libcompositing_rust::visual_context::VisualContextTree;
use libgfx_rust::{FloatPoint, FloatRect, IntRect, Orientation};
use std::sync::Arc;

#[derive(Default)]
pub struct ScrollbarController {
    scrollbars: Vec<AsyncScrollbar>,
    // One for each scrollbar, in the same order.
    visibilities: Vec<Visibility>,
    hovered_scrollbar_index: Option<usize>,
    captured_scrollbar_index: Option<usize>,
    thumb_grab_position: f32,
    last_primary_position_of_captured_drag: f32,
    scrollbars_always_shown: bool,
}

#[derive(Default)]
pub struct Drag {
    pub scrollbar_index: usize,
    pub primary_position: f32,
    pub thumb_grab_position: f32,
    // Whether this is the press that began the drag, beside the thumb rather than on it.
    pub is_press_beside_thumb: bool,
}

#[derive(Default)]
pub struct ScrollOffset {
    pub scroll_node_index: SpatialNodeIndex,
    pub scroll_offset: FloatPoint,
}

#[derive(Clone, Default)]
struct Visibility {
    fade: OverlayFade,
    // The scroll offset of the scroller as of the last update, which a scroll changes.
    scroll_offset: Option<FloatPoint>,
    is_held_shown: bool,
    fade_out_time: Option<MonotonicTime>,
    // How far the scrollbar has grown from its thin geometry to its expanded one.
    expansion: OverlayFade,
    // Whether the main thread was last told that the scrollbar has faded out.
    reported_hidden: bool,
}

fn orientation_for_scrollbar(scrollbar: &AsyncScrollbar) -> Orientation {
    if scrollbar.vertical {
        Orientation::Vertical
    } else {
        Orientation::Horizontal
    }
}

// A scroll node index can be given to another scroller by the next display list, so a scrollbar is recognized by the
// stable id of its scroller wherever both display lists name one.
struct ScrollbarIdentity {
    scroller_stable_node_id: Option<AsyncScrollNodeStableID>,
    scroll_node_index: SpatialNodeIndex,
    vertical: bool,
}

fn scrollbar_identity(scrollbar: &AsyncScrollbar) -> ScrollbarIdentity {
    ScrollbarIdentity {
        scroller_stable_node_id: scrollbar.scroller_stable_node_id,
        scroll_node_index: scrollbar.scroll_node_index,
        vertical: scrollbar.vertical,
    }
}

fn scrollbar_identity_at(scrollbars: &[AsyncScrollbar], scrollbar_index: Option<usize>) -> Option<ScrollbarIdentity> {
    Some(scrollbar_identity(scrollbars.get(scrollbar_index?)?))
}

fn scrollbar_has_identity(scrollbar: &AsyncScrollbar, identity: &ScrollbarIdentity) -> bool {
    if scrollbar.vertical != identity.vertical {
        return false;
    }
    if let (Some(scroller), Some(identity)) = (scrollbar.scroller_stable_node_id, identity.scroller_stable_node_id) {
        return scroller == identity;
    }
    scrollbar.scroll_node_index == identity.scroll_node_index
}

fn find_scrollbar_index(scrollbars: &[AsyncScrollbar], identity: &ScrollbarIdentity) -> Option<usize> {
    scrollbars
        .iter()
        .position(|scrollbar| scrollbar_has_identity(scrollbar, identity))
}

// The rects of a scrollbar are in the space of the context it is painted in.
fn position_in_space_of_scrollbar(
    scrollbar: &AsyncScrollbar,
    visual_context_tree: &Arc<VisualContextTree>,
    scroll_state_snapshot: &ScrollStateSnapshot,
    position: FloatPoint,
    clip_behavior: ClipBehavior,
) -> Option<FloatPoint> {
    if !visual_context_tree.context_is_valid(scrollbar.context) {
        return None;
    }
    scroll_state_snapshot.transform_point_for_hit_test(visual_context_tree, scrollbar.context, position, clip_behavior)
}

fn scrollbar_scroll_size(scrollbar: &AsyncScrollbar, expanded: bool) -> f64 {
    if expanded {
        scrollbar.expanded_scroll_size
    } else {
        scrollbar.scroll_size
    }
}

fn translated_thumb_rect(scrollbar: &AsyncScrollbar, scroll_offset: FloatPoint, expanded: bool) -> IntRect {
    let orientation = orientation_for_scrollbar(scrollbar);
    let mut thumb_rect = if expanded {
        scrollbar.expanded_thumb_rect
    } else {
        scrollbar.thumb_rect
    };
    thumb_rect.translate_primary_offset_for_orientation(
        orientation,
        (scroll_offset.primary_offset_for_orientation(orientation) as f64 * scrollbar_scroll_size(scrollbar, expanded))
            as i32,
    );
    thumb_rect
}

impl ScrollbarController {
    // Overlay scrollbars are hidden until their scroller scrolls. A scrollbar stays shown for this long after its
    // scroller last scrolled or the pointer left it, and then fades out.
    pub const SHOWN_DURATION_AFTER_ACTIVITY: Duration = Duration::from_milliseconds(1000);

    pub fn new(scrollbars_always_shown: bool) -> Self {
        Self {
            scrollbars_always_shown,
            ..Default::default()
        }
    }

    pub fn set_scrollbars_always_shown(&mut self, always_shown: bool, now: MonotonicTime) -> bool {
        if self.scrollbars_always_shown == always_shown {
            return false;
        }
        self.scrollbars_always_shown = always_shown;
        for i in 0..self.visibilities.len() {
            let expanded = self.is_expanded(i);
            let visibility = &mut self.visibilities[i];
            visibility.fade.jump_to(1.0);
            visibility.expansion.jump_to(if expanded { 1.0 } else { 0.0 });
            visibility.is_held_shown = expanded;
            visibility.fade_out_time = if always_shown || expanded {
                None
            } else {
                Some(now + Self::SHOWN_DURATION_AFTER_ACTIVITY)
            };
        }
        true
    }

    pub fn clear(&mut self) {
        self.scrollbars.clear();
        self.visibilities.clear();
        self.hovered_scrollbar_index = None;
        self.captured_scrollbar_index = None;
        self.thumb_grab_position = 0.0;
        self.last_primary_position_of_captured_drag = 0.0;
    }

    pub fn set_scrollbars(&mut self, scrollbars: &[AsyncScrollbar]) {
        let hovered_scrollbar_identity = scrollbar_identity_at(&self.scrollbars, self.hovered_scrollbar_index);
        let captured_scrollbar_identity = scrollbar_identity_at(&self.scrollbars, self.captured_scrollbar_index);

        let mut visibilities = Vec::with_capacity(scrollbars.len());
        for scrollbar in scrollbars {
            let previous_index = find_scrollbar_index(&self.scrollbars, &scrollbar_identity(scrollbar));
            visibilities
                .push(previous_index.map_or_else(Visibility::default, |index| self.visibilities[index].clone()));
        }

        self.scrollbars = scrollbars.to_vec();
        self.visibilities = visibilities;
        self.hovered_scrollbar_index = hovered_scrollbar_identity
            .and_then(|identity| find_scrollbar_index(&self.scrollbars, &identity))
            .filter(|&index| !self.scrollbars[index].ignores_pointer_input);
        self.captured_scrollbar_index =
            captured_scrollbar_identity.and_then(|identity| find_scrollbar_index(&self.scrollbars, &identity));
        if self.captured_scrollbar_index.is_none() {
            self.thumb_grab_position = 0.0;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.scrollbars.is_empty()
    }
    pub fn scrollbars(&self) -> &[AsyncScrollbar] {
        &self.scrollbars
    }
    pub fn has_captured_scrollbar(&self) -> bool {
        self.captured_scrollbar_index.is_some()
    }
    pub fn captured_scrollbar_index(&self) -> Option<usize> {
        self.captured_scrollbar_index
    }
    // Whether the scrollbar is shown, rather than hidden until its scroller next scrolls.
    pub fn is_shown(&self, scrollbar_index: usize) -> bool {
        self.opacity(scrollbar_index) > 0.0
    }

    // The main thread still takes the mouse events of a drag that holds a scrollbar of an element, but none of a drag that
    // holds a scrollbar of the viewport. The context is the one this controller belongs to.
    pub fn captured_scrollbar_the_page_takes(
        &self,
        context_id: CompositorContextId,
    ) -> Option<ScrollbarDraggedByCompositor> {
        let scrollbar = self.scrollbars.get(self.captured_scrollbar_index?)?;
        if scrollbar.scrolls_viewport || scrollbar.scroller_stable_node_id.is_none() {
            return None;
        }
        Some(ScrollbarDraggedByCompositor {
            context_id,
            scroller_stable_node_id: scrollbar.scroller_stable_node_id?,
        })
    }

    // A scrollbar takes the pointer inside the rect of the scrollbar as it is presented now, and only with nothing that
    // takes pointer input painted over it there. A scrollbar that has faded out takes none, as the main thread passes it
    // by.
    pub fn hit_test_scrollbar(
        &self,
        async_scroll_tree: &AsyncScrollTree,
        visual_context_tree: &Arc<VisualContextTree>,
        scroll_state_snapshot: &ScrollStateSnapshot,
        position: FloatPoint,
    ) -> Option<usize> {
        self.scrollbar_at(
            async_scroll_tree,
            visual_context_tree,
            scroll_state_snapshot,
            position,
            false,
        )
    }

    // The scrollbar that the pointer hovers, which can be one that has faded out: Hovering shows it.
    pub fn hit_test_scrollbar_for_hover(
        &self,
        async_scroll_tree: &AsyncScrollTree,
        visual_context_tree: &Arc<VisualContextTree>,
        scroll_state_snapshot: &ScrollStateSnapshot,
        position: FloatPoint,
    ) -> Option<usize> {
        self.scrollbar_at(
            async_scroll_tree,
            visual_context_tree,
            scroll_state_snapshot,
            position,
            true,
        )
    }

    fn scrollbar_at(
        &self,
        async_scroll_tree: &AsyncScrollTree,
        visual_context_tree: &Arc<VisualContextTree>,
        scroll_state_snapshot: &ScrollStateSnapshot,
        position: FloatPoint,
        includes_hidden_scrollbars: bool,
    ) -> Option<usize> {
        for (i, scrollbar) in self.scrollbars.iter().enumerate().rev() {
            if scrollbar.ignores_pointer_input
                || scrollbar.scroller_stable_node_id.is_none()
                || (!includes_hidden_scrollbars && !self.is_shown(i))
            {
                continue;
            }
            if async_scroll_tree
                .scroll_offset_for_node(scrollbar.scroll_node_index, scroll_state_snapshot)
                .is_none()
            {
                continue;
            }

            let Some(position_in_scrollbar_space) = position_in_space_of_scrollbar(
                scrollbar,
                visual_context_tree,
                scroll_state_snapshot,
                position,
                ClipBehavior::Respect,
            ) else {
                continue;
            };
            let presented_scrollbar_rect = if self.expansion(i) > 0.0 {
                scrollbar.expanded_gutter_rect
            } else {
                scrollbar.track_rect
            };
            if !presented_scrollbar_rect
                .to_float()
                .contains_point(position_in_scrollbar_space)
            {
                continue;
            }

            if async_scroll_tree.is_covered_by_hit_test_target_painted_after(
                scrollbar.paint_order_index,
                visual_context_tree,
                scroll_state_snapshot,
                position,
            ) {
                return None;
            }
            return Some(i);
        }
        None
    }

    pub fn begin_drag(
        &mut self,
        async_scroll_tree: &AsyncScrollTree,
        visual_context_tree: &Arc<VisualContextTree>,
        scroll_state_snapshot: &ScrollStateSnapshot,
        position: FloatPoint,
    ) -> Option<Drag> {
        let scrollbar_index =
            self.hit_test_scrollbar(async_scroll_tree, visual_context_tree, scroll_state_snapshot, position)?;
        // INTEROP: A scrollbar that has faded out takes no press, as in Chromium.
        if self.opacity(scrollbar_index) <= 0.0 {
            return None;
        }

        let scrollbar = &self.scrollbars[scrollbar_index];
        let scroll_offset =
            async_scroll_tree.scroll_offset_for_node(scrollbar.scroll_node_index, scroll_state_snapshot);
        assert!(scroll_offset.is_some());
        let position_in_scrollbar_space = position_in_space_of_scrollbar(
            scrollbar,
            visual_context_tree,
            scroll_state_snapshot,
            position,
            ClipBehavior::Respect,
        );
        assert!(position_in_scrollbar_space.is_some());

        let orientation = orientation_for_scrollbar(scrollbar);
        // A successful press captures and expands the scrollbar before its drag delta is applied.
        let expanded = true;
        let thumb_rect = translated_thumb_rect(scrollbar, scroll_offset.unwrap(), expanded);
        let thumb_hit_rect = thumb_rect.to_float();

        let primary_position = position_in_scrollbar_space
            .unwrap()
            .primary_offset_for_orientation(orientation);
        let position_is_along_thumb = if orientation == Orientation::Vertical {
            thumb_hit_rect.contains_vertically(primary_position)
        } else {
            thumb_hit_rect.contains_horizontally(primary_position)
        };
        let thumb_grab_position = if position_is_along_thumb {
            primary_position - thumb_rect.primary_offset_for_orientation(orientation) as f32
        } else {
            let gutter_rect = scrollbar.expanded_gutter_rect;
            let thumb_size = thumb_rect.primary_size_for_orientation(orientation) as f32;
            let gutter_start = gutter_rect.primary_offset_for_orientation(orientation) as f32;
            let gutter_size = gutter_rect.primary_size_for_orientation(orientation) as f32;
            let offset_relative_to_gutter = primary_position - gutter_start;
            max(
                min(offset_relative_to_gutter, thumb_size / 2.0),
                offset_relative_to_gutter - gutter_size + thumb_size,
            )
        };

        self.captured_scrollbar_index = Some(scrollbar_index);
        self.hovered_scrollbar_index = Some(scrollbar_index);
        self.thumb_grab_position = thumb_grab_position;
        self.last_primary_position_of_captured_drag = primary_position;
        Some(Drag {
            scrollbar_index,
            primary_position,
            thumb_grab_position,
            is_press_beside_thumb: !position_is_along_thumb,
        })
    }

    // A drag usually leaves the clip of its scrollbar, and the spaces above the scrollbar may move while it lasts, so the
    // position is mapped anew for every event without regard to clips. A position that cannot be mapped moves nothing.
    fn primary_position_of_captured_drag(
        &mut self,
        visual_context_tree: &Arc<VisualContextTree>,
        scroll_state_snapshot: &ScrollStateSnapshot,
        position: FloatPoint,
    ) -> f32 {
        if let Some(scrollbar) = self
            .captured_scrollbar_index
            .and_then(|index| self.scrollbars.get(index))
            && let Some(position_in_scrollbar_space) = position_in_space_of_scrollbar(
                scrollbar,
                visual_context_tree,
                scroll_state_snapshot,
                position,
                ClipBehavior::Ignore,
            )
        {
            self.last_primary_position_of_captured_drag =
                position_in_scrollbar_space.primary_offset_for_orientation(orientation_for_scrollbar(scrollbar));
        }
        self.last_primary_position_of_captured_drag
    }

    pub fn captured_drag(
        &mut self,
        visual_context_tree: &Arc<VisualContextTree>,
        scroll_state_snapshot: &ScrollStateSnapshot,
        position: FloatPoint,
    ) -> Option<Drag> {
        let scrollbar_index = self.captured_scrollbar_index?;
        let primary_position =
            self.primary_position_of_captured_drag(visual_context_tree, scroll_state_snapshot, position);
        Some(Drag {
            scrollbar_index,
            primary_position,
            thumb_grab_position: self.thumb_grab_position,
            ..Default::default()
        })
    }

    pub fn release_captured_drag(
        &mut self,
        visual_context_tree: &Arc<VisualContextTree>,
        scroll_state_snapshot: &ScrollStateSnapshot,
        position: FloatPoint,
    ) -> Option<Drag> {
        let scrollbar_index = self.captured_scrollbar_index?;
        let thumb_grab_position = self.thumb_grab_position;
        let primary_position =
            self.primary_position_of_captured_drag(visual_context_tree, scroll_state_snapshot, position);
        self.captured_scrollbar_index = None;
        self.thumb_grab_position = 0.0;
        Some(Drag {
            scrollbar_index,
            primary_position,
            thumb_grab_position,
            ..Default::default()
        })
    }

    pub fn set_hovered_scrollbar(&mut self, scrollbar_index: Option<usize>) -> bool {
        if self.hovered_scrollbar_index == scrollbar_index {
            return false;
        }
        self.hovered_scrollbar_index = scrollbar_index;
        true
    }

    pub fn scroll_offset_for_drag(
        &self,
        async_scroll_tree: &AsyncScrollTree,
        scroll_state_snapshot: &ScrollStateSnapshot,
        drag: &Drag,
    ) -> Option<ScrollOffset> {
        let scrollbar = self.scrollbars.get(drag.scrollbar_index)?;
        let expanded = self.is_expanded(drag.scrollbar_index);
        let scroll_size = scrollbar_scroll_size(scrollbar, expanded);
        if scroll_size == 0.0 {
            return None;
        }

        let current_scroll_offset =
            async_scroll_tree.scroll_offset_for_node(scrollbar.scroll_node_index, scroll_state_snapshot)?;
        let orientation = orientation_for_scrollbar(scrollbar);
        let thumb_rect = if expanded {
            scrollbar.expanded_thumb_rect
        } else {
            scrollbar.thumb_rect
        };
        let zero_offset_thumb_position = thumb_rect.primary_offset_for_orientation(orientation) as f32;
        let min_thumb_position = zero_offset_thumb_position + scrollbar.min_scroll_offset * scroll_size as f32;
        let max_thumb_position = zero_offset_thumb_position + scrollbar.max_scroll_offset * scroll_size as f32;
        if min_thumb_position.is_nan() || max_thumb_position.is_nan() || max_thumb_position < min_thumb_position {
            return None;
        }
        let target_thumb_position =
            (drag.primary_position - drag.thumb_grab_position).clamp(min_thumb_position, max_thumb_position);
        let mut target_scroll_offset = (target_thumb_position - zero_offset_thumb_position) / scroll_size as f32;
        // A thumb at either end of its track scrolls exactly to that end, whatever rounding the division above suffers.
        if target_thumb_position == min_thumb_position {
            target_scroll_offset = scrollbar.min_scroll_offset;
        } else if target_thumb_position == max_thumb_position {
            target_scroll_offset = scrollbar.max_scroll_offset;
        }

        let mut scroll_offset = current_scroll_offset;
        scroll_offset.set_primary_offset_for_orientation(orientation, target_scroll_offset);
        Some(ScrollOffset {
            scroll_node_index: scrollbar.scroll_node_index,
            scroll_offset,
        })
    }

    // Which way a press beside the thumb pages: -1 or 1 toward the pointer from where the thumb is at the given scroll
    // offset, or 0 when the thumb is under the pointer.
    pub fn paging_direction(&self, scrollbar_index: usize, primary_position: f32, scroll_offset: FloatPoint) -> i32 {
        let Some(scrollbar) = self.scrollbars.get(scrollbar_index) else {
            return 0;
        };
        let orientation = orientation_for_scrollbar(scrollbar);
        let thumb_rect = translated_thumb_rect(scrollbar, scroll_offset, self.is_expanded(scrollbar_index));
        if primary_position < thumb_rect.primary_offset_for_orientation(orientation) as f32 {
            return -1;
        }
        if primary_position
            >= (thumb_rect.primary_offset_for_orientation(orientation)
                + thumb_rect.primary_size_for_orientation(orientation)) as f32
        {
            return 1;
        }
        0
    }

    // Shows each scrollbar whose scroller scrolled since the last call, keeps a shown scrollbar that is hovered or
    // dragged shown, and starts the wait before a scrollbar that is no longer hovered or dragged fades out. A hovered or
    // dragged scrollbar that is shown grows to its expanded geometry, and keeps it until it has faded out.
    pub fn update_visibility(&mut self, scroll_state_snapshot: &ScrollStateSnapshot, now: MonotonicTime) {
        for i in 0..self.scrollbars.len() {
            let expanded = self.is_expanded(i);
            let visibility = &mut self.visibilities[i];
            let scrollbar = &self.scrollbars[i];
            let scroll_offset = scroll_state_snapshot.device_offset_for_index(scrollbar.scroll_node_index);
            let scrolled = visibility.scroll_offset.is_some_and(|offset| offset != scroll_offset);
            visibility.scroll_offset = Some(scroll_offset);

            if self.scrollbars_always_shown {
                visibility.fade.jump_to(1.0);
                visibility.expansion.jump_to(if expanded { 1.0 } else { 0.0 });
                visibility.is_held_shown = expanded;
                visibility.fade_out_time = None;
                continue;
            }

            let was_held_shown = visibility.is_held_shown;
            visibility.is_held_shown = expanded;
            if visibility.is_held_shown {
                visibility.fade.jump_to(1.0);
                visibility.fade_out_time = None;
                visibility.expansion.fade_to(1.0, now);
                continue;
            }
            if scrolled {
                visibility.fade.jump_to(1.0);
            }
            if scrolled || was_held_shown {
                visibility.fade_out_time = Some(now + Self::SHOWN_DURATION_AFTER_ACTIVITY);
            }
        }
    }

    // When the next scrollbar starts to fade out.
    pub fn next_fade_out_time(&self) -> Option<MonotonicTime> {
        self.visibilities
            .iter()
            .filter_map(|visibility| visibility.fade_out_time)
            .min()
    }

    // The scrollbars that faded out or were shown again since the last call. The main thread hit tests the scrollbars
    // too, and passes by the ones that have faded out.
    pub fn take_visibility_changes(&mut self) -> Vec<OverlayScrollbarVisibility> {
        let mut changes = Vec::new();
        for i in 0..self.scrollbars.len() {
            let hidden = self.opacity(i) <= 0.0;
            let scrollbar = &self.scrollbars[i];
            let visibility = &mut self.visibilities[i];
            let Some(scroller_stable_node_id) = scrollbar.scroller_stable_node_id else {
                continue;
            };
            if hidden == visibility.reported_hidden {
                continue;
            }
            visibility.reported_hidden = hidden;
            changes.push(OverlayScrollbarVisibility {
                scroller_stable_node_id,
                vertical: scrollbar.vertical,
                hidden,
            });
        }
        changes
    }

    pub fn fades_need_frame(&self, now: MonotonicTime) -> bool {
        self.visibilities.iter().any(|visibility| {
            visibility.fade.is_fading()
                || visibility.expansion.is_fading()
                || visibility.fade_out_time.is_some_and(|time| time <= now)
        })
    }

    // Advances the fades to a frame, and answers whether any scrollbar changed. The frame finds what changed in the
    // content hashes of the records of the scrollbars.
    pub fn advance_fades(&mut self, frame_time: MonotonicTime) -> bool {
        let mut some_scrollbar_changed = false;
        for visibility in &mut self.visibilities {
            if visibility.fade_out_time.is_some_and(|time| time <= frame_time) {
                visibility.fade_out_time = None;
                visibility.fade.fade_to(0.0, frame_time);
            }
            let mut changed = visibility.fade.advance_to(frame_time);
            // A scrollbar that has faded out is thin again when it is next shown.
            if visibility.fade.opacity() <= 0.0 {
                visibility.expansion.jump_to(0.0);
            }
            changed |= visibility.expansion.advance_to(frame_time);
            some_scrollbar_changed |= changed;
        }
        some_scrollbar_changed
    }
}

fn interpolated_rect(from: IntRect, to: IntRect, progress: f32) -> FloatRect {
    let interpolate = |from: i32, to: i32| from as f32 + (to - from) as f32 * progress;
    FloatRect::new(
        interpolate(from.x, to.x),
        interpolate(from.y, to.y),
        interpolate(from.width, to.width),
        interpolate(from.height, to.height),
    )
}

impl ScrollbarController {
    pub fn scrollbars_of_frame(&self, scroll_state_snapshot: &ScrollStateSnapshot) -> Vec<ScrollbarShownByFrame> {
        let mut scrollbars_of_frame = Vec::with_capacity(self.scrollbars.len());
        for (i, scrollbar) in self.scrollbars.iter().enumerate() {
            let progress = self.expansion(i);
            let device_offset = scroll_state_snapshot.device_offset_for_index(scrollbar.scroll_node_index);
            let scroll_offset = FloatPoint {
                x: -device_offset.x,
                y: -device_offset.y,
            };
            let mut thin_thumb_rect = thumb_rect_kept_inside_track(
                translated_thumb_rect(scrollbar, scroll_offset, false),
                scrollbar.track_rect,
                scrollbar.vertical,
            );
            let mut expanded_thumb_rect = thumb_rect_kept_inside_track(
                translated_thumb_rect(scrollbar, scroll_offset, true),
                scrollbar.expanded_gutter_rect,
                scrollbar.vertical,
            );
            // An empty thumb has nothing to grow from or to.
            if thin_thumb_rect.is_empty() {
                thin_thumb_rect = expanded_thumb_rect;
            }
            if expanded_thumb_rect.is_empty() {
                expanded_thumb_rect = thin_thumb_rect;
            }

            scrollbars_of_frame.push(ScrollbarShownByFrame {
                scroll_node_index: scrollbar.scroll_node_index,
                vertical: scrollbar.vertical,
                gutter_rect: interpolated_rect(scrollbar.track_rect, scrollbar.expanded_gutter_rect, progress),
                thumb_rect: interpolated_rect(thin_thumb_rect, expanded_thumb_rect, progress),
                expansion: progress,
                opacity: self.opacity(i),
            });
        }
        scrollbars_of_frame
    }

    fn is_expanded(&self, scrollbar_index: usize) -> bool {
        self.hovered_scrollbar_index == Some(scrollbar_index) || self.captured_scrollbar_index == Some(scrollbar_index)
    }

    fn opacity(&self, scrollbar_index: usize) -> f32 {
        if self.scrollbars_always_shown {
            return 1.0;
        }
        self.visibilities
            .get(scrollbar_index)
            .map_or(0.0, |visibility| visibility.fade.opacity())
    }

    fn expansion(&self, scrollbar_index: usize) -> f32 {
        if self.scrollbars_always_shown {
            return if self.is_expanded(scrollbar_index) { 1.0 } else { 0.0 };
        }
        self.visibilities
            .get(scrollbar_index)
            .map_or(0.0, |visibility| visibility.expansion.opacity())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libcompositing_rust::visual_context::VISUAL_VIEWPORT_NODE_INDEX;

    #[test]
    fn always_shown_scrollbars_show_at_once_and_fade_after_disabling() {
        let snapshot = ScrollStateSnapshot::from_device_offsets(vec![FloatPoint::default()]);
        let mut controller = ScrollbarController::new(false);
        controller.set_scrollbars(&[AsyncScrollbar {
            scroll_node_index: VISUAL_VIEWPORT_NODE_INDEX,
            track_rect: IntRect::new(90, 0, 10, 100),
            expanded_gutter_rect: IntRect::new(86, 0, 14, 100),
            vertical: true,
            ..Default::default()
        }]);
        let now = MonotonicTime::from_nanoseconds(1_000_000_000);
        controller.update_visibility(&snapshot, now);
        assert!(!controller.is_shown(0));

        // Turning the mode on shows the scrollbar at once, so it takes pointer input, and nothing fades it out.
        assert!(controller.set_scrollbars_always_shown(true, now));
        assert!(controller.is_shown(0));
        assert_eq!(controller.next_fade_out_time(), None);

        // Turning it off lets the scrollbar fade as after activity.
        assert!(controller.set_scrollbars_always_shown(false, now));
        let fade_start = now + ScrollbarController::SHOWN_DURATION_AFTER_ACTIVITY;
        assert_eq!(controller.next_fade_out_time(), Some(fade_start));
        assert!(!controller.set_scrollbars_always_shown(false, fade_start));
        controller.update_visibility(&snapshot, fade_start);
        controller.advance_fades(fade_start);
        assert!(controller.is_shown(0));
        controller.advance_fades(fade_start + OverlayFade::DURATION);
        assert!(!controller.is_shown(0));
    }

    #[test]
    fn hovering_a_hidden_scrollbar_shows_it_until_the_pointer_leaves() {
        let snapshot = ScrollStateSnapshot::from_device_offsets(vec![FloatPoint::default()]);
        let mut controller = ScrollbarController::new(false);
        controller.set_scrollbars(&[AsyncScrollbar {
            scroll_node_index: VISUAL_VIEWPORT_NODE_INDEX,
            track_rect: IntRect::new(90, 0, 10, 100),
            expanded_gutter_rect: IntRect::new(86, 0, 14, 100),
            vertical: true,
            ..Default::default()
        }]);
        let now = MonotonicTime::from_nanoseconds(1_000_000_000);
        controller.update_visibility(&snapshot, now);
        assert!(!controller.is_shown(0));

        controller.set_hovered_scrollbar(Some(0));
        controller.update_visibility(&snapshot, now);
        assert!(controller.is_shown(0));
        assert_eq!(controller.next_fade_out_time(), None);

        let left = now + ScrollbarController::SHOWN_DURATION_AFTER_ACTIVITY;
        controller.set_hovered_scrollbar(None);
        controller.update_visibility(&snapshot, left);
        let fade_start = left + ScrollbarController::SHOWN_DURATION_AFTER_ACTIVITY;
        assert_eq!(controller.next_fade_out_time(), Some(fade_start));
        controller.advance_fades(fade_start);
        controller.advance_fades(fade_start + OverlayFade::DURATION);
        assert!(!controller.is_shown(0));
    }

    #[test]
    fn a_hovered_scrollbar_that_stops_taking_pointer_input_is_no_longer_hovered() {
        let scrollbar = AsyncScrollbar {
            scroll_node_index: VISUAL_VIEWPORT_NODE_INDEX,
            track_rect: IntRect::new(90, 0, 10, 100),
            expanded_gutter_rect: IntRect::new(86, 0, 14, 100),
            vertical: true,
            ..Default::default()
        };
        let mut controller = ScrollbarController::new(false);
        controller.set_scrollbars(std::slice::from_ref(&scrollbar));
        controller.set_hovered_scrollbar(Some(0));
        assert!(controller.is_expanded(0));

        controller.set_scrollbars(&[AsyncScrollbar {
            ignores_pointer_input: true,
            ..scrollbar
        }]);
        assert!(!controller.is_expanded(0));
    }
}
