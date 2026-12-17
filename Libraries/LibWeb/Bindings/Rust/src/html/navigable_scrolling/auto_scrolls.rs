/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The scrolls that go on by themselves while the pointer is held: the auto scroll of a selection dragged to the edge
//! of its scroll container, and the middle button scroll.

use core::ffi::c_void;
use core::ptr::NonNull;

use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixelRect, CssPixels, FfiCssPixelSize};
use libjs_rust::api::{Gc, Trace};
use libweb_rust::dom::cssom_view::{self, AutoScrollStep, ScrollBox, ScrollLayoutUpdate};
use libweb_rust::dom::node::NodeCell;

use libcompositing_rust::scrolling::scroll_snap_selection::SnapSelectionStrategyType;

use super::{
    CompositorScrollRequest, NavigableScrolling, ScrollingRef, SnapPositionSelection, UserScrollGestureHold,
    on_main_thread, point, subtract,
};
use crate::bindings::cpp_cell::CppCell;
use crate::dom::document::{DocumentElement, web_dom_document_element};

const AUTO_SCROLL_INTERVAL_MS: i64 = 16;
const DEAD_ZONE_RADIUS: f64 = 15.0;
const MAX_FRAME_INTERVAL_MS: f64 = 100.0;

unsafe extern "C" {
    /// The cell of the scrolls of the navigable of `document`, which this makes if it has none, or null if the
    /// document has no navigable.
    fn web_navigable_scrolling_of_document(document: *mut c_void) -> *mut c_void;
}

/// The auto scroll of the selection being dragged over the scroll container of the element `container`.
#[derive(Trace)]
pub(super) struct AutoScroll {
    container: CppCell,
    #[gc(untraced)]
    mouse_position: CssPixelPoint,
    #[gc(untraced)]
    fractional_delta: CssPixelPoint,
    active: bool,
}

/// A middle button scroll, which scrolls an element along each axis, either of which can be missing.
#[derive(Trace)]
pub(super) struct MiddleButtonScroll {
    document: CppCell,
    horizontal: Option<CppCell>,
    vertical: Option<CppCell>,
    #[gc(untraced)]
    pub(super) origin: CssPixelPoint,
    /// The speed follows the pointer's distance from where the scroll started, measured on the screen: Wherever the
    /// pointer moves (over a nested document, e.g.), its screen position is known.
    #[gc(untraced)]
    screen_origin: CssPixelPoint,
    #[gc(untraced)]
    mouse_screen_position: CssPixelPoint,
    #[gc(untraced)]
    last_frame_time: Option<f64>,
    #[gc(untraced)]
    fractional_delta: CssPixelPoint,
    pub(super) mouse_has_moved_beyond_dead_zone: bool,
}

fn node(cell: &CppCell) -> &NodeCell {
    // SAFETY: The cell is a live node.
    unsafe { &*cell.as_ptr().cast::<NodeCell>() }
}

fn document_of(element: &CppCell) -> CppCell {
    // SAFETY: The document of a live node is live.
    unsafe {
        CppCell::from_raw(
            cssom_view::node_document(on_main_thread(), node(element))
                .as_ptr()
                .cast(),
        )
    }
}

fn scrolling_element_of(document: &NodeCell) -> Option<NonNull<NodeCell>> {
    // SAFETY: The document is live, and LibWeb answers a live element or null.
    NonNull::new(unsafe {
        web_dom_document_element(
            core::ptr::from_ref(document).cast_mut().cast(),
            DocumentElement::ScrollingElement,
        )
    })
}

/// The element whose scroll container `scrolling_box` is, where the viewport's is the document's scrolling element.
fn element_of_scrolling_box(document: &NodeCell, scrolling_box: ScrollBox<'_>) -> Option<CppCell> {
    let element = if scrolling_box.is_viewport() {
        scrolling_element_of(document)
    } else {
        scrolling_box.element()
    };
    // SAFETY: The element is live.
    element.map(|element| unsafe { CppCell::from_raw(element.as_ptr().cast()) })
}

/// The box that manages the scrollport of `element`, which is the viewport's for the document's scrolling element, if
/// it has a committed box.
fn auto_scroll_box<'a>(document: &'a NodeCell, element: &NodeCell) -> Option<ScrollBox<'a>> {
    let scrolling_box = if scrolling_element_of(document) == Some(NonNull::from(element)) {
        ScrollBox::of_node(on_main_thread(), document, document)
    } else {
        ScrollBox::of_node(on_main_thread(), document, element)
    };
    scrolling_box.filter(|scrolling_box| scrolling_box.has_committed_box())
}

