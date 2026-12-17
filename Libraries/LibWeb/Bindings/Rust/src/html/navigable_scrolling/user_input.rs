/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The scrolls of the keys the user presses and of the wheel steps the compositor leaves to the page.

use core::ptr::NonNull;

use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixels};
use libcompositing_rust::scrolling::ScrollAnimationKind;
use libcompositing_rust::scrolling::scroll_snap_selection::SnapSelectionStrategyType;
use libweb_rust::dom::cssom_view::{KeyScroll, ScrollBox, ScrollLayoutUpdate};
use libweb_rust::dom::node::NodeCell;
use smallvec::SmallVec;

use super::{
    NavigableScrolling, ScrollBehavior, ScrollKind, UserScrollGestureHold, UserScrollInput, on_main_thread, point,
};

// FIXME: Implement scroll by line and by page instead of approximating the behavior of other browsers.
const ARROW_KEY_SCROLL_DISTANCE: i64 = 100;

/// Lends the hold of the held scroll key to the input being handled until it is dropped.
struct LentHold<'a> {
    scrolling: &'a NavigableScrolling,
    previous_hold: Option<NonNull<UserScrollGestureHold>>,
}

impl Drop for LentHold<'_> {
    fn drop(&mut self) {
        let input = self.scrolling.input.get();
        self.scrolling.input.set(UserScrollInput {
            hold: self.previous_hold,
            ..input
        });
    }
}

/// The boxes of the layout of `document` that a key scrolls.
struct KeyScrollBoxes<'a> {
    scrolling: &'a NavigableScrolling,
    document: &'a NodeCell,
    scroll_target: Option<&'a NodeCell>,
}

impl<'a> KeyScrollBoxes<'a> {
    fn layout_box(&self, node: &NodeCell) -> Option<ScrollBox<'a>> {
        ScrollBox::of_node(on_main_thread(), self.document, node)
    }

    /// The box of the scroll target, or of the document where it has none, with the layout brought up to date.
    fn layout_box_keys_scroll_from(&self) -> Option<ScrollBox<'a>> {
        cssom_view_update_layout(self.document);
        self.scroll_target
            .and_then(|target| self.layout_box(target))
            .or_else(|| self.layout_box(self.document))
    }

    /// The first box of the scroll chain of a continued scroll step by `delta` from the box keys scroll that the step
    /// moves.
    fn scrolling_box_for_key_input(&self, delta: CssPixelPoint) -> Option<ScrollBox<'a>> {
        let target = self.layout_box_keys_scroll_from()?;
        self.scrolling
            .scroll_chain_for_continued_scroll_step(target, delta)
            .into_iter()
            .find(|scrolling_box| {
                self.scrolling
                    .continued_scroll_step_moves(*scrolling_box, delta, ScrollAnimationKind::Keyboard)
            })
    }

    /// The viewport is the last scroller a key scrolls. It is not offered a scroll that a box inside it keeps to itself.
    fn viewport_is_in_scroll_chain_for_key_input(&self, delta: CssPixelPoint) -> bool {
        let Some(target) = self.layout_box_keys_scroll_from() else {
            return true;
        };
        box_ending_scroll_chain(target, delta).is_none_or(ScrollBox::is_viewport)
    }
}

fn cssom_view_update_layout(document: &NodeCell) {
    libweb_rust::dom::cssom_view::update_layout_for_scroll(on_main_thread(), document, ScrollLayoutUpdate::KeyScroll);
}

