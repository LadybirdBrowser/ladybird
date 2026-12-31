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
use libweb_rust::dom::cssom_view::{KeyScroll, ScrollBox};

use super::{NavigableScrolling, ScrollBehavior, ScrollKind, UserScrollGestureHold, UserScrollInput, point};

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

    fn visual_viewport_pans_by(&self, delta: CssPixelPoint) -> bool {
        let Some(document) = self.active_document() else {
            return false;
        };
        let mut visual_viewport = document.visual_viewport();
        let viewport_rect = visual_viewport.viewport_rect();
        let (delta_x, delta_y) = (delta.x.to_double(), delta.y.to_double());
        let (offset_left, offset_top) = (visual_viewport.offset_left(), visual_viewport.offset_top());
        let maximum_offset_left = viewport_rect.width.to_double() - visual_viewport.width();
        let maximum_offset_top = viewport_rect.height.to_double() - visual_viewport.height();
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

    /// The default action of a key that scrolls the active document from `start`, where nothing else takes the key.
    /// Returns false if the step should pass on to the document around it.
    pub(super) fn scroll_for_key(
        &self,
        start: ScrollBox<'_>,
        viewport: ScrollBox<'_>,
        key: u32,
        scroll: KeyScroll,
        can_pass_on: bool,
    ) -> bool {
        let arrow = CssPixels::from_integer(ARROW_KEY_SCROLL_DISTANCE);
        let zero = CssPixels::default();
        let extent = CssPixels::from_raw(i32::MAX);
        let direction = match scroll {
            KeyScroll::Up => point(zero, -arrow),
            KeyScroll::Down => point(zero, arrow),
            KeyScroll::Left => point(-arrow, zero),
            KeyScroll::Right => point(arrow, zero),
            KeyScroll::PageUp => point(zero, CssPixels::from_integer(-1)),
            KeyScroll::PageDown => point(zero, CssPixels::from_integer(1)),
            KeyScroll::ToTheBeginning => point(zero, -extent),
            KeyScroll::ToTheEnd => point(zero, extent),
        };
        let end = box_ending_scroll_chain(start, direction);
        // Offer the step to the first box it moves, from the innermost. Each box is measured from where its keyboard
        // scroll in flight is headed, as the step that continues that scroll measures it, so a box already headed for
        // its extent passes the step on to an ancestor. No box around the box ending the chain is offered the step.
        let moves =
            |scrolling_box| self.continued_scroll_step_moves(scrolling_box, direction, ScrollAnimationKind::Keyboard);
        let mut scrolling_box = containing_block_chain(start, end)
            .take_while(|scrolling_box| !scrolling_box.is_viewport())
            .find(|scrolling_box| moves(*scrolling_box));
        // The viewport is the last scroller in this document. It's not offered a step that a box inside it keeps to
        // itself, or one that pans the visual viewport.
        if scrolling_box.is_none() {
            if end.is_some_and(|end| !end.is_viewport()) {
                return true;
            }
            if !self.visual_viewport_pans_by(direction) {
                if moves(viewport) {
                    scrolling_box = Some(viewport);
                } else if can_pass_on && end.is_none() && box_ending_scroll_chain(viewport, direction).is_none() {
                    return false;
                }
            }
        }

        let is_page = matches!(scroll, KeyScroll::PageUp | KeyScroll::PageDown);
        // https://drafts.csswg.org/css-scroll-snap-1/#scroll-types
        // Common examples of absolute scrolls include:
        //   * homing operations such as the Home/End keys
        let (kind, intent) = match scroll {
            KeyScroll::ToTheBeginning | KeyScroll::ToTheEnd => {
                (ScrollKind::Absolute, SnapSelectionStrategyType::EndPosition)
            }
            KeyScroll::PageUp | KeyScroll::PageDown => {
                (ScrollKind::Relative, SnapSelectionStrategyType::EndPositionAndDirection)
            }
            _ => (ScrollKind::Relative, SnapSelectionStrategyType::Direction),
        };
        let _key_holds_boxes_it_scrolls = self.hold_scroll_gesture_until_key_release(key, intent);
        let delta_for = |scrolling_box: ScrollBox<'_>| {
            if is_page {
                point(zero, direction.y * scrolling_box.page_scroll_distance())
            } else {
                direction
            }
        };
        if let Some(scrolling_box) = scrolling_box {
            let delta = delta_for(scrolling_box);
            if kind == ScrollKind::Absolute {
                if self.perform_a_snapped_scroll_for_key_input(scrolling_box, delta, intent, kind, false)
                    || self
                        .scroll_containing_block_chain_smoothly(start, end, delta, kind, ScrollAnimationKind::Keyboard)
                        .is_some()
                {
                    return true;
                }
            } else if self.perform_a_scroll_step_for_key_input(scrolling_box, delta, intent, is_page) {
                return true;
            }
        }
        if end.is_none_or(ScrollBox::is_viewport) {
            self.scroll_viewport_by_delta(
                delta_for(viewport),
                ScrollBehavior::Smooth,
                kind,
                ScrollAnimationKind::Keyboard,
            );
        }
        true
    }

    /// Scrolls by a wheel step from the box `start` that the compositor knows no scroller for, as a scroll from script
    /// would. Sets `performed_default_action` when the chain scrolled, and to the outcome of a viewport scroll.
    pub(super) fn scroll_by_wheel_step(
        &self,
        start: ScrollBox<'_>,
        viewport: Option<ScrollBox<'_>>,
        delta_x: f64,
        delta_y: f64,
    ) -> bool {
        let delta = point(
            CssPixels::nearest_value_for(delta_x),
            CssPixels::nearest_value_for(delta_y),
        );
        let end = start.box_ending_scroll_chain(delta_x, delta_y);
        if self
            .scroll_containing_block_chain_smoothly(start, end, delta, ScrollKind::Relative, ScrollAnimationKind::Wheel)
            .is_some()
        {
            return true;
        }
        if end.is_some_and(|end| !end.is_viewport()) {
            return false;
        }
        // NB: The viewport scrolls only along the axes a wheel scrolls it along, as the compositor would.
        let Some(facts) = viewport.map(ScrollBox::facts) else {
            return false;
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
        !viewport_delta.is_zero()
            && self.scroll_viewport_by_delta(
                viewport_delta,
                ScrollBehavior::Smooth,
                ScrollKind::Relative,
                ScrollAnimationKind::Wheel,
            )
    }
}