fn constrained(position: CssPixelPoint, rect: CssPixelRect) -> CssPixelPoint {
    let one = CssPixels::from_integer(1);
    point(
        position.x.max(rect.x).min(rect.x + rect.width - one),
        position.y.max(rect.y).min(rect.y + rect.height - one),
    )
}

fn whole_pixels_of(fractional_delta: &mut CssPixelPoint) -> (i32, i32) {
    let (x, y) = (fractional_delta.x.to_int(), fractional_delta.y.to_int());
    *fractional_delta = point(
        fractional_delta.x - CssPixels::from_integer(x.into()),
        fractional_delta.y - CssPixels::from_integer(y.into()),
    );
    (x, y)
}

/// Firefox's default acceleration curve gives a scroll delta per 20ms, with a 12px dead zone on each axis.
fn scroll_speed_for_distance(distance: f64) -> f64 {
    const AXIS_DEAD_ZONE: f64 = 12.0;
    let normalized_distance = distance.abs() / AXIS_DEAD_ZONE;
    if normalized_distance <= 1.0 {
        return 0.0;
    }
    let speed = (normalized_distance * normalized_distance.sqrt() - 1.0) * (1000.0 / 20.0);
    if distance < 0.0 { -speed } else { speed }
}

/// For each axis, the nearest box under the pointer, the one at the pointer included, that the wheel can scroll along
/// it. So a vertical drag over a box that only scrolls sideways scrolls the page. A nested document that has none passes
/// the search on to the document it's nested in, from its container on.
fn find_scroller_along(document: &NodeCell, start: ScrollBox<'_>, vertical: bool) -> Option<CppCell> {
    let (scrolling_box, chain_passes_scrolls_on) =
        start.first_wheel_scrollable_box_along_axis_in_containing_block_chain(vertical);
    if let Some(scrolling_box) = scrolling_box {
        return element_of_scrolling_box(document, scrolling_box);
    }
    if !chain_passes_scrolls_on {
        return None;
    }
    let container = cssom_view::navigable_container_of(on_main_thread(), document)?;
    // SAFETY: The container is live.
    let container = unsafe { container.as_ref() };
    // SAFETY: The document of a live node is live.
    let parent_document = unsafe { cssom_view::node_document(on_main_thread(), container).as_ref() };
    cssom_view::update_layout_for_scroll(on_main_thread(), parent_document, ScrollLayoutUpdate::MiddleButtonPress);
    let container_box = ScrollBox::of_node(on_main_thread(), parent_document, container)?;
    find_scroller_along(parent_document, container_box, vertical)
}

impl NavigableScrolling {
    /// Scrolls the box by user input, which keeps its gesture going even where it does not move the box.
    fn scroll_box_by_user_input(
        &self,
        hold: Option<&UserScrollGestureHold>,
        scrolling_box: ScrollBox<'_>,
        delta_x: f64,
        delta_y: f64,
    ) -> bool {
        if let Some(hold) = hold
            && let Some(id) = scrolling_box.facts().stable_id
        {
            hold.hold(id);
        }
        self.note_user_scroll_input_intent(SnapSelectionStrategyType::EndPosition);
        let facts = scrolling_box.facts();
        // A scroll by nothing is not user input: it neither takes over a scroll in flight nor keeps a gesture going.
        if !facts.has_committed_box || (delta_x == 0.0 && delta_y == 0.0) {
            return false;
        }
        let (Some(id), Some(document)) = (facts.stable_id, self.active_document()) else {
            return false;
        };
        let before = facts.scroll_offset;
        self.abort_in_flight_smooth_scrolls_taken_over_by_user_input(id, before);
        let offset = point(
            before.x + CssPixels::nearest_value_for(delta_x),
            before.y + CssPixels::nearest_value_for(delta_y),
        );
        if !self.set_scroll_offset(scrolling_box, offset, CompositorScrollRequest::UserInputJump) {
            self.extend_user_scroll_gesture_of(id);
            return false;
        }
        document.record_relative_scroll(id, subtract(scrolling_box.facts().scroll_offset, before));
        self.note_user_scroll_gesture_of(id, Some(before), true, SnapPositionSelection::AtGestureEnd);
        true
    }