// https://drafts.csswg.org/css-overscroll-1/#overscroll-behavior-properties
// This property must be applied to all scrolling methods supported by the user agent.
fn box_ending_scroll_chain(start: ScrollBox<'_>, delta: CssPixelPoint) -> Option<ScrollBox<'_>> {
    start.box_ending_scroll_chain(delta.x.to_double(), delta.y.to_double())
}

/// The boxes of the containing block chain from `start` on, which ends at `end` if it is in the chain.
fn containing_block_chain<'a>(start: ScrollBox<'a>, end: Option<ScrollBox<'a>>) -> impl Iterator<Item = ScrollBox<'a>> {
    let mut next = Some(start);
    core::iter::from_fn(move || {
        let current = next?;
        next = if end.is_some_and(|end| end.slot == current.slot) {
            None
        } else {
            current.containing_block()
        };
        Some(current)
    })
}

impl NavigableScrolling {
    /// Holds each box the key scrolls until it is released, and lends that hold to the input being handled.
    fn hold_scroll_gesture_until_key_release(&self, key: u32, intent: SnapSelectionStrategyType) -> LentHold<'_> {
        let hold = {
            let mut state = self.state.borrow_mut();
            state.held_scroll_key = Some(key);
            let hold = state
                .scroll_key_gesture_hold
                .get_or_insert_with(|| UserScrollGestureHold::new(self.this(), true));
            NonNull::from(&**hold)
        };
        let input = self.input.get();
        self.input.set(UserScrollInput {
            hold: Some(hold),
            intent,
        });
        LentHold {
            scrolling: self,
            previous_hold: input.hold,
        }
    }

    pub(super) fn release_held_scroll_key(&self) {
        let hold = {
            let mut state = self.state.borrow_mut();
            state.held_scroll_key = None;
            state.scroll_key_gesture_hold.take()
        };
        drop(hold);
    }

    /// The boxes a continued scroll step is offered to, from the innermost. Each box is measured from where its user
    /// scroll of the given kind in flight is headed, as the step that continues that scroll measures it, so a box
    /// already headed for its extent passes the step on to an ancestor. No box around the box ending the scroll chain
    /// is offered the step, and neither is a viewport whose visual viewport pans by it.
    fn scroll_chain_for_continued_scroll_step<'a>(
        &self,
        target: ScrollBox<'a>,
        delta: CssPixelPoint,
    ) -> SmallVec<[ScrollBox<'a>; 8]> {
        containing_block_chain(target, box_ending_scroll_chain(target, delta))
            .take_while(|scrolling_box| !scrolling_box.is_viewport() || !self.visual_viewport_pans_by(delta))
            .collect()
    }

    fn visual_viewport_pans_by(&self, delta: CssPixelPoint) -> bool {
        let Some(document) = self.active_document() else {
            return false;
        };
        let visual_viewport = document.visual_viewport();
        let viewport_rect = visual_viewport.viewport_rect();
        let (delta_x, delta_y) = (delta.x.to_double(), delta.y.to_double());
        let (offset_left, offset_top) = (visual_viewport.offset_left_value(), visual_viewport.offset_top_value());
        let maximum_offset_left = viewport_rect.width.to_double() - visual_viewport.width_value();
        let maximum_offset_top = viewport_rect.height.to_double() - visual_viewport.height_value();
        (delta_x < 0.0 && offset_left > 0.0)
            || (delta_x > 0.0 && offset_left < maximum_offset_left)
            || (delta_y < 0.0 && offset_top > 0.0)
            || (delta_y > 0.0 && offset_top < maximum_offset_top)
    }

    /// Scrolls the first box of the containing block chain from `start` that the delta moves, up to `end`, and answers
    /// that box.
    fn scroll_containing_block_chain_smoothly<'a>(
        &self,
        start: ScrollBox<'a>,
        end: Option<ScrollBox<'a>>,
        delta: CssPixelPoint,
        scroll_kind: ScrollKind,
        animation_kind: ScrollAnimationKind,
    ) -> Option<ScrollBox<'a>> {
        containing_block_chain(start, end).find(|scrolling_box| {
            self.scroll_scrolling_box_by_delta(*scrolling_box, delta, scroll_kind, animation_kind)
        })
    }

    /// The step of a page key: most of the scrollport's height, keeping a little of what was in view.
    fn page_scroll_distance_for_key_input(&self, scrolling_box: Option<ScrollBox<'_>>) -> CssPixels {
        let height = match scrolling_box.filter(|scrolling_box| !scrolling_box.is_viewport()) {
            Some(scrolling_box) => scrolling_box.absolute_padding_box_rect().height,
            None => self.facts().viewport_rect.height,
        };
        // A scrollport with no height still moves by a pixel, so a page key never leaves it stuck.
        height
            .scaled(0.875)
            .max(height - CssPixels::from_integer(40))
            .max(CssPixels::from_integer(1))
    }

    /// The default action of a key that scrolls `document`, the active document, from `scroll_target`, where nothing
    /// else takes the key.
    pub(super) fn scroll_for_key(
        &self,
        document: &NodeCell,
        scroll_target: Option<&NodeCell>,
        key: u32,
        scroll: KeyScroll,
    ) {
        let boxes = KeyScrollBoxes {
            scrolling: self,
            document,
            scroll_target,
        };
        let arrow = CssPixels::from_integer(ARROW_KEY_SCROLL_DISTANCE);
        let zero = CssPixels::default();
        let extent = CssPixels::from_raw(i32::MAX);
        match scroll {
            KeyScroll::Up => self.scroll_by_for_key_input(&boxes, key, point(zero, -arrow)),
            KeyScroll::Down => self.scroll_by_for_key_input(&boxes, key, point(zero, arrow)),
            KeyScroll::Left => self.scroll_by_for_key_input(&boxes, key, point(-arrow, zero)),
            KeyScroll::Right => self.scroll_by_for_key_input(&boxes, key, point(arrow, zero)),
            KeyScroll::PageUp => self.scroll_by_page_for_key_input(&boxes, key, true),
            KeyScroll::PageDown => self.scroll_by_page_for_key_input(&boxes, key, false),
            // https://drafts.csswg.org/css-scroll-snap-1/#scroll-types
            // Scrolling to the beginning or end is an absolute scroll.
            KeyScroll::ToTheBeginning => self.scroll_to_extent_for_key_input(&boxes, key, -extent),
            KeyScroll::ToTheEnd => self.scroll_to_extent_for_key_input(&boxes, key, extent),
        }
    }

    fn scroll_by_for_key_input(&self, boxes: &KeyScrollBoxes<'_>, key: u32, delta: CssPixelPoint) {
        let intent = SnapSelectionStrategyType::Direction;
        let _key_holds_boxes_it_scrolls = self.hold_scroll_gesture_until_key_release(key, intent);
        if let Some(target) = boxes.layout_box_keys_scroll_from()
            && let Some(scrolling_box) = self
                .scroll_chain_for_continued_scroll_step(target, delta)
                .into_iter()
                .find(|scrolling_box| {
                    self.continued_scroll_step_moves(*scrolling_box, delta, ScrollAnimationKind::Keyboard)
                })
            && self.perform_a_scroll_step_for_key_input(scrolling_box, delta, intent)
        {
            return;
        }
        if !boxes.viewport_is_in_scroll_chain_for_key_input(delta) {
            return;
        }
        self.scroll_viewport_by_delta(
            delta,
            ScrollBehavior::Smooth,
            ScrollKind::Relative,
            ScrollAnimationKind::Keyboard,
        );
    }

    fn scroll_by_page_for_key_input(&self, boxes: &KeyScrollBoxes<'_>, key: u32, backward: bool) {
        let intent = SnapSelectionStrategyType::EndPositionAndDirection;
        let _key_holds_boxes_it_scrolls = self.hold_scroll_gesture_until_key_release(key, intent);
        let direction = CssPixels::from_integer(if backward { -1 } else { 1 });
        if let Some(scrolling_box) = boxes.scrolling_box_for_key_input(point(CssPixels::default(), direction)) {
            let delta = point(
                CssPixels::default(),
                direction * self.page_scroll_distance_for_key_input(Some(scrolling_box)),
            );
            if self.continued_scroll_step_moves(scrolling_box, delta, ScrollAnimationKind::Keyboard)
                && self.perform_a_scroll_step_for_key_input(scrolling_box, delta, intent)
            {
                return;
            }
        }
        let delta = point(
            CssPixels::default(),
            direction * self.page_scroll_distance_for_key_input(None),
        );
        if !boxes.viewport_is_in_scroll_chain_for_key_input(delta) {
            return;
        }
        self.scroll_viewport_by_delta(
            delta,
            ScrollBehavior::Smooth,
            ScrollKind::Relative,
            ScrollAnimationKind::Keyboard,
        );
    }

    fn scroll_to_extent_for_key_input(&self, boxes: &KeyScrollBoxes<'_>, key: u32, delta_y: CssPixels) {
        let intent = SnapSelectionStrategyType::EndPosition;
        let _key_holds_boxes_it_scrolls = self.hold_scroll_gesture_until_key_release(key, intent);
        let delta = point(CssPixels::default(), delta_y);
        if let Some(scrolling_box) = boxes.scrolling_box_for_key_input(delta)
            && self.perform_a_snapped_scroll_for_key_input(scrolling_box, delta, intent, ScrollKind::Absolute)
        {
            return;
        }
        if let Some(scroll_target) = boxes.scroll_target {
            cssom_view_update_layout(boxes.document);
            if let Some(target) = boxes.layout_box(scroll_target)
                && self
                    .scroll_containing_block_chain_smoothly(
                        target,
                        box_ending_scroll_chain(target, delta),
                        delta,
                        ScrollKind::Absolute,
                        ScrollAnimationKind::Keyboard,
                    )
                    .is_some()
            {
                return;
            }
        }
        if !boxes.viewport_is_in_scroll_chain_for_key_input(delta) {
            return;
        }
        self.scroll_viewport_by_delta(
            delta,
            ScrollBehavior::Smooth,
            ScrollKind::Absolute,
            ScrollAnimationKind::Keyboard,
        );
    }

    /// Scrolls by a wheel step from the box `start` that the compositor knows no scroller for, as a scroll from script
    /// would. Sets `performed_default_action` when the chain scrolled, and to the outcome of a viewport scroll.
    pub(super) fn scroll_by_wheel_step(
        &self,
        start: ScrollBox<'_>,
        viewport: Option<ScrollBox<'_>>,
        delta_x: f64,
        delta_y: f64,
        performed_default_action: &mut bool,
    ) {
        let delta = point(
            CssPixels::nearest_value_for(delta_x),
            CssPixels::nearest_value_for(delta_y),
        );
        let end = start.box_ending_scroll_chain(delta_x, delta_y);
        if self
            .scroll_containing_block_chain_smoothly(start, end, delta, ScrollKind::Relative, ScrollAnimationKind::Wheel)
            .is_some()
        {
            *performed_default_action = true;
            return;
        }
        if end.is_some_and(|end| !end.is_viewport()) {
            return;
        }
        // NB: The viewport scrolls only along the axes a wheel scrolls it along, as the compositor would.
        let Some(facts) = viewport.map(ScrollBox::facts) else {
            return;
        };
        let zero = CssPixels::default();
        let viewport_delta = point(
            if facts.scrolls_horizontally_by_wheel {
                delta.x
            } else {
                zero
            },
            if facts.scrolls_vertically_by_wheel {
                delta.y
            } else {
                zero
            },
        );
        if !viewport_delta.is_zero() {
            *performed_default_action = self.scroll_viewport_by_delta(
                viewport_delta,
                ScrollBehavior::Smooth,
                ScrollKind::Relative,
                ScrollAnimationKind::Wheel,
            );
        }
    }
}