    fn auto_scroll_step(&self, scrolling_box: ScrollBox<'_>, mouse: CssPixelPoint) -> Option<AutoScrollStep> {
        let viewport_rect = self.facts().viewport_rect;
        let viewport_size = FfiCssPixelSize {
            width: viewport_rect.width,
            height: viewport_rect.height,
        };
        scrolling_box.auto_scroll_step(viewport_size, mouse)
    }

    /// Starts an auto scroll of the selection whose caret is in the box `caret`, over the scroll container around it,
    /// if it has one.
    pub(super) fn start_auto_scroll(&self, caret: ScrollBox<'_>) {
        let Some(container) = caret
            .has_committed_box()
            .then(|| caret.first_wheel_scrollable_box_in_containing_block_chain())
            .flatten()
            .and_then(|scrolling_box| element_of_scrolling_box(caret.document, scrolling_box))
        else {
            return;
        };
        self.stop_auto_scroll();
        *self.auto_scroll.borrow_mut(self.vm()) = Some(AutoScroll {
            container,
            mouse_position: CssPixelPoint::default(),
            fractional_delta: CssPixelPoint::default(),
            active: false,
        });
    }

    pub(super) fn stop_auto_scroll(&self) {
        *self.auto_scroll.borrow_mut(self.vm()) = None;
        let hold = self.state.borrow_mut().auto_scroll_gesture_hold.take();
        drop(hold);
    }

    fn deactivate_auto_scroll(&self) {
        if let Some(auto_scroll) = self.auto_scroll.borrow_mut(self.vm()).as_mut() {
            auto_scroll.active = false;
            auto_scroll.fractional_delta = CssPixelPoint::default();
        }
    }

    fn auto_scroll_container(&self) -> Option<CppCell> {
        Some(self.auto_scroll.borrow().as_ref()?.container.clone())
    }

    /// Where the pointer of the selection that the auto scroll scrolls for goes as it moves to `mouse`, which keeps it
    /// in the scrollport the auto scroll scrolls once it leaves its edge.
    pub(super) fn move_auto_scroll_pointer(&self, mouse: CssPixelPoint) -> CssPixelPoint {
        let Some(container) = self.auto_scroll_container() else {
            return mouse;
        };
        if let Some(auto_scroll) = self.auto_scroll.borrow_mut(self.vm()).as_mut() {
            auto_scroll.mouse_position = mouse;
        }
        let document = document_of(&container);
        cssom_view::update_layout_for_scroll(on_main_thread(), node(&document), ScrollLayoutUpdate::AutoScroll);
        let Some(step) = auto_scroll_box(node(&document), node(&container))
            .and_then(|scrolling_box| self.auto_scroll_step(scrolling_box, mouse))
        else {
            return mouse;
        };
        if !step.scrolls {
            self.deactivate_auto_scroll();
            return mouse;
        }
        if let Some(auto_scroll) = self.auto_scroll.borrow_mut(self.vm()).as_mut() {
            auto_scroll.active = true;
        }
        // Moving the mouse back inside the scrollport pauses the scrolling without ending the selection drag it belongs
        // to, so the hold outlives deactivation and is released when the auto scroll stops.
        let hold = self.state.borrow().auto_scroll_gesture_hold.is_none();
        if hold {
            self.state.borrow_mut().auto_scroll_gesture_hold = Some(UserScrollGestureHold::new(self.this(), false));
        }
        constrained(mouse, step.scrollport.into())
    }

    /// The scrollport that keeps the pointer of the selection the auto scroll scrolls for, in the coordinates of the
    /// viewport.
    pub(super) fn auto_scroll_scrollport(&self) -> Option<CssPixelRect> {
        let container = self.auto_scroll_container()?;
        let mouse = self.auto_scroll.borrow().as_ref()?.mouse_position;
        let document = document_of(&container);
        let scrolling_box = auto_scroll_box(node(&document), node(&container))?;
        Some(self.auto_scroll_step(scrolling_box, mouse)?.scrollport.into())
    }

    /// One tick of the auto scroll, which answers where to extend the selection to after it scrolled.
    fn tick_auto_scroll(&self, is_handling_mouse_selection: bool) -> Option<CssPixelPoint> {
        let (container, mouse) = {
            let auto_scroll = self.auto_scroll.borrow();
            let auto_scroll = auto_scroll.as_ref().filter(|auto_scroll| auto_scroll.active)?;
            (auto_scroll.container.clone(), auto_scroll.mouse_position)
        };
        let step = (|| {
            if !is_handling_mouse_selection {
                return None;
            }
            // NB: The navigable may have navigated away from the container's document, whose boxes it no longer shows.
            let document = self.active_document()?;
            if document_of(&container).as_ptr() != document.ptr() {
                return None;
            }
            cssom_view::update_layout_for_scroll(on_main_thread(), document.node(), ScrollLayoutUpdate::AutoScroll);
            self.forget_facts();
            let (slot, step) = {
                let scrolling_box = auto_scroll_box(document.node(), node(&container))?;
                if !ScrollBox::of_node(on_main_thread(), document.node(), document.node())?.has_committed_box() {
                    return None;
                }
                let step = self
                    .auto_scroll_step(scrolling_box, mouse)
                    .filter(|step| step.scrolls)?;
                (scrolling_box.slot, step)
            };
            Some((document, slot, step))
        })();
        let Some((document, slot, step)) = step else {
            self.deactivate_auto_scroll();
            return None;
        };

        // Accumulate sub-pixel deltas across ticks, since the scroll only takes whole pixels.
        let elapsed_seconds = CssPixels::nearest_value_for(AUTO_SCROLL_INTERVAL_MS as f64 / 1000.0);
        let (scroll_x, scroll_y) = {
            let mut auto_scroll = self.auto_scroll.borrow_mut(self.vm());
            let auto_scroll = auto_scroll.as_mut()?;
            auto_scroll.fractional_delta = point(
                auto_scroll.fractional_delta.x + step.speed.x * elapsed_seconds,
                auto_scroll.fractional_delta.y + step.speed.y * elapsed_seconds,
            );
            whole_pixels_of(&mut auto_scroll.fractional_delta)
        };
        let hold = self
            .state
            .borrow()
            .auto_scroll_gesture_hold
            .as_deref()
            .map(NonNull::from);
        let scrolling_box = super::exports::layout_box(document.node(), slot.index);
        // SAFETY: The state owns the hold, which a scroll neither drops nor replaces.
        let hold = hold.map(|hold| unsafe { hold.as_ref() });
        if !self.scroll_box_by_user_input(hold, scrolling_box, scroll_x.into(), scroll_y.into()) {
            return None;
        }
        Some(constrained(mouse, step.scrollport.into()))
    }

    /// Starts a middle button scroll of the scrollers around the box `hit` of `document`, if there are any.
    pub(super) fn start_middle_button_scroll(
        &self,
        document: &NodeCell,
        hit: ScrollBox<'_>,
        origin: CssPixelPoint,
        screen_origin: CssPixelPoint,
    ) -> bool {
        let horizontal = find_scroller_along(document, hit, false);
        let vertical = find_scroller_along(document, hit, true);
        if horizontal.is_none() && vertical.is_none() {
            return false;
        }
        // SAFETY: The document is live.
        let document = unsafe { CppCell::from_raw(core::ptr::from_ref(document).cast_mut().cast()) };
        self.request_middle_button_scroll_indicator_repaint(&document);
        *self.middle_button_scroll.borrow_mut(self.vm()) = Some(MiddleButtonScroll {
            document,
            horizontal,
            vertical,
            origin,
            screen_origin,
            mouse_screen_position: screen_origin,
            last_frame_time: None,
            fractional_delta: CssPixelPoint::default(),
            mouse_has_moved_beyond_dead_zone: false,
        });
        true
    }

    fn request_middle_button_scroll_indicator_repaint(&self, document: &CppCell) {
        // SAFETY: The navigable and the document are live.
        unsafe { super::web_navigable_scrolling_request_frame(self.navigable(), document.as_ptr(), false, true) };
    }

    pub(super) fn stop_middle_button_scroll(&self) {
        let Some(middle_button_scroll) = self.middle_button_scroll.borrow_mut(self.vm()).take() else {
            return;
        };
        self.request_middle_button_scroll_indicator_repaint(&middle_button_scroll.document);
        let holds = core::mem::take(&mut self.state.borrow_mut().middle_button_scroll_gesture_holds);
        drop(holds);
    }

    // NB: A drag out of the dead zone counts as soon as the pointer gets there, so that releasing the button ends the
    //     scroll even before a rendering update has scrolled anything.
    pub(super) fn move_middle_button_scroll_pointer(&self, screen_position: CssPixelPoint) {
        if let Some(scroll) = self.middle_button_scroll.borrow_mut(self.vm()).as_mut() {
            scroll.mouse_screen_position = screen_position;
            let distance_x = (screen_position.x - scroll.screen_origin.x).to_double();
            let distance_y = (screen_position.y - scroll.screen_origin.y).to_double();
            if ak::math::hypot(distance_x, distance_y) >= DEAD_ZONE_RADIUS {
                scroll.mouse_has_moved_beyond_dead_zone = true;
            }
        }
    }

    fn tick_middle_button_scroll(&self, frame_timestamp: f64) {
        let mut middle_button_scroll = self.middle_button_scroll.borrow_mut(self.vm());
        let Some(scroll) = middle_button_scroll.as_mut() else {
            return;
        };
        let elapsed_ms =
            (frame_timestamp - scroll.last_frame_time.unwrap_or(frame_timestamp)).clamp(0.0, MAX_FRAME_INTERVAL_MS);
        scroll.last_frame_time = Some(frame_timestamp);
        let distance_x = (scroll.mouse_screen_position.x - scroll.screen_origin.x).to_double();
        let distance_y = (scroll.mouse_screen_position.y - scroll.screen_origin.y).to_double();
        if ak::math::hypot(distance_x, distance_y) < DEAD_ZONE_RADIUS {
            return;
        }
        scroll.mouse_has_moved_beyond_dead_zone = true;
        let elapsed_seconds = elapsed_ms / 1000.0;
        scroll.fractional_delta = point(
            scroll.fractional_delta.x
                + CssPixels::nearest_value_for(scroll_speed_for_distance(distance_x) * elapsed_seconds),
            scroll.fractional_delta.y
                + CssPixels::nearest_value_for(scroll_speed_for_distance(distance_y) * elapsed_seconds),
        );
        let (scroll_x, scroll_y) = whole_pixels_of(&mut scroll.fractional_delta);
        let (horizontal, vertical) = (scroll.horizontal.clone(), scroll.vertical.clone());
        drop(middle_button_scroll);

        let same_scroller = horizontal.as_ref().map(CppCell::as_ptr) == vertical.as_ref().map(CppCell::as_ptr);
        if same_scroller {
            if let Some(scroller) = &vertical {
                self.middle_button_scroll_scroller(scroller, 1, scroll_x, scroll_y);
            }
            return;
        }
        if let Some(scroller) = &horizontal {
            self.middle_button_scroll_scroller(scroller, 0, scroll_x, 0);
        }
        if let Some(scroller) = &vertical {
            self.middle_button_scroll_scroller(scroller, 1, 0, scroll_y);
        }
    }

    /// Scrolls the scroller of the axis `axis` of the middle button scroll, which can be in an ancestor's document.
    fn middle_button_scroll_scroller(&self, scroller: &CppCell, axis: usize, delta_x: i32, delta_y: i32) {
        let document = document_of(scroller);
        cssom_view::update_layout_for_scroll(on_main_thread(), node(&document), ScrollLayoutUpdate::AutoScroll);
        let Some(scrolling_box) = auto_scroll_box(node(&document), node(scroller)) else {
            return;
        };
        // SAFETY: The document is live.
        let Some(scrolling) = NonNull::new(unsafe { web_navigable_scrolling_of_document(document.as_ptr()) }) else {
            return;
        };
        // SAFETY: LibWeb answers the live cell of the scrolls of the navigable.
        let scrolling: ScrollingRef = unsafe { Gc::from_non_null(scrolling.cast()) };
        // Middle button scrolling is one scroll gesture that runs until the mode it belongs to is exited, rather than
        // until it runs out of scrolls, so it is held open for as long as the scroll goes on.
        let hold = {
            let mut state = self.state.borrow_mut();
            let hold = state.middle_button_scroll_gesture_holds[axis]
                .get_or_insert_with(|| UserScrollGestureHold::new(scrolling, false));
            NonNull::from(&**hold)
        };
        let _call_in = scrolling.call_in(None);
        // SAFETY: The state owns the hold, which a scroll neither drops nor replaces.
        scrolling.scroll_box_by_user_input(
            Some(unsafe { hold.as_ref() }),
            scrolling_box,
            delta_x.into(),
            delta_y.into(),
        );
    }

    /// One tick of the auto scroll and the middle button scroll, which answers where to extend the selection to after
    /// the auto scroll scrolled.
    pub(super) fn run_auto_scrolls(
        &self,
        frame_timestamp: f64,
        is_handling_mouse_selection: bool,
    ) -> Option<CssPixelPoint> {
        let selection_point = self.tick_auto_scroll(is_handling_mouse_selection);
        self.tick_middle_button_scroll(frame_timestamp);
        selection_point
    }
}
