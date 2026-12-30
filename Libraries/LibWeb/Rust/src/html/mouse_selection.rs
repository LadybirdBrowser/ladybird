/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The selection that the user makes with the mouse: the press that starts it, and focuses what it lands on, the drag
//! that extends it by characters, words or paragraphs, and the presses of the secondary and middle buttons that select
//! text for a context menu or place the caret for a paste.

use core::cell::Cell;
use core::cmp::Ordering;
use core::ops::ControlFlow;
use core::ptr::NonNull;

use libgc_api::{Trace, Visitor};

use crate::css::css_enums::user_select;
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixels, FfiCssPixelRect};
use crate::css::style::bridge::ElementBoxKind;
use crate::css::style::reaction_application::{DisplayListInvalidation, request_document_repaint};
use crate::css::style::tree::StyleNodeID;
use crate::dom::bindings::{OnMainThread, main_thread_and_node};
use crate::dom::box_description::{describe_box, describe_node};
use crate::dom::cssom_view::{
    ClientRect, document_element, forced_read, range_get_bounding_client_rect, range_get_client_rects,
    viewport_and_page_facts, viewport_rect,
};
use crate::dom::dispatch::{EVENT_INIT_BUBBLES, EVENT_INIT_CANCELABLE, fire_an_event, retarget_node};
use crate::dom::document::{self, UpdateLayoutReason, update_layout_that_sizes_viewport_of};
use crate::dom::editability::{editing_host, is_editable, is_editable_or_editing_host, is_editing_host};
use crate::dom::element_steps::element_box_kind;
use crate::dom::flat_tree::{BoundaryPlace, Document, FlatRange};
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::{DOCUMENT_STYLE_HAS_SPELLING_MARKERS, NodeMember};
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::is_shadow_including_inclusive_descendant_of;
use crate::dom::range::{RangeCell, RangeMember, range_boundary_points};
use crate::dom::user_select::box_user_select_used_value;
use crate::dom::view_transition_tree::{rendering_is_suppressed_for_view_transitions, view_transition_tree_root};
use crate::editing::spelling::spelling_marker_containing;
use crate::html::focus::{
    FocusTrigger, RequestedFocusVisibility, ScrollIntoViewOnFocus, focus_candidate_inclusive_ancestor, focused_area,
    is_focusable, run_focusing_steps,
};
use crate::html::hyperlink::{creates_a_hyperlink, publish_image_map_areas_if_needed};
use crate::html::input_state::{self, INPUT_FACT_HAS_SELECTABLE_TEXT};
use crate::html::key_input::{InputEventsTarget, InputEventsTargetKind, active_input_events_target};
use crate::html::press_targets::{
    context_menu_url_token, is_inside_button, is_inside_non_editable_draggable_element, is_middle_click_paste_target,
    select_for_press,
};
use crate::html::text_control::{is_text_control, text_control_core, text_node};
use crate::html::text_control_editing;
use crate::layout::node_data::{FfiNodeIdentity, NodeSlotId};
use crate::layout::node_facts::kind_is_text;
use crate::layout::text_queries::{host_inline_word_range, host_text_word_range};
use crate::painting::ffi::{FfiChromeMetrics, all_point_hits, caret_at_point, hit_caret_position, topmost_point_hit};
use crate::painting::host::{
    CHROME_WIDGET_HORIZONTAL_SCROLLBAR, CHROME_WIDGET_RESIZE_HANDLE, CHROME_WIDGET_VERTICAL_SCROLLBAR,
    FfiBoundaryIdentity, FfiCaretBoundaryKind, FfiHitTestQuery, FfiPointHit,
};
use crate::painting::paint_passes::prepare_paint_properties;
use crate::painting::paint_read::GeometryRead as _;
use crate::render_state::DocumentHost;
use crate::selection::caret_navigation::mouse_paragraph_bounds;
use crate::selection::core::get_selection;
use crate::selection::user_selection::{
    MouseSelectionGranularity, extend_by_granularity, is_unselectable_overlay, line_bounds_in_text, set_user_selection,
};
use crate::stage::MainThread;

/// How a selection follows the mouse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MouseSelectionMode {
    /// No selection follows the mouse.
    None,
    /// The selection follows the mouse by characters.
    Character,
    /// The selection follows the mouse by whole words, as a double click starts it.
    Word,
    /// The selection follows the mouse by whole paragraphs, or lines in a text control, as a triple click starts it.
    Paragraph,
}

/// The selection that follows the mouse while the primary button stays pressed, which the pointers of a navigable hold.
pub struct MouseSelection {
    mode: Cell<MouseSelectionMode>,
    /// The kind of the InputEventsTarget whose node `target` holds.
    target_kind: Cell<InputEventsTargetKind>,
    /// The node of the InputEventsTarget, a text control or an editing host, whose scope the selection keeps to, or
    /// null where the selection is the document's.
    target: NodeMember,
    /// The word, line or paragraph where a word or paragraph selection started.
    origin: RangeMember,
}

// SAFETY: Visits the node and the range in place, in the cell that holds the selection.
unsafe impl Trace for MouseSelection {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.target.trace(visitor);
        self.origin.trace(visitor);
    }
}

/// What a clock lane reads of a drag selecting the page's text by characters, which it shows beside a task.
pub struct SelectionDrag {
    /// The StyleNodeID of the node of the anchor.
    pub anchor: u32,
    /// Where the anchor is a text node, the offset in its text.
    pub anchor_offset: u32,
    /// Where the anchor is an element, the StyleNodeID of the first child after the boundary point that the lane knows
    /// of, or 0.
    pub anchor_child: u32,
}

impl MouseSelection {
    /// A selection that follows no mouse.
    pub fn idle() -> Self {
        Self {
            mode: Cell::new(MouseSelectionMode::None),
            target_kind: Cell::new(InputEventsTargetKind::EditingHost),
            target: NodeMember::null(),
            origin: RangeMember::null(),
        }
    }

    fn target(&self) -> Option<InputEventsTarget> {
        self.target.get().map(|node| InputEventsTarget {
            kind: self.target_kind.get(),
            // SAFETY: The cell that holds the selection traces the node.
            node: unsafe { NodeRef::from_pointer(node) },
        })
    }

    fn set_target(&self, target: Option<InputEventsTarget>) {
        if let Some(target) = target {
            self.target_kind.set(target.kind);
        }
        self.target.set(target.map(|target| target.node.pointer()));
    }

    /// Has the selection stop following the mouse.
    pub fn stop(&self) {
        self.mode.set(MouseSelectionMode::None);
        self.origin.set(None);
        self.target.set(None);
    }

    /// Whether the selection follows the mouse.
    pub fn is_going_on(&self) -> bool {
        self.mode.get() != MouseSelectionMode::None
    }

    /// What a clock lane reads of the drag of the selection in `document`, if it is one that a lane can show.
    pub fn drag_for_lanes(&self, cx: impl OnMainThread, document: &NodeCell) -> Option<SelectionDrag> {
        if self.mode.get() != MouseSelectionMode::Character || self.target.get().is_some() {
            return None;
        }
        let (main_thread, document) = main_thread_and_node(cx, document);
        let (anchor, anchor_offset) = get_selection(document)?.composed_anchor_point(&main_thread)?;
        let style_node_of = |node: NodeRef| {
            (node.is_element() || node.class_id().is_a(NodeClassId::Text))
                .then(|| node.read(&main_thread).core().style_node_id())
                .flatten()
                .map(StyleNodeID::raw)
        };
        if !anchor.is_connected() {
            return None;
        }
        // A lane does not know that a selection in an editing host is in the order of the DOM.
        if Document::ordering_selection_between(&main_thread, anchor, anchor) == Document::Dom {
            return None;
        }
        // A lane does not know of comments, so it would take the end of a node that only has comments for its start.
        if anchor_offset != 0 && anchor.first_child().is_some() && anchor.children().find_map(style_node_of).is_none() {
            return None;
        }
        Some(SelectionDrag {
            anchor: style_node_of(anchor)?,
            anchor_offset,
            anchor_child: anchor
                .children()
                .skip(anchor_offset as usize)
                .find_map(style_node_of)
                .unwrap_or(0),
        })
    }
}

/// How [`MouseSelector::for_each_hit`] walks the boxes under a point.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HitWalk {
    /// OPTIMIZATION: The topmost box usually has an element, so it is tried alone first.
    TopmostFirst,
    All,
}

/// What the input of the mouse asks of its selection, see [`mouse_selection_step`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MouseSelectionStep {
    /// The default actions of a press of the primary button: focuses what it lands on and starts a selection there,
    /// by the characters, words or paragraphs of its click count. Answers whether a selection started.
    Press,
    /// Focuses what a press that opens a context menu lands on, and moves the caret there. Answers whether the
    /// document is still active and rendered.
    ContextMenuPress,
    /// Starts the selection that a press inside the selection put off, as the drag that followed it turned out not to
    /// be a drag and drop. Answers whether a selection started.
    PreservedPressDragged,
    /// Collapses the selection that a press inside the selection put off where the pointer is released, as the press
    /// turned out to be a click.
    PreservedPressReleased,
    /// Extends the selection that follows the mouse to the pointer.
    Extend,
    /// Finds the range under the pointer for a dictionary lookup, without changing the selection. Answers whether there
    /// is one.
    DictionaryLookup,
    /// Selects the misspelled word under the pointer, for a context menu that offers guesses. Answers whether there is
    /// one.
    SelectContextMenuMisspelling,
    /// Selects the text under the pointer for a context menu, on platforms that do so: the link, the URL-like token or
    /// the word. Answers whether the selection then holds the position under the pointer.
    SelectContextMenuText,
    /// Focuses what a click of the middle button lands on, and places the caret there, if it pastes the primary
    /// selection. Answers whether it does.
    PasteForMiddleClick,
    /// Hit tests the caret position under the pointer for the caret hit test debug overlay, and logs it. Answers
    /// whether a caret would have been painted there, at `debug_rect`.
    CaretHitTestOverlay,
}

/// What a step of the mouse selection reads.
#[derive(Clone, Copy, Default)]
pub struct MouseSelectionInput<'a> {
    /// Where the pointer is, in the coordinates of the visual viewport.
    pub point: CssPixelPoint,
    /// Where the pointer is, in the coordinates of the layout viewport.
    pub viewport_point: CssPixelPoint,
    pub click_count: i32,
    pub modifiers: u32,
    /// Whether the press may start a drag and drop.
    pub press_is_drag_candidate: bool,
    pub pressed_node: Option<&'a NodeCell>,
    /// What a press of the primary button was on before its events were dispatched.
    pub pressed_position: Option<PressedPosition>,
    /// The link whose text a context menu press selects, if any.
    pub link: Option<&'a NodeCell>,
}

/// What a step of the mouse selection answers.
#[derive(Default)]
pub struct MouseSelectionOutcome {
    /// What the step answers, as MouseSelectionStep says.
    pub answer: bool,
    /// Whether the selection stopped following the mouse.
    pub stopped: bool,
    /// Whether a press inside the selection put the selection off.
    pub preserved: bool,
    /// The paintable of the caret where a selection started, whose scrollable ancestor the selection scrolls as it
    /// follows the mouse, if one did.
    pub caret_paintable: Option<NodeSlotId>,
    /// The range that a dictionary lookup step found, if any.
    pub lookup_range: Option<NonNull<RangeCell>>,
    /// The text of the misspelling that the step selected, with its offsets, if any.
    pub misspelling: Option<(NonNull<NodeCell>, u32, u32)>,
    /// For [`MouseSelectionStep::CaretHitTestOverlay`], the rect of the caret.
    pub debug_rect: Option<FfiCssPixelRect>,
}

const MODIFIER_ALT: u32 = 1 << 0;
const MODIFIER_SHIFT: u32 = 1 << 2;

/// A caret position that a hit test gave a point, as Painting::CaretPosition has it.
#[derive(Clone, Copy)]
struct Caret {
    paintable: NodeSlotId,
    boundary: FfiBoundaryIdentity,
    affinity_is_upstream: bool,
    secondary_boundary: Option<FfiBoundaryIdentity>,
    /// The rect of the caret, where one would have been painted.
    debug_rect: Option<FfiCssPixelRect>,
}

/// What a press is on, as hit tested before its events are dispatched, whose listeners may then cover, move or remove it.
///
/// NB: It holds nodes, so it only lives on the stack.
#[derive(Clone, Copy)]
pub struct PressedPosition {
    hit_node: NodeRef,
    /// The node of the boundary of `caret`. The identity that `caret` names it by may name another node after script ran.
    caret_node: NodeRef,
    caret: Caret,
}

/// The topmost hit at a point.
#[derive(Clone, Copy)]
pub(super) struct Hit {
    pub(super) node: Option<NodeRef>,
    /// The box that was hit, if it is committed.
    pub(super) row: Option<NodeSlotId>,
    pub(super) is_text_fragment: bool,
    /// The offset in the text of the node that was hit, or 0.
    pub(super) index_in_node: usize,
    /// The box whose resize handle was hit, if one was.
    pub(super) resize_handle: Option<NodeSlotId>,
    pub(super) is_scrollbar: bool,
}

pub(super) struct MouseSelector<'a, 'm> {
    pub(super) main_thread: &'a mut MainThread<'m>,
    state: &'a MouseSelection,
    document: NodeRef,
    /// What the press was on, if a listener of its events put something else under the pointer.
    displaced_press: Option<PressedPosition>,
    outcome: MouseSelectionOutcome,
}

impl<'a, 'm> MouseSelector<'a, 'm> {
    pub(super) fn new(main_thread: &'a mut MainThread<'m>, state: &'a MouseSelection, document: NodeRef) -> Self {
        Self {
            main_thread,
            state,
            document,
            displaced_press: None,
            outcome: MouseSelectionOutcome::default(),
        }
    }

    /// Brings layout up to date, and answers whether the document has the committed box of its viewport.
    fn update_layout(&mut self) -> bool {
        document::update_layout(
            self.main_thread,
            self.document,
            UpdateLayoutReason::EventHandlerHandleMouseDown,
        );
        self.document.cpp_flags().is_rendered()
    }

    /// Brings layout up to date for the hit test of a point in the viewport, once the viewport has its size.
    fn update_layout_of_sized_viewport(&mut self, reason: UpdateLayoutReason) {
        update_layout_that_sizes_viewport_of(self.main_thread, self.document);
        document::update_layout(self.main_thread, self.document, reason);
    }

    pub(super) fn host(&self) -> Option<&DocumentHost> {
        let document = &self.document;
        document.document_core().style_engine_host()
    }

    /// The hit test query of the document, after it published its image map areas and prepared its paint properties.
    fn hit_test_query(&mut self, visual_animation_sample_time_ns: Option<i64>) -> Option<FfiHitTestQuery> {
        if !self.document.cpp_flags().is_rendered() {
            return None;
        }
        let document = self.document;
        let host = document.document_core().style_engine_host()?;
        let read = host.begun_read_of_script_call(forced_read());
        publish_image_map_areas_if_needed(self.main_thread, document, host, read);
        // A hit test reads the document's rows as they are now, so it waits for no recording and makes none.
        prepare_paint_properties(self.main_thread, host, read);
        let root_element = document_element(document)
            .and_then(|element| element.read(self.main_thread).core().style_node_id())
            .map_or(0, StyleNodeID::raw);
        let facts = viewport_and_page_facts(document);
        Some(FfiHitTestQuery {
            device_pixels_per_css_pixel: facts.device_pixels_per_css_pixel,
            chrome_metrics: chrome_metrics(facts.zoom_level),
            has_visual_animation_sample_time: visual_animation_sample_time_ns.is_some(),
            visual_animation_sample_time_ns: visual_animation_sample_time_ns.unwrap_or(0),
            root_element,
            targets_only_root_element: rendering_is_suppressed_for_view_transitions(document),
        })
    }

    fn resolve(&mut self, identity: FfiNodeIdentity) -> Option<NodeRef> {
        if identity.is_document {
            return Some(self.document);
        }
        if identity.style_node == 0 {
            return None;
        }
        crate::css::style::style_nodes::node_for_style_node(self.document, identity.style_node)
    }

    fn resolve_boundary(&mut self, boundary: FfiBoundaryIdentity) -> Option<(NodeRef, u32)> {
        Some((self.resolve(boundary.node)?, boundary.offset))
    }

    /// See [`Self::hit_test_at_time`].
    pub(super) fn hit_test(&mut self, point: CssPixelPoint) -> Option<Hit> {
        self.hit_test_at_time(point, None)
    }

    /// The topmost hit at `point`, with the animations that the compositor runs as they were at the time, if one is given.
    /// https://w3c.github.io/pointerevents/#hit-test
    fn hit_test_at_time(&mut self, point: CssPixelPoint, visual_animation_sample_time_ns: Option<i64>) -> Option<Hit> {
        let query = self.hit_test_query(visual_animation_sample_time_ns)?;
        let host = self.host()?;
        let read = host.begun_read_of_script_call(forced_read());
        let hit = topmost_point_hit(host, read, &query, point.into())?;
        let row = host
            .read_rows(forced_read(), false, |rows| {
                rows.paintable_row_is_populated(hit.hit_node)
            })
            .then_some(hit.hit_node);
        let node = self.resolve(hit.node);
        let resize_handle = (hit.chrome_widget_kind == CHROME_WIDGET_RESIZE_HANDLE).then_some(hit.paintable);
        let is_scrollbar = matches!(
            hit.chrome_widget_kind,
            CHROME_WIDGET_HORIZONTAL_SCROLLBAR | CHROME_WIDGET_VERTICAL_SCROLLBAR
        );
        (resize_handle.is_some() || is_scrollbar || node.is_some()).then_some(Hit {
            node,
            row,
            is_text_fragment: hit.resolved.is_text_fragment,
            index_in_node: hit.resolved.index_in_node,
            resize_handle,
            is_scrollbar,
        })
    }

    /// The node that `point` hits, or, after a listener displaced what the press was on, the node that the press hit.
    fn hit_node(&mut self, point: CssPixelPoint) -> Option<NodeRef> {
        if let Some(pressed) = self.rendered_displaced_press() {
            return Some(pressed.hit_node);
        }
        self.hit_test(point).and_then(|hit| hit.node)
    }

    /// The caret position at `point`, constrained to the subtree of the layout node of `scope`, if any.
    fn caret_position_from_point(&mut self, point: CssPixelPoint, scope: Option<NodeRef>) -> Option<Caret> {
        // https://drafts.csswg.org/css-view-transitions-1/#document-rendering-suppression-for-view-transitions
        // NB: Every point is in the root element alone while the page shows a held frame.
        if rendering_is_suppressed_for_view_transitions(self.document) {
            return None;
        }
        let query = self.hit_test_query(None)?;
        let scope = match scope {
            Some(scope) => self.bound_row(scope).unwrap_or(NodeSlotId::INVALID),
            None => NodeSlotId::INVALID,
        };
        let host = self.host()?;
        let read = host.begun_read_of_script_call(forced_read());
        let caret_at = caret_at_point(host, read, &query, point.into(), scope);
        let resolved = caret_at.caret;
        let element = (resolved.has_position
            && resolved.boundary != FfiCaretBoundaryKind::Offset
            && !resolved.node.is_document
            && resolved.node.style_node != 0)
            .then(|| crate::css::style::style_nodes::node_for_style_node(self.document, resolved.node.style_node))
            .flatten();
        let position = hit_caret_position(self.main_thread, self.document, caret_at, |_| element)?;
        // NB: A view transition pseudo-element holds no caret position, and the elements that stand for one are not for
        //     a selection to reach.
        if let Some(view_transition_tree_root) = view_transition_tree_root(self.document)
            && self
                .resolve(position.boundary.node)
                .is_some_and(|node| node.root() == view_transition_tree_root)
        {
            return None;
        }
        Some(Caret {
            paintable: position.paintable,
            boundary: position.boundary,
            affinity_is_upstream: position.affinity_is_upstream,
            secondary_boundary: position.has_secondary_boundary.then_some(position.secondary_boundary),
            debug_rect: position.has_debug_rect.then_some(position.debug_rect),
        })
    }

    /// The row that the layout of the document bound `node` to, if any.
    fn bound_row(&self, node: NodeRef) -> Option<NodeSlotId> {
        let style_node = node.read(self.main_thread).core().style_node_id()?;
        let identities = self.host()?.row_identities(forced_read());
        identities
            .bound_row(style_node)
            .filter(|&row| identities.shell_facts(row).is_some())
    }

    /// The row that the layout of the document bound the node of the identity to, if any.
    fn row_of_identity(&self, node: FfiNodeIdentity) -> Option<NodeSlotId> {
        let identities = self.host()?.row_identities(forced_read());
        let row = if node.is_document {
            identities.bound_viewport_row()
        } else {
            identities.bound_row(StyleNodeID::from_raw(node.style_node)?)
        };
        row.filter(|&row| identities.shell_facts(row).is_some())
    }

    /// The row that the layout of the document bound the node of the boundary of `caret` to, if any.
    fn boundary_row(&self, caret: &Caret) -> Option<NodeSlotId> {
        self.row_of_identity(caret.boundary.node)
    }

    fn is_in_document(&self, node: NodeRef) -> bool {
        node.is_connected() && node.document() == self.document
    }

    fn pressed_position(&mut self, point: CssPixelPoint) -> Option<PressedPosition> {
        let hit_node = self.hit_node(point)?;
        let caret = self.caret_position_from_point(point, None)?;
        let caret_node = self.resolve(caret.boundary.node)?;
        Some(PressedPosition {
            hit_node,
            caret_node,
            caret,
        })
    }

    /// Whether a listener has since moved what the press hit away from `point`, or covered it.
    fn is_displaced(&mut self, pressed: &PressedPosition, point: CssPixelPoint) -> bool {
        let Some(Hit {
            node: Some(hit_node),
            row,
            ..
        }) = self.hit_test(point)
        else {
            return true;
        };
        let pressed_box = if pressed.hit_node.class_id().is_a(NodeClassId::Text) {
            pressed.hit_node.parent().unwrap_or(pressed.hit_node)
        } else {
            pressed.hit_node
        };
        // NB: What a listener adds to the pressed box takes the press as the rest of its content does, unless it can't be
        //     selected, as a cover that the box contains.
        !is_shadow_including_inclusive_descendant_of(hit_node, pressed_box)
            || (hit_node != pressed.hit_node
                && row.is_some_and(|row| self.user_select_of_row(row) == user_select::NONE))
    }

    fn rendered_displaced_press(&self) -> Option<PressedPosition> {
        self.displaced_press.filter(|pressed| {
            self.is_in_document(pressed.hit_node)
                && self
                    .row_of_identity(node_identity_of(self.main_thread, pressed.hit_node))
                    .is_some()
        })
    }

    fn caret_of_displaced_press(&self) -> Option<Caret> {
        let PressedPosition { caret_node, caret, .. } = self.rendered_displaced_press()?;
        if !self.is_in_document(caret_node) {
            return None;
        }
        let node = node_identity_of(self.main_thread, caret_node);
        // NB: A listener may have shortened the text.
        let length = caret_node.read(self.main_thread).length() as u32;
        let in_caret_node = |boundary: FfiBoundaryIdentity| FfiBoundaryIdentity {
            node,
            offset: boundary.offset.min(length),
        };
        Some(Caret {
            boundary: in_caret_node(caret.boundary),
            secondary_boundary: caret.secondary_boundary.map(in_caret_node),
            debug_rect: None,
            ..caret
        })
    }

    /// The row of a text node that the boundary of `caret` is in, if it is one.
    fn boundary_text_row(&self, caret: &Caret) -> Option<NodeSlotId> {
        let row = self.boundary_row(caret)?;
        let identities = self.host()?.row_identities(forced_read());
        identities
            .shell_facts(row)
            .is_some_and(|facts| kind_is_text(facts.kind))
            .then_some(row)
    }

    fn is_populated(&self, row: NodeSlotId) -> bool {
        self.host()
            .is_some_and(|host| host.read_rows(forced_read(), false, |rows| rows.paintable_row_is_populated(row)))
    }

    /// The rect that layout placed the box of `node` at on the page, if it has one.
    fn committed_rect(&self, node: NodeRef) -> Option<CssPixelRect> {
        let row = self.bound_row(node)?;
        self.host()?.read_rows(forced_read(), false, |rows| {
            rows.paintable_row_is_populated(row)
                .then(|| crate::painting::paintable_geometry::page_rect_or_default(rows, row).on_page())
        })
    }

    fn user_select_of_row(&mut self, row: NodeSlotId) -> u8 {
        let document = self.document;
        let Some(host) = document.document_core().style_engine_host() else {
            return user_select::AUTO;
        };
        let rows = host.fresh_rows(forced_read());
        box_user_select_used_value(self.main_thread, document, &rows, row)
    }

    /// The used value of `user-select` where `caret` is.
    fn user_select_at(&mut self, caret: &Caret) -> u8 {
        if let Some(row) = self.boundary_row(caret) {
            return self.user_select_of_row(row);
        }
        if self.is_populated(caret.paintable) {
            return self.user_select_of_row(caret.paintable);
        }
        user_select::AUTO
    }

    fn create_range(&mut self, start: (NodeRef, u32), end: (NodeRef, u32)) -> NonNull<RangeCell> {
        hooks::create_range(self.main_thread, start.0, start.1, end.0, end.1)
    }

    fn range_contains_point(&mut self, range: NonNull<RangeCell>, point: CssPixelPoint) -> bool {
        let (x, y) = (point.x.to_double(), point.y.to_double());
        // NB: A rect contains the points of its left and top edges, but not those of its right and bottom edges, so that
        //     the empty rect of a collapsed range contains no point.
        // SAFETY: The range lives on the stack, where the conservative scan finds it.
        // SAFETY: The selector runs on the main thread.
        range_get_client_rects(unsafe { crate::dom::bindings::OnMainThreadByContract::new() }, unsafe {
            range.as_ref()
        })
        .iter()
        .any(|rect| x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height)
    }

    fn node_of_input(&self, cell: Option<&NodeCell>) -> Option<NodeRef> {
        cell.map(|cell| NodeRef::from_cell(cell, self.main_thread))
    }

    fn is_active(&self) -> bool {
        document::is_active(self.document)
    }

    fn focus(&mut self, target: NodeRef, trigger: FocusTrigger) {
        run_focusing_steps(
            self.main_thread,
            Some(target),
            None,
            trigger,
            ScrollIntoViewOnFocus::Yes,
            RequestedFocusVisibility::Unspecified,
        );
    }

    /// The focus candidate of the press at `point`, see focus_candidate_inclusive_ancestor().
    fn focus_candidate_at(&mut self, point: CssPixelPoint) -> Option<NodeRef> {
        let hit_node = self.hit_node(point)?;
        focus_candidate_inclusive_ancestor(self.main_thread, hit_node)
    }

    /// The InputEventsTarget of the document for `for_node`.
    fn active_input_events_target(&mut self, for_node: NodeRef) -> Option<InputEventsTarget> {
        active_input_events_target(self.main_thread, self.document, Some(for_node))
    }

    fn set_user_selection(&mut self, anchor: (NodeRef, u32), focus: (NodeRef, u32), user_select: u8) {
        set_user_selection(
            self.main_thread,
            self.document,
            (anchor.0, anchor.1 as usize),
            (focus.0, focus.1 as usize),
            user_select,
        );
    }

    fn stop_updating_selection(&mut self) {
        self.state.stop();
        self.outcome.stopped = true;
    }

    /// The editing host that a press on `node` is for: the editing host of editable content, or the one editing host
    /// inside a non-editable ancestor whose box intersects that of `node`, up to the first focusable ancestor.
    fn associated_descendant_editing_host(&mut self, node: NodeRef) -> Option<NodeRef> {
        if is_editing_host(self.main_thread, node) {
            return Some(node);
        }
        if is_editable(self.main_thread, node) {
            return editing_host(self.main_thread, node).filter(|&host| is_editing_host(self.main_thread, host));
        }

        let hit_node_rect = self.committed_rect(node);

        let mut ancestor = Some(node);
        while let Some(current) = ancestor {
            let mut editing_host = None;
            let mut has_multiple_editing_hosts = false;
            let mut descendant = Some(current);
            while let Some(candidate) = descendant {
                if is_editing_host(self.main_thread, candidate) {
                    if editing_host.is_some() {
                        has_multiple_editing_hosts = true;
                        break;
                    }
                    editing_host = Some(candidate);
                }
                descendant = candidate.next_in_subtree(current);
            }

            if let Some(editing_host) = editing_host
                && !has_multiple_editing_hosts
            {
                // NB: An editing host inside the hit node is not what the click is on: The click landed on the hit node
                //     around it, as in its padding or below it.
                if current == node {
                    return None;
                }
                if let (Some(hit_node_rect), Some(editing_host_rect)) =
                    (hit_node_rect, self.committed_rect(editing_host))
                    && hit_node_rect.intersects(editing_host_rect)
                {
                    return Some(editing_host);
                }
            }

            if current != node {
                let ancestor_is_focusable = is_focusable(self.main_thread, current);
                // NB: Asking whether an element is focusable catches up its style, animations included, which can leave
                //     layout stale for what is read of it next.
                self.update_layout();
                if ancestor_is_focusable {
                    break;
                }
            }
            ancestor = current.parent_or_shadow_host();
        }
        None
    }

    fn is_uninteresting_whitespace_node(&self, node: NodeRef) -> bool {
        if !node.class_id().is_a(NodeClassId::Text) {
            return false;
        }
        let is_whitespace = {
            let text = node.read(self.main_thread);
            let units = text.data().units();
            (0..units.len()).all(|index| matches!(units.code_unit_at(index), 0x9 | 0xa | 0xc | 0xd | 0x20))
        };
        if !is_whitespace {
            return false;
        }
        let Some(row) = self.bound_row(node) else {
            return true;
        };
        let Some(host) = self.host() else {
            return true;
        };
        host.row_identities(forced_read()).parent_is_anonymous(row)
    }

    fn first_editable_leaf_descendant(&self, root: NodeRef) -> Option<NodeRef> {
        let is_editable_leaf_candidate =
            |node: NodeRef| !self.is_uninteresting_whitespace_node(node) && is_editable(self.main_thread, node);
        let mut descendant = Some(root);
        while let Some(node) = descendant {
            if is_editable_leaf_candidate(node) {
                let mut child = node.next_in_subtree(node);
                let mut has_editable_descendant = false;
                while let Some(candidate) = child {
                    if is_editable_leaf_candidate(candidate) {
                        has_editable_descendant = true;
                        break;
                    }
                    child = candidate.next_in_subtree(node);
                }
                if !has_editable_descendant {
                    return Some(node);
                }
            }
            descendant = node.next_in_subtree(root);
        }
        None
    }

    fn caret_position_from_editable_hit_node(&mut self, hit_node: NodeRef) -> Option<Caret> {
        let boundary_node = if is_editable_or_editing_host(self.main_thread, hit_node) {
            hit_node
        } else {
            let editing_host = self.associated_descendant_editing_host(hit_node)?;
            self.first_editable_leaf_descendant(editing_host)
                .unwrap_or(editing_host)
        };

        let row = self
            .bound_row(boundary_node)
            .filter(|&row| self.is_populated(row))
            .or_else(|| self.bound_row(hit_node).filter(|&row| self.is_populated(row)))?;
        Some(Caret {
            paintable: row,
            boundary: FfiBoundaryIdentity {
                node: node_identity_of(self.main_thread, boundary_node),
                offset: 0,
            },
            affinity_is_upstream: false,
            secondary_boundary: None,
            debug_rect: None,
        })
    }

    fn should_use_caret_position_from_editable_hit_node(
        &mut self,
        caret: Option<Caret>,
        hit_node: NodeRef,
        editing_host: NodeRef,
    ) -> bool {
        if !editing_host.is_inclusive_ancestor_of(hit_node) {
            return true;
        }
        let Some(caret) = caret else {
            return true;
        };
        let Some(boundary_node) = self.resolve(caret.boundary.node) else {
            return true;
        };
        if !editing_host.is_inclusive_ancestor_of(boundary_node) {
            return true;
        }
        boundary_node == editing_host && self.first_editable_leaf_descendant(editing_host).is_some()
    }

    fn prepare_mouse_selection(&mut self, point: CssPixelPoint) -> Option<Caret> {
        let (editable_hit_node_before_focus, editing_host_before_focus) = self.focus_for_press(point)?;
        self.caret_position_for_mouse_selection(point, editable_hit_node_before_focus, editing_host_before_focus)
    }

    /// Focuses what a press at `point` lands on, or the viewport if nothing there takes the focus. Answers the node that
    /// the press hit and its editing host, as they were before the focus moved, or None if the document has no layout.
    fn focus_for_press(&mut self, point: CssPixelPoint) -> Option<(Option<NodeRef>, Option<NodeRef>)> {
        if !self.update_layout() {
            return None;
        }

        // https://html.spec.whatwg.org/multipage/interaction.html#data-model:click-focusable-5
        // When a user activates a click focusable focusable area, the user agent must run the focusing steps on that
        // focusable area with focus trigger set to "click".
        // NOTE: Note that focusing is not an activation behavior, i.e. calling the click() method on an element or
        //       dispatching a synthetic click event on it won't cause the element to get focused.
        let editable_hit_node_before_focus = self.hit_node(point);
        let editing_host_before_focus = editable_hit_node_before_focus
            .filter(|node| node.class_id() != NodeClassId::HTMLSelectElement)
            .and_then(|node| self.associated_descendant_editing_host(node));

        let mut focus_candidate = editing_host_before_focus;
        if focus_candidate.is_none() {
            // The hit test above may have taken in a frame that was in flight, and a frame that renders SVG images flies
            // again, which leaves layout stale. The hit test below records again if its list isn't current, and recording
            // reads layout, so bring layout up to date first.
            if !self.update_layout() {
                return None;
            }
            focus_candidate = self.focus_candidate_at(point);
        }

        if let Some(focus_candidate) = focus_candidate {
            // NB: A press in a control that has the focus already is no new focus, but the user interacts with the control
            //     as much as with one that they move to, which a request with conditional mediation waits for.
            let was_focused_before = focused_area(self.document) == Some(focus_candidate);
            self.focus(focus_candidate, FocusTrigger::Click);
            if was_focused_before && is_text_control(&focus_candidate) {
                text_control_editing::user_interacted_with_web_authentication_field(self.main_thread, focus_candidate);
            }
        } else {
            // INTEROP: For clicks without a focusable target, focus the clicked document's viewport.
            self.focus(self.document, FocusTrigger::Other);
        }

        // https://html.spec.whatwg.org/multipage/interaction.html#sequential-focus-navigation-starting-point
        // The user agent may set it when the user indicates that it should be moved. For example, the user agent could set
        // it to the position of the user's click if the user clicks on the document contents.
        // INTEROP: Other engines move it to the node under a press that leaves the focus on the viewport, so that sequential
        //          navigation goes on from there. When an area has the focus, sequential navigation goes on from that area.
        // NB: The focus is checked after the focusing steps, since a blur handler may have focused another area.
        let focus_is_on_viewport =
            focused_area(self.document).is_none_or(|area| area.class_id().is_a(NodeClassId::Document));
        self.document
            .document_core()
            .set_sequential_focus_navigation_starting_point(
                editable_hit_node_before_focus.filter(|_| focus_is_on_viewport),
            );

        Some((editable_hit_node_before_focus, editing_host_before_focus))
    }

    fn caret_position_for_mouse_selection(
        &mut self,
        point: CssPixelPoint,
        editable_hit_node_before_focus: Option<NodeRef>,
        editing_host_before_focus: Option<NodeRef>,
    ) -> Option<Caret> {
        // NB: Focusing may have invalidated layout.
        if !self.update_layout() {
            return None;
        }

        // NB: Now we can do selection with a caret-position hit test. The pre-focus hit node is only preferred while it
        //     is still connected; focus handlers may have replaced it (e.g. an editor placeholder swapped for the real
        //     editing host), in which case the fresh hit test result points at the replacement.
        // NB: Text control padding belongs to the host element, while the selectable text lives in its user-agent shadow
        //     tree. Constrain the hit test to that text so padding clicks snap to its closest caret position.
        let mut caret = None;
        let mut caret_is_in_focused_text_control = false;
        if let Some(text_control) = focused_area(self.document).filter(is_text_control)
            && let Some(hit_node) = editable_hit_node_before_focus
            && is_shadow_including_inclusive_descendant_of(hit_node, text_control)
            && let Some(selection_scope) = text_node(&text_control)
        {
            caret = self.caret_position_from_point(point, Some(selection_scope));
            caret_is_in_focused_text_control = caret.is_some();
        }
        if caret.is_none() {
            caret = self.caret_of_displaced_press();
        }
        if caret.is_none() {
            caret = self.caret_position_from_point(point, None);
        }
        // NB: A text control inside an editing host keeps the caret a press on it places in its own text.
        if !caret_is_in_focused_text_control
            && let (Some(hit_node), Some(editing_host)) = (editable_hit_node_before_focus, editing_host_before_focus)
            && hit_node.is_connected()
            && self.should_use_caret_position_from_editable_hit_node(caret, hit_node, editing_host)
            && let Some(caret_from_hit_node) = self.caret_position_from_editable_hit_node(hit_node)
        {
            caret = Some(caret_from_hit_node);
        }
        let caret = caret?;

        // INTEROP: A click outside an editing host that resolves to a position beside it, in content that is not editable,
        //          places no selection.
        if let Some(secondary_boundary) = caret.secondary_boundary
            && let Some((node, offset)) = self.resolve_boundary(caret.boundary)
            && let Some((_, secondary_offset)) = self.resolve_boundary(secondary_boundary)
            && !is_editable_or_editing_host(self.main_thread, node)
            && node
                .children()
                .nth(offset.min(secondary_offset) as usize)
                .is_some_and(|beside| is_editing_host(self.main_thread, beside))
        {
            return None;
        }

        Some(caret)
    }

    /// https://w3c.github.io/selection-api/#selectstart-event
    fn dispatch_selectstart_event(&mut self, target: NodeRef) -> bool {
        // When the user agent is about to associate a new range newRange to the selection in response to a user initiated
        // action, the user agent must fire an event named selectstart, which bubbles and is cancelable, at the node
        // associated with the boundary point of newRange's start prior to changing the selection if the selection was
        // previously empty or the previously associated range was collapsed.
        // INTEROP: Blink and WebKit fire it for any press that starts a selection, whatever the selection was before, which
        //          is what lets a page keep the user from selecting its text at all.
        let selectstart = ak::fly_string!("selectstart");

        // If the event is canceled, the user agent must not change the selection.
        if !fire_an_event(
            self.main_thread,
            target,
            selectstart.raw_identity(),
            EVENT_INIT_BUBBLES | EVENT_INIT_CANCELABLE,
        ) {
            return false;
        }

        // NB: Dispatching an event may have disturbed the world.
        self.is_active()
    }

    /// Fires selectstart at the boundary of `caret`, and finds the caret position at `point` again, with the used value
    /// of `user-select` there, as a listener may have changed both.
    fn fire_selectstart_event(&mut self, point: CssPixelPoint, caret: Caret) -> Option<(Caret, u8)> {
        let target = self.resolve(caret.boundary.node)?;
        if !self.dispatch_selectstart_event(target) {
            return None;
        }

        // NB: A listener may have changed what the caret position points into, even if it left layout up to date.
        if !self.update_layout() {
            return None;
        }
        let hit_node = self.hit_node(point);
        let editing_host = hit_node.and_then(|node| self.associated_descendant_editing_host(node));
        let caret = self.caret_position_for_mouse_selection(point, hit_node, editing_host)?;
        let user_select = self.user_select_at(&caret);
        (user_select != user_select::NONE).then_some((caret, user_select))
    }

    fn form_control_selection_contains_position(target: InputEventsTarget, caret: &Caret) -> bool {
        if target.kind != InputEventsTargetKind::TextControl {
            return false;
        }
        let core = text_control_core(&target.node);
        let (start, end) = (core.selection_start(), core.selection_end());
        let (selection_start, selection_end) = (start.min(end), start.max(end));
        selection_start != selection_end
            && caret.boundary.offset >= selection_start
            && caret.boundary.offset <= selection_end
    }

    /// What the user selected in the document, if anything.
    fn selected_range(&self) -> Option<FlatRange> {
        let (start, end) = get_selection(self.document)?.composed_points(self.main_thread)?;
        FlatRange::between(self.main_thread, start, end)
    }

    fn selection_contains_position(&mut self, caret: &Caret) -> bool {
        let Some(boundary_node) = self.resolve(caret.boundary.node) else {
            return false;
        };

        if let Some(target) = self.active_input_events_target(boundary_node)
            && Self::form_control_selection_contains_position(target, caret)
        {
            return true;
        }

        self.selected_range()
            .is_some_and(|range| range.contains((boundary_node, caret.boundary.offset)))
    }

    /// Whether there is selected text at `point`, which is `viewport_point` in the layout viewport.
    pub(crate) fn has_selected_text_at(&mut self, point: CssPixelPoint, viewport_point: CssPixelPoint) -> bool {
        let Some(caret) = self.caret_position_from_point(point, None) else {
            return false;
        };
        let text = self
            .resolve(caret.boundary.node)
            .filter(|node| node.class_id().is_a(NodeClassId::Text));
        let (Some(text), Some(selected)) = (text, self.selected_range()) else {
            return false;
        };
        if !selected.contains((text, caret.boundary.offset)) || self.user_select_at(&caret) == user_select::NONE {
            return false;
        }
        let offset_in_text = |place: &BoundaryPlace| (place.container == text).then_some(place.offset);
        let start = offset_in_text(&selected.start).unwrap_or(0);
        let end = offset_in_text(&selected.end).unwrap_or_else(|| text.read(self.main_thread).length() as u32);
        let range = self.create_range((text, start), (text, end));
        self.range_contains_point(range, viewport_point)
    }

    /// Whether the selection holds a shadow host whose shadow tree `caret` is in.
    fn selection_contains_shadow_host_of(&mut self, caret: &Caret) -> bool {
        let (Some(node), Some(range)) = (self.resolve(caret.boundary.node), self.selected_range()) else {
            return false;
        };
        core::iter::successors(node.root().host(), |host| host.root().host()).any(|host| range.contains_start_of(host))
    }

    fn initiate_character_selection(&mut self, caret: &Caret, user_select: u8, shift_held: bool) -> bool {
        let Some(hit_node) = self.resolve(caret.boundary.node) else {
            return false;
        };

        let index = caret.boundary.offset;
        if let Some(active_target) = self.active_input_events_target(hit_node) {
            self.state.set_target(Some(active_target));

            if shift_held {
                active_target.set_selection_focus(self.main_thread, hit_node, index, caret.affinity_is_upstream);
            } else {
                active_target.set_selection_anchor(self.main_thread, hit_node, index, caret.affinity_is_upstream);
            }
        } else {
            self.state.set_target(None);

            if let Some(selection) = get_selection(self.document) {
                match selection.composed_anchor_point(self.main_thread) {
                    Some(anchor) if shift_held => self.set_user_selection(anchor, (hit_node, index), user_select),
                    _ => self.set_user_selection((hit_node, index), (hit_node, index), user_select),
                }
            }
        }

        self.state.mode.set(MouseSelectionMode::Character);
        true
    }

    /// The word at `offset` in `text`, whose row is `text_row`. A word runs on through inline elements into the text of
    /// other text nodes, as in super<span>cali</span>fragilistic, if those are in `tree` in the same order.
    fn word_boundaries_at(
        &mut self,
        tree: Document,
        text: NodeRef,
        text_row: NodeSlotId,
        offset: u32,
    ) -> ((NodeRef, u32), (NodeRef, u32)) {
        let document = self.document;
        let Some(host) = document.document_core().style_engine_host() else {
            return ((text, offset), (text, offset));
        };
        let inline_range = host_inline_word_range(host, text_row, offset as usize);
        let word_range = host_text_word_range(host, text_row, offset as usize);
        if let Some(range) = inline_range {
            let text_node = |identity: u32| {
                crate::css::style::style_nodes::node_for_style_node(document, identity)
                    .filter(|node| node.class_id().is_a(NodeClassId::Text))
            };
            if let (Some(start), Some(end)) = (text_node(range.start_text_node), text_node(range.end_text_node))
                && start.is_connected()
                && end.is_connected()
                && range.start_offset <= start.read(self.main_thread).length()
                && range.end_offset <= end.read(self.main_thread).length()
                && tree.compare((start, 0), (end, 0)) == Some(Ordering::Less)
            {
                return ((start, range.start_offset as u32), (end, range.end_offset as u32));
            }
        }
        (
            (text, word_range.start as u32),
            (text, (word_range.start + word_range.length) as u32),
        )
    }

    fn initiate_word_selection(&mut self, caret: &Caret, user_select: u8) -> bool {
        let Some(hit_node) = self
            .resolve(caret.boundary.node)
            .filter(|node| node.class_id().is_a(NodeClassId::Text))
        else {
            return false;
        };
        let hit_index = caret.boundary.offset;
        let Some(hit_text_row) = self.boundary_text_row(caret) else {
            return false;
        };

        let (start, end) = self.word_boundaries_at(Document::Dom, hit_node, hit_text_row, hit_index);

        let origin = self.create_range(start, end);
        self.state.origin.set(Some(origin));

        if let Some(target) = self.active_input_events_target(hit_node) {
            self.state.set_target(Some(target));
            target.set_selection_anchor(self.main_thread, start.0, start.1, false);
            target.set_selection_focus(self.main_thread, end.0, end.1, false);
        } else if get_selection(self.document).is_some() {
            self.state.set_target(None);
            self.set_user_selection(start, end, user_select);
        }

        self.state.mode.set(MouseSelectionMode::Word);
        true
    }

    fn initiate_paragraph_selection(&mut self, caret: &Caret, user_select: u8) -> bool {
        let Some(hit_node) = self
            .resolve(caret.boundary.node)
            .filter(|node| node.class_id().is_a(NodeClassId::Text))
        else {
            return false;
        };
        let hit_index = caret.boundary.offset;

        let target = self.active_input_events_target(hit_node);
        let text_control = target.filter(|target| target.kind == InputEventsTargetKind::TextControl);
        let (start, end) = if text_control.is_some() {
            let (start, end) = line_bounds_in_text(self.main_thread, hit_node, hit_index as usize);
            ((hit_node, start as u32), (hit_node, end as u32))
        } else {
            mouse_paragraph_bounds(self.main_thread, hit_node, hit_index)
        };
        let origin = self.create_range(start, end);
        self.state.origin.set(Some(origin));
        self.state.set_target(target);
        if let Some(target) = text_control {
            target.set_selection_anchor(self.main_thread, hit_node, start.1, false);
            target.set_selection_focus(self.main_thread, hit_node, end.1, false);
        } else {
            self.set_user_selection(start, end, user_select);
        }

        self.state.mode.set(MouseSelectionMode::Paragraph);
        true
    }

    fn press(&mut self, input: &MouseSelectionInput<'_>) -> bool {
        let point = input.point;
        let pressed_select = self.node_of_input(input.pressed_node).and_then(select_for_press);
        let previous_focus = focused_area(self.document);

        // INTEROP: A press focuses and selects what it hit before its events were dispatched, also where a listener covered
        //          that or moved it away from the pointer since, unless it is no longer rendered.
        if let Some(pressed) = input.pressed_position
            && self.update_layout()
            && self.is_displaced(&pressed, point)
        {
            self.displaced_press = Some(pressed);
        }

        let caret = self.prepare_mouse_selection(point);
        if let Some(select) = pressed_select
            && select.document() == self.document
            && self.is_active()
        {
            crate::html::select_rendering::handle_dropdown_mousedown(self.main_thread, select);
        }
        let Some(caret) = caret else {
            return false;
        };

        // NB: Pressing a button activates it, so a drag that starts on one does not select its label or the page around
        //     it.
        if let Some(hit_node) = self.hit_node(point) {
            if is_inside_button(hit_node) {
                return false;
            }
            if input.modifiers & MODIFIER_ALT == 0
                && is_inside_non_editable_draggable_element(self.main_thread, hit_node)
            {
                return false;
            }
        }

        // https://drafts.csswg.org/css-ui/#valdef-user-select-none
        // Attempting to start a selection in an element where user-select is none, such as by clicking in it or starting a
        // drag in it, must not cause a pre-existing selection to become unselected or to be affected in any way.
        if self.user_select_at(&caret) == user_select::NONE {
            return false;
        }

        let single_click = input.click_count == 1 && input.modifiers & MODIFIER_SHIFT == 0;
        // NB: The release and a drag hit test again, and would find what displaced the press.
        let preserve_selection = cfg!(target_os = "macos")
            && input.press_is_drag_candidate
            && single_click
            && self.rendered_displaced_press().is_none()
            && self.selection_contains_position(&caret);
        if preserve_selection {
            self.stop_updating_selection();
        }

        if single_click
            && crate::editing::document_editing::editing_of(&self.document)
                .is_some_and(|editing| editing.focused_control_selection_set_by_script.get())
            && let Some(hit_node) = self.resolve(caret.boundary.node)
            && let Some(target) = self.active_input_events_target(hit_node)
            && target.kind == InputEventsTargetKind::TextControl
            && Some(target.node) != previous_focus
        {
            let control = text_control_core(&target.node);
            if control.selection_start() != control.selection_end() {
                let Some((caret, _)) = self.fire_selectstart_event(point, caret) else {
                    return false;
                };
                let Some(hit_node) = self.resolve(caret.boundary.node) else {
                    return false;
                };
                if self.active_input_events_target(hit_node) != Some(target) {
                    return false;
                }
                self.state.set_target(Some(target));
                self.set_caret_for_auto_scroll(&caret);
                if !preserve_selection {
                    self.state.mode.set(MouseSelectionMode::Character);
                    return true;
                }
            }
        }

        if preserve_selection {
            self.outcome.preserved = true;
            return false;
        }

        let Some((caret, user_select)) = self.fire_selectstart_event(point, caret) else {
            return false;
        };

        let selection_started = match input.click_count {
            3.. => self.initiate_paragraph_selection(&caret, user_select),
            2 => self.initiate_word_selection(&caret, user_select),
            _ => self.initiate_character_selection(&caret, user_select, input.modifiers & MODIFIER_SHIFT != 0),
        };
        if !selection_started {
            return false;
        }
        debug_assert_ne!(self.state.mode.get(), MouseSelectionMode::None);
        self.set_caret_for_auto_scroll(&caret);
        true
    }

    fn set_caret_for_auto_scroll(&mut self, caret: &Caret) {
        // NB: Initiating the selection may run script (setting a selection inside an editing host runs the focusing
        //     steps on it), which may have rebuilt the layout tree and invalidated the caret position's box.
        if self.is_populated(caret.paintable) {
            self.outcome.caret_paintable = Some(caret.paintable);
        }
    }

    fn preserved_press_dragged(&mut self, input: &MouseSelectionInput<'_>) -> bool {
        if let Some(target) = self.state.target() {
            if self.active_input_events_target(target.node) != Some(target) {
                return false;
            }
            self.state.mode.set(MouseSelectionMode::Character);
            return true;
        }

        let point = input.point;
        let Some(caret) = self.prepare_mouse_selection(point) else {
            return false;
        };
        if self.user_select_at(&caret) == user_select::NONE {
            return false;
        }
        let Some((caret, user_select)) = self.fire_selectstart_event(point, caret) else {
            return false;
        };
        if !self.initiate_character_selection(&caret, user_select, false) {
            return false;
        }
        self.set_caret_for_auto_scroll(&caret);
        true
    }

    fn preserved_press_released(&mut self, input: &MouseSelectionInput<'_>) {
        if self.state.target().is_some() {
            return;
        }
        let Some(caret) = self.caret_position_from_point(input.point, None) else {
            return;
        };
        let Some(boundary_node) = self.resolve(caret.boundary.node) else {
            return;
        };
        if let Some(target) = self.active_input_events_target(boundary_node) {
            target.set_selection_anchor(
                self.main_thread,
                boundary_node,
                caret.boundary.offset,
                caret.affinity_is_upstream,
            );
        } else if let Some(selection) = get_selection(self.document) {
            selection.remove_all_ranges(self.main_thread);
            self.request_repaint();
        }
    }

    fn request_repaint(&mut self) {
        request_document_repaint(self.main_thread, self.document, DisplayListInvalidation::PaintCommands);
    }

    fn press_may_start_selection(&mut self, hit_node: NodeRef) -> bool {
        let mut node = Some(hit_node);
        while let Some(current) = node {
            if is_editable_or_editing_host(self.main_thread, current)
                || current.class_id() == NodeClassId::HTMLTextAreaElement
            {
                return true;
            }
            match current.class_id() {
                NodeClassId::HTMLInputElement => {
                    return input_state::facts(input_state::type_state(current)) & INPUT_FACT_HAS_SELECTABLE_TEXT != 0;
                }
                NodeClassId::HTMLImageElement
                | NodeClassId::HTMLAudioElement
                | NodeClassId::HTMLVideoElement
                | NodeClassId::HTMLSelectElement
                | NodeClassId::HTMLEmbedElement
                | NodeClassId::HTMLButtonElement => return false,
                // NB: These elements take the box their display gives only where they show their fallback content.
                NodeClassId::HTMLCanvasElement | NodeClassId::HTMLObjectElement
                    if element_box_kind(self.main_thread, current) != ElementBoxKind::FromDisplay =>
                {
                    return false;
                }
                _ => {}
            }
            if current.is_element() && creates_a_hyperlink(self.main_thread, current) {
                return false;
            }
            node = crate::dom::queries::flat_tree_parent(current);
        }
        true
    }

    fn move_caret_for_context_menu_press(
        &mut self,
        point: CssPixelPoint,
        hit_node: NodeRef,
        editing_host: Option<NodeRef>,
    ) {
        if !self.press_may_start_selection(hit_node) {
            return;
        }

        // The caret position may lie in selectable text beside a node that is not selectable itself.
        if let Some(row) = self.bound_row(hit_node)
            && !is_editable_or_editing_host(self.main_thread, hit_node)
            && self.user_select_of_row(row) == user_select::NONE
        {
            return;
        }

        let Some(caret) = self.caret_position_for_mouse_selection(point, Some(hit_node), editing_host) else {
            return;
        };
        if self.selection_contains_position(&caret) || self.user_select_at(&caret) == user_select::NONE {
            return;
        }

        let Some((caret, user_select)) = self.fire_selectstart_event(point, caret) else {
            return;
        };

        if self.initiate_character_selection(&caret, user_select, false) {
            self.stop_updating_selection();
        }
    }

    fn context_menu_press(&mut self, input: &MouseSelectionInput<'_>) -> bool {
        let point = input.point;
        // Focus the clicked control before dispatching contextmenu so the menu acts on that control.
        if !self.update_layout() {
            return false;
        }

        let hit_node = self.hit_node(point);
        let editing_host = hit_node.and_then(|node| self.associated_descendant_editing_host(node));

        if !self.update_layout() {
            return false;
        }
        let mut focus_candidate = self.focus_candidate_at(point);
        // A text control inside the editing host takes the press itself.
        if editing_host.is_some() && !focus_candidate.is_some_and(|candidate| is_text_control(&candidate)) {
            focus_candidate = editing_host;
        }
        match focus_candidate {
            Some(candidate) => self.focus(candidate, FocusTrigger::Click),
            // INTEROP: As for a left click, a right click without a focusable target focuses the document's viewport.
            None => self.focus(self.document, FocusTrigger::Other),
        }

        // NB: Focusing may have run script that navigated away from the document.
        if !self.is_active() {
            return false;
        }

        // NB: Focus and blur listeners may have changed the document, so the press is hit tested again on up to date
        //     layout before the caret moves.
        if !self.update_layout() {
            return false;
        }
        let hit_node = self.hit_node(point);
        let editing_host = hit_node.and_then(|node| self.associated_descendant_editing_host(node));

        if let Some(hit_node) = hit_node {
            self.move_caret_for_context_menu_press(point, hit_node, editing_host);
        }

        // NB: Moving the caret fires selectstart, which may have disturbed the world.
        self.is_active()
    }

    /// The extent of the selection's focus where it extends to `caret`: the boundary of `caret`, or, at an atomic or
    /// replaced box, which exposes both of its DOM edges as possible caret positions, the edge away from `anchor`.
    fn caret_boundary_for_selection_focus(&mut self, caret: &Caret, anchor: (NodeRef, u32)) -> FfiBoundaryIdentity {
        let Some(secondary_boundary) = caret.secondary_boundary else {
            return caret.boundary;
        };
        let (Some(primary), Some(secondary)) = (
            self.resolve_boundary(caret.boundary),
            self.resolve_boundary(secondary_boundary),
        ) else {
            return caret.boundary;
        };
        let tree = Document::ordering_selection_between(self.main_thread, anchor.0, primary.0);
        let place_of = |point| BoundaryPlace::of_boundary_point(tree, point);
        if place_of(anchor).focus_takes_secondary(tree, &place_of(primary), &place_of(secondary)) {
            return secondary_boundary;
        }
        caret.boundary
    }

    fn extend(&mut self, input: &MouseSelectionInput<'_>) {
        let point = input.point;
        if self.state.mode.get() == MouseSelectionMode::None {
            return;
        }

        // Selection driven through an input events target (a text control or editing host) is constrained to that
        // target's scope, so the selection keeps tracking the mouse after it leaves the target.
        let target = self.state.target();
        let constraint_scope = target.and_then(|target| target.mouse_selection_scope(self.main_thread));

        // NB: A selection scoped to a text control or editing host keeps tracking the mouse over such an overlay.
        if constraint_scope.is_none()
            && let Some(hit) = self.hit_test(point)
            && let Some(row) = hit.row
            && let Some(host) = self.host()
        {
            let position = host.read_rows(forced_read(), false, |rows| {
                crate::painting::style_queries::position(rows, row)
            });
            if is_unselectable_overlay(hit.is_text_fragment, position, || self.user_select_of_row(row)) {
                return;
            }
        }

        let Some(caret) = self.caret_position_from_point(point, constraint_scope) else {
            return;
        };

        let mut focus_boundary = caret.boundary;
        let mut anchor = None;

        if let Some(selection_anchor) =
            get_selection(self.document).and_then(|selection| selection.composed_anchor_point(self.main_thread))
        {
            focus_boundary = self.caret_boundary_for_selection_focus(&caret, selection_anchor);
        }

        let Some((mut focus_node, mut focus_index)) = self.resolve_boundary(focus_boundary) else {
            return;
        };

        // In word and paragraph selection modes, extend selection by whole words and lines/paragraphs.
        let mode = self.state.mode.get();
        let target = target.filter(|target| {
            mode != MouseSelectionMode::Paragraph || target.kind == InputEventsTargetKind::TextControl
        });
        if mode != MouseSelectionMode::Character
            && let Some(origin) = self.state.origin.get()
            && focus_node.class_id().is_a(NodeClassId::Text)
        {
            let extended = if mode == MouseSelectionMode::Word {
                let Some(text_row) = self.boundary_text_row(&Caret {
                    boundary: focus_boundary,
                    ..caret
                }) else {
                    return;
                };
                let tree = match target {
                    Some(_) => Document::Dom,
                    None => Document::Selectable,
                };
                let word = self.word_boundaries_at(tree, focus_node, text_row, focus_index);
                // SAFETY: The state keeps the range alive.
                extend_by_granularity(
                    self.main_thread,
                    unsafe { origin.as_ref() },
                    MouseSelectionGranularity::Word,
                    (focus_node, focus_index),
                    word,
                )
            } else {
                // For input/textarea, find line boundaries using newline characters.
                // For regular content, find paragraph boundaries using block elements.
                let granularity = if target.is_some() {
                    MouseSelectionGranularity::Line
                } else {
                    MouseSelectionGranularity::Paragraph
                };
                let point = (focus_node, focus_index);
                // SAFETY: The state keeps the range alive.
                extend_by_granularity(
                    self.main_thread,
                    unsafe { origin.as_ref() },
                    granularity,
                    point,
                    (point, point),
                )
            };
            if let Some((extended_anchor, (extended_focus, extended_focus_index))) = extended {
                anchor = Some(extended_anchor);
                focus_node = extended_focus;
                focus_index = extended_focus_index;
            }
        }

        if let Some(target) = target {
            if let Some((anchor_node, anchor_offset)) = anchor {
                target.set_selection_anchor(self.main_thread, anchor_node, anchor_offset, false);
            }
            // The hit test affinity only applies when the focus is exactly the hit position; word and paragraph selection
            // modes override the focus with segment boundaries.
            let focus_affinity_is_upstream = mode == MouseSelectionMode::Character
                && focus_boundary.node == caret.boundary.node
                && focus_index == caret.boundary.offset
                && caret.affinity_is_upstream;
            target.set_selection_focus(self.main_thread, focus_node, focus_index, focus_affinity_is_upstream);
        } else if let Some(selection) = get_selection(self.document) {
            match anchor.or_else(|| selection.composed_anchor_point(self.main_thread)) {
                Some(selection_anchor) => {
                    let user_select = self.user_select_at(&caret);
                    self.set_user_selection(selection_anchor, (focus_node, focus_index), user_select);
                }
                None => {
                    let user_select = self.user_select_at(&caret);
                    self.set_user_selection((focus_node, focus_index), (focus_node, focus_index), user_select);
                }
            }

            self.request_repaint();
        }
    }

    fn dictionary_lookup_range(&mut self, input: &MouseSelectionInput<'_>) -> Option<NonNull<RangeCell>> {
        let caret = self.caret_position_from_point(input.point, None)?;
        let (text, offset) = self.resolve_boundary(caret.boundary)?;
        if !text.class_id().is_a(NodeClassId::Text)
            || text.read(self.main_thread).core().is_password_input_text()
            || self.user_select_at(&caret) == user_select::NONE
        {
            return None;
        }

        let point = input.viewport_point;
        if let Some(target) = self.active_input_events_target(text)
            && target.kind == InputEventsTargetKind::TextControl
            && text_node(&target.node) == Some(text)
        {
            let core = text_control_core(&target.node);
            let (start, end) = (core.selection_start(), core.selection_end());
            if start != end {
                let range = self.create_range((text, start), (text, end));
                if self.range_contains_point(range, point) {
                    return Some(range);
                }
            }
        } else if let Some(range) = get_selection(self.document).and_then(|selection| selection.range())
            && self.range_contains_point(range, point)
        {
            return Some(range);
        }

        let row = self.boundary_text_row(&caret)?;
        for index in (offset.saturating_sub(1)..=offset).rev() {
            let (start, end) = self.word_boundaries_at(Document::Dom, text, row, index);
            let range = self.create_range(start, end);
            if self.range_contains_point(range, point) {
                return Some(range);
            }
        }
        None
    }

    /// A right-click on a misspelled word selects exactly the misspelling, so the menu's guesses replace just that.
    fn select_context_menu_misspelling(&mut self, input: &MouseSelectionInput<'_>) -> bool {
        if !self
            .document
            .document_core()
            .has_style_flag(DOCUMENT_STYLE_HAS_SPELLING_MARKERS)
        {
            return false;
        }
        let Some(caret) = self.caret_position_from_point(input.point, None) else {
            return false;
        };
        let Some(text) = self
            .resolve(caret.boundary.node)
            .filter(|node| node.class_id().is_a(NodeClassId::Text))
        else {
            return false;
        };
        let Some(marker) = spelling_marker_containing(text, caret.boundary.offset as usize) else {
            return false;
        };
        let (start, end) = (marker.start as u32, marker.end as u32);
        let range = self.create_range((text, start), (text, end));
        if !self.range_contains_point(range, input.viewport_point) {
            return false;
        }

        // A field that didn't take focus has nowhere for a guess to go.
        let Some(target) = self.active_input_events_target(text) else {
            return false;
        };
        target.set_selection_anchor(self.main_thread, text, start, false);
        target.set_selection_focus(self.main_thread, text, end, false);
        self.stop_updating_selection();

        self.outcome.misspelling = Some((NonNull::from(text.cell()), start, end));
        true
    }

    fn select_context_menu_text(&mut self, input: &MouseSelectionInput<'_>) -> bool {
        let Some(caret) = self.caret_position_from_point(input.point, None) else {
            return false;
        };
        if cfg!(target_os = "macos") && !self.selection_contains_position(&caret) {
            self.select_text_at_context_menu_position(input, &caret);
        }
        self.selection_contains_position(&caret) || self.selection_contains_shadow_host_of(&caret)
    }

    fn select_text_at_context_menu_position(&mut self, input: &MouseSelectionInput<'_>, caret: &Caret) {
        let viewport_point = input.viewport_point;
        let user_select = self.user_select_at(caret);
        let hit_node = self
            .resolve(caret.boundary.node)
            .filter(|node| node.class_id().is_a(NodeClassId::Text));
        let hit_text_row = self.boundary_text_row(caret);
        let (Some(hit_node), Some(hit_text_row)) = (hit_node, hit_text_row) else {
            return;
        };
        if user_select == user_select::NONE {
            return;
        }

        // A link's text selects the whole link, unless the link is editable. Text that reaches the link through a shadow tree
        // is not among the link's descendants, so it selects as a word.
        if let Some(link) = self.node_of_input(input.link)
            && link.is_ancestor_of(hit_node)
            && !is_editable_or_editing_host(self.main_thread, hit_node)
        {
            let length = hit_node.read(self.main_thread).length() as u32;
            let range = self.create_range((hit_node, 0), (hit_node, length));
            if !self.range_contains_point(range, viewport_point) {
                return;
            }

            if !self.dispatch_selectstart_event(hit_node) || !link.is_ancestor_of(hit_node) {
                return;
            }

            if get_selection(self.document).is_some() {
                let child_count = link.children().count() as u32;
                self.set_user_selection((link, 0), (link, child_count), user_select);
            }
            self.stop_updating_selection();
            return;
        }

        // The caret position is merely the boundary closest to the pointer, so only select text if the pointer is on it,
        // which can also be the word ending at that boundary.
        let offset = caret.boundary.offset;
        let range = match context_menu_url_token(self.main_thread, hit_node, offset as usize) {
            Some((token_start, token_end)) => {
                self.create_range((hit_node, token_start as u32), (hit_node, token_end as u32))
            }
            None => {
                let mut range = None;
                for offset in [offset, offset.max(1) - 1] {
                    let document = self.document;
                    let Some(host) = document.document_core().style_engine_host() else {
                        return;
                    };
                    let word_range = host_text_word_range(host, hit_text_row, offset as usize);
                    let word = self.create_range(
                        (hit_node, word_range.start as u32),
                        (hit_node, (word_range.start + word_range.length) as u32),
                    );
                    range = Some(word);
                    if self.range_contains_point(word, viewport_point) {
                        break;
                    }
                }
                let Some(range) = range else {
                    return;
                };
                range
            }
        };

        // NB: Selecting nothing in a password of white space alone would give away that it has nothing else.
        let is_whitespace_only = {
            // SAFETY: The range lives on the stack, where the conservative scan finds it.
            let ((_, start), (_, end)) = range_boundary_points(self.main_thread, unsafe { range.as_ref() });
            let text = hit_node.read(self.main_thread);
            let units = text.data().units();
            let code_units = (start as usize..end as usize).map(|index| units.code_unit_at(index));
            char::decode_utf16(code_units).all(|code_point| code_point.is_ok_and(char::is_whitespace))
        };
        if !hit_node.read(self.main_thread).core().is_password_input_text() && is_whitespace_only {
            return;
        }
        if !self.range_contains_point(range, viewport_point) {
            return;
        }

        // NB: The range follows what a listener changes, unless the listener takes the text away.
        if !self.dispatch_selectstart_event(hit_node) {
            return;
        }
        // SAFETY: The range lives on the stack, where the conservative scan finds it.
        let ((start_node, start_offset), (end_node, end_offset)) =
            range_boundary_points(self.main_thread, unsafe { range.as_ref() });
        if NodeRef::from(start_node) != hit_node || NodeRef::from(end_node) != hit_node {
            return;
        }

        if let Some(target) = self.active_input_events_target(hit_node) {
            target.set_selection_anchor(self.main_thread, hit_node, start_offset, false);
            target.set_selection_focus(self.main_thread, hit_node, end_offset, false);
        } else if get_selection(self.document).is_some() {
            self.set_user_selection((hit_node, start_offset), (hit_node, end_offset), user_select);
        }
        self.stop_updating_selection();
    }

    fn caret_hit_test_overlay(&mut self, input: &MouseSelectionInput<'_>) -> bool {
        if !self.update_layout() {
            return false;
        }
        let point = input.point;
        let Some(caret) = self.caret_position_from_point(point, None) else {
            ak::dbgln!(
                "Caret hit test: point=({}, {}) no caret position",
                point.x.to_double(),
                point.y.to_double()
            );
            return false;
        };
        let document = self.document;
        let is_populated = self.is_populated(caret.paintable);
        let layout_node = match document.document_core().style_engine_host() {
            Some(host) if is_populated => {
                let read = host.begun_read_of_script_call(forced_read());
                describe_box(self.main_thread, document, host, read, caret.paintable)
            }
            _ => "(gone)".into(),
        };
        let boundary = self
            .resolve(caret.boundary.node)
            .map_or_else(|| "(gone)".into(), |node| describe_node(self.main_thread, node));
        ak::dbgln!(
            "Caret hit test: point=({}, {}) boundary=({}, {}) layout_node={} debug_rect={:?}",
            point.x.to_double(),
            point.y.to_double(),
            boundary,
            caret.boundary.offset,
            layout_node,
            caret.debug_rect
        );
        self.outcome.debug_rect = caret.debug_rect;
        caret.debug_rect.is_some()
    }

    /// The point (`x`, `y`), unless either is negative or it is beyond the size of the viewport.
    fn point_in_viewport(&self, x: f64, y: f64) -> Option<CssPixelPoint> {
        let position = CssPixelPoint {
            x: CssPixels::nearest_value_for(x),
            y: CssPixels::nearest_value_for(y),
        };
        let viewport = viewport_rect(self.document);
        // FIXME: This should account for the size of the scroll bar.
        let is_outside = x < 0.0 || y < 0.0 || position.x > viewport.width || position.y > viewport.height;
        (!is_outside).then_some(position)
    }

    /// Hands `visit` the element associated with each box under `position`, see [`Self::for_each_hit`].
    fn for_each_hit_element(
        &mut self,
        position: CssPixelPoint,
        walk: HitWalk,
        mut visit: impl FnMut(NodeRef) -> ControlFlow<()>,
    ) {
        self.for_each_hit(position, walk, |selector, _, hit| {
            selector.visit_hit_element(hit, &mut visit)
        });
    }

    /// Hands `visit` the hit of each box under `position`, topmost first, until it breaks. With
    /// [`HitWalk::TopmostFirst`], the topmost box is tried alone before the walk of all of them, which a break at the
    /// topmost box then skips.
    pub(super) fn for_each_hit(
        &mut self,
        position: CssPixelPoint,
        walk: HitWalk,
        mut visit: impl FnMut(&mut Self, &DocumentHost, &FfiPointHit) -> ControlFlow<()>,
    ) {
        let Some(query) = self.hit_test_query(None) else {
            return;
        };
        let document = self.document;
        let Some(host) = document.document_core().style_engine_host() else {
            return;
        };
        let mut skipped_hits = 0;
        if walk == HitWalk::TopmostFirst {
            let read = host.begun_read_of_script_call(forced_read());
            let Some(hit) = topmost_point_hit(host, read, &query, position.into()) else {
                return;
            };
            if visit(self, host, &hit).is_break() {
                return;
            }
            skipped_hits = 1;
        }
        let read = host.begun_read_of_script_call(forced_read());
        for hit in all_point_hits(host, read, &query, position.into())
            .iter()
            .skip(skipped_hits)
        {
            if visit(self, host, hit).is_break() {
                return;
            }
        }
    }

    fn visit_hit_element(
        &mut self,
        hit: &FfiPointHit,
        visit: &mut impl FnMut(NodeRef) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        let Some(node) = self.resolve(hit.node) else {
            return ControlFlow::Continue(());
        };
        // NB: Text fragments use their DOM parent element, or the host when directly under a shadow root.
        let element = if node.is_element() {
            Some(node)
        } else if node.class_id().is_a(NodeClassId::Text) {
            node.parent()
                .and_then(|parent| {
                    if parent.is_shadow_root() {
                        parent.host()
                    } else {
                        Some(parent)
                    }
                })
                .filter(|parent| parent.is_element())
        } else {
            None
        };
        match element {
            Some(element) => visit(element),
            None => ControlFlow::Continue(()),
        }
    }

    /// https://drafts.csswg.org/cssom-view/#dom-document-caretpositionfrompoint
    fn caret_position_for_script(
        &mut self,
        x: f64,
        y: f64,
        shadow_roots: &[&NodeCell],
    ) -> Option<(NodeRef, u32, Option<ClientRect>)> {
        // 1. If there is no viewport associated with the document, return null.
        // 2. If either argument is negative, x is greater than the viewport width excluding the size of a rendered scroll
        //    bar (if any), or y is greater than the viewport height excluding the size of a rendered scroll bar (if any),
        //    return null.
        // NB: Ensure the layout tree exists prior to hit testing, and that the viewport has its size.
        self.update_layout_of_sized_viewport(UpdateLayoutReason::DocumentCaretPositionFromPoint);
        let position = self.point_in_viewport(x, y)?;

        // 3. If at the coordinates x,y in the viewport no text insertion point indicator would have been inserted when
        //    applying the transforms that apply to the descendants of the viewport, return null.
        let caret = self.caret_position_from_point(position, None)?;

        // 4. If at the coordinates x,y in the viewport a text insertion point indicator would have been inserted in a
        //    text entry widget which is also a replaced element, when applying the transforms that apply to the
        //    descendants of the viewport, return a caret position with its properties set as follows:
        //      caret node: The node corresponding to the text entry widget.
        //      caret offset: The amount of 16-bit units to the left of where the text insertion point indicator would
        //      have inserted.
        let (mut start_node, mut start_offset) = self.resolve_boundary(caret.boundary)?;
        let mut boundary_in_text_control = None;
        if let Some(text_control) = start_node.root().host().filter(is_text_control) {
            boundary_in_text_control = Some((start_node, start_offset));
            // NB: Only the text node of the value counts, and not that of a placeholder.
            if text_node(&text_control) != Some(start_node) {
                start_offset = 0;
            }
            start_node = text_control;
        }

        // 5. Otherwise, retarget shadow tree positions whose roots are not allowed by options.shadowRoots.
        let is_allowed = |shadow_root: NodeRef| {
            shadow_roots.iter().any(|&allowed| {
                let allowed = NodeRef::from_cell(allowed, self.main_thread);
                is_shadow_including_inclusive_descendant_of(allowed, shadow_root)
            })
        };
        let mut shadow_root = Some(start_node.root()).filter(|root| root.is_shadow_root());
        while let Some(root) = shadow_root
            && !is_allowed(root)
        {
            let host = root.host().expect("a shadow root has a host");
            let host_parent = host.parent()?;
            start_offset = host.read(self.main_thread).index() as u32;
            start_node = host_parent;
            boundary_in_text_control = None;
            shadow_root = Some(start_node.root()).filter(|root| root.is_shadow_root());
        }

        // https://drafts.csswg.org/cssom-view/#dom-caretposition-getclientrect
        // NB: The client rect is that of a collapsed range at the caret position, which is worked out here as layout is
        //     up to date. It is only given where a caret would have been painted.
        let client_rect = caret.debug_rect.map(|_| {
            let boundary = boundary_in_text_control.unwrap_or((start_node, start_offset));
            let range = self.create_range(boundary, boundary);
            // SAFETY: The range lives on the stack, where the conservative scan finds it, and the selector runs on the
            //         main thread.
            range_get_bounding_client_rect(unsafe { crate::dom::bindings::OnMainThreadByContract::new() }, unsafe {
                range.as_ref()
            })
        });
        Some((start_node, start_offset, client_rect))
    }

    fn paste_for_middle_click(&mut self, input: &MouseSelectionInput<'_>) -> bool {
        let point = input.point;
        let Some(caret) = self.caret_position_from_point(point, None) else {
            return false;
        };

        let Some(hit_node) = self
            .resolve(caret.boundary.node)
            .filter(|&node| is_middle_click_paste_target(self.main_thread, node))
        else {
            return false;
        };

        if let Some(focus_candidate) = self.focus_candidate_at(point) {
            self.focus(focus_candidate, FocusTrigger::Click);
        } else if let Some(editing_host) = editing_host(self.main_thread, hit_node) {
            self.focus(editing_host, FocusTrigger::Click);
        }

        let Some(target) = self.active_input_events_target(hit_node) else {
            return false;
        };

        target.set_selection_anchor(self.main_thread, hit_node, caret.boundary.offset, false);
        true
    }
}

/// The identity of `node`, as DOM::NodeIdentity::of() gives it.
fn node_identity_of(main_thread: &MainThread<'_>, node: NodeRef) -> FfiNodeIdentity {
    if node.class_id().is_a(NodeClassId::Document) {
        return FfiNodeIdentity {
            style_node: 0,
            is_document: true,
        };
    }
    FfiNodeIdentity {
        style_node: node
            .read(main_thread)
            .core()
            .style_node_id()
            .map_or(0, StyleNodeID::raw),
        is_document: false,
    }
}

/// The sizes of the scrollbars and resizers of the page at `zoom_level`, as Web::ChromeMetrics makes them.
fn chrome_metrics(zoom_level: f64) -> FfiChromeMetrics {
    debug_assert!(zoom_level > 0.0);
    // So we can still use device_pixels_per_css_pixel transforms at paint time.
    let inverse_zoom = CssPixels::nearest_value_for(1.0 / zoom_level);
    let scaled = |zoom_invariant: i64| CssPixels::from_integer(zoom_invariant) * inverse_zoom;
    FfiChromeMetrics {
        scroll_thumb_min_length: scaled(24),
        scroll_thumb_padding_thin: scaled(2),
        scroll_thumb_thickness_thin: scaled(7),
        scroll_thumb_thickness: scaled(11),
        scroll_gutter_thickness: scaled(15),
        resize_gripper_size: scaled(12),
        resize_gripper_padding: scaled(2),
    }
}

/// See [`MouseSelector::hit_test_at_time`].
pub(super) fn hit_test(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    point: CssPixelPoint,
    visual_animation_sample_time_ns: Option<i64>,
) -> Option<Hit> {
    MouseSelector::new(main_thread, &MouseSelection::idle(), document)
        .hit_test_at_time(point, visual_animation_sample_time_ns)
}

/// Focuses what a press at `point` in the visual viewport of `document` lands on, as a press of the mouse does.
pub(super) fn focus_for_press(main_thread: &mut MainThread<'_>, document: NodeRef, point: CssPixelPoint) {
    MouseSelector::new(main_thread, &MouseSelection::idle(), document).focus_for_press(point);
}

/// What a press at `point` in the visual viewport of `document` is on, for [`MouseSelectionStep::Press`] to use after the
/// events of the press were dispatched.
pub fn pressed_position(cx: impl OnMainThread, document: &NodeCell, point: CssPixelPoint) -> Option<PressedPosition> {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    MouseSelector::new(&mut main_thread, &MouseSelection::idle(), document).pressed_position(point)
}

/// Takes `step` of the selection `state` that follows the mouse in `document`, the active document of the navigable whose
/// pointers hold the state. Runs script.
pub fn mouse_selection_step(
    cx: impl OnMainThread,
    state: &MouseSelection,
    document: &NodeCell,
    step: MouseSelectionStep,
    input: &MouseSelectionInput<'_>,
) -> MouseSelectionOutcome {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    let mut selector = MouseSelector::new(&mut main_thread, state, document);
    let answer = match step {
        MouseSelectionStep::Press => selector.press(input),
        MouseSelectionStep::ContextMenuPress => selector.context_menu_press(input),
        MouseSelectionStep::PreservedPressDragged => selector.preserved_press_dragged(input),
        MouseSelectionStep::PreservedPressReleased => {
            selector.preserved_press_released(input);
            false
        }
        MouseSelectionStep::Extend => {
            selector.extend(input);
            false
        }
        MouseSelectionStep::DictionaryLookup => {
            let range = selector.dictionary_lookup_range(input);
            selector.outcome.lookup_range = range;
            range.is_some()
        }
        MouseSelectionStep::SelectContextMenuMisspelling => selector.select_context_menu_misspelling(input),
        MouseSelectionStep::SelectContextMenuText => selector.select_context_menu_text(input),
        MouseSelectionStep::PasteForMiddleClick => selector.paste_for_middle_click(input),
        MouseSelectionStep::CaretHitTestOverlay => selector.caret_hit_test_overlay(input),
    };
    selector.outcome.answer = answer;
    selector.outcome
}

/// What caretPositionFromPoint() answers for `document`: the offset node, the offset, and the client rect of the caret
/// position, if a caret would have been painted there.
/// https://drafts.csswg.org/cssom-view/#dom-document-caretpositionfrompoint
///
/// # Safety
///
/// The document and the shadow roots must be live. The offset node is only guaranteed to stay alive until the caller
/// next calls into C++, so the caller must root it, as wrapping it does, before then.
pub unsafe fn document_caret_position_from_point<'a>(
    cx: impl crate::dom::bindings::OnMainThread,
    document: &'a NodeCell,
    x: f64,
    y: f64,
    shadow_roots: &[&NodeCell],
) -> Option<(&'a NodeCell, u32, Option<ClientRect>)> {
    let (mut main_thread, document_ref) = crate::dom::bindings::main_thread_and_node(cx, document);
    let state = MouseSelection::idle();
    let mut selector = MouseSelector::new(&mut main_thread, &state, document_ref);
    let (node, offset, client_rect) = selector.caret_position_for_script(x, y, shadow_roots)?;
    // SAFETY: The node is in the document, which keeps it alive until the caller next calls into C++.
    Some((unsafe { &*core::ptr::from_ref(node.cell()) }, offset, client_rect))
}

/// Where the collapsed range starts and ends that caretRangeFromPoint() answers for `document`.
/// https://github.com/w3c/csswg-drafts/pull/12362
///
/// # Safety
///
/// The document must be live. The node is only guaranteed to stay alive until the caller next calls into C++, so the
/// caller must root it, as making a range with it does, before then.
pub unsafe fn document_caret_range_from_point(
    cx: impl crate::dom::bindings::OnMainThread,
    document: &NodeCell,
    x: f64,
    y: f64,
) -> Option<(&NodeCell, u32)> {
    let (mut main_thread, document_ref) = crate::dom::bindings::main_thread_and_node(cx, document);
    let state = MouseSelection::idle();
    let mut selector = MouseSelector::new(&mut main_thread, &state, document_ref);
    let (node, offset, _) = selector.caret_position_for_script(x, y, &[])?;
    // NB: A caret offset in a text control counts code units of its value, which are not boundary points of the control.
    let offset = if is_text_control(&node) { 0 } else { offset };
    // SAFETY: The node is in the document, which keeps it alive until the caller next calls into C++.
    Some((unsafe { &*core::ptr::from_ref(node.cell()) }, offset))
}

/// What elementFromPoint() answers for `context`, a document or a shadow root.
/// https://drafts.csswg.org/cssom-view/#dom-document-elementfrompoint
///
/// # Safety
///
/// The context must be live. The element is only guaranteed to stay alive until the caller next calls into C++, so the
/// caller must root it, as wrapping it does, before then.
pub unsafe fn element_from_point(
    cx: impl crate::dom::bindings::OnMainThread,
    context: &NodeCell,
    x: f64,
    y: f64,
) -> Option<&NodeCell> {
    let (mut main_thread, context) = crate::dom::bindings::main_thread_and_node(cx, context);
    let state = MouseSelection::idle();
    let document = context.document();
    let mut selector = MouseSelector::new(&mut main_thread, &state, document);

    // 1. If either argument is negative, x is greater than the viewport width excluding the size of a rendered scroll
    //    bar (if any), or y is greater than the viewport height excluding the size of a rendered scroll bar (if any), or
    //    there is no viewport associated with the document, return null and terminate these steps.
    // NB: Ensure the layout tree exists prior to hit testing, and that the viewport has its size.
    selector.update_layout_of_sized_viewport(UpdateLayoutReason::DocumentElementFromPoint);
    let position = selector.point_in_viewport(x, y)?;

    // 2. If there is a box in the viewport that would be a target for hit testing at coordinates x,y, when applying the transforms
    //    that apply to the descendants of the viewport, return the associated element and terminate these steps.
    // INTEROP: Chrome and Safari retarget hit elements against the document or shadow root making the query.
    // https://dom.spec.whatwg.org/#retarget
    let mut hit_element = None;
    selector.for_each_hit_element(position, HitWalk::TopmostFirst, |element| {
        hit_element = Some(retarget_node(element, context));
        ControlFlow::Break(())
    });

    // 3. If the document has a root element, return the root element and terminate these steps.
    // 4. Return null.
    let element = hit_element.or_else(|| document_element(document))?;
    // SAFETY: The element is in the document, which keeps it alive until the caller next calls into C++.
    Some(unsafe { &*core::ptr::from_ref(element.cell()) })
}

/// Whether the point (`x`, `y`) is in the viewport of `document`, and the shadow tree that the element associated with the
/// topmost box there is in, if it is in one, has a root that `is_allowed_shadow_root` allows, as highlightsFromPoint()
/// asks.
/// https://drafts.csswg.org/css-highlight-api-1/#dom-highlightregistry-highlightsfrompoint
pub fn point_is_in_viewport_outside_other_shadow_trees(
    cx: impl crate::dom::bindings::OnMainThread,
    document: &NodeCell,
    x: f64,
    y: f64,
    is_allowed_shadow_root: impl Fn(&NodeCell) -> bool,
) -> bool {
    let (mut main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let state = MouseSelection::idle();
    let mut selector = MouseSelector::new(&mut main_thread, &state, document);

    //    * x is negative
    //    * y is negative
    //    * x is greater than the viewport width excluding the size of a rendered scroll bar (if any)
    //    * y is greater than the viewport height excluding the size of a rendered scroll bar (if any)
    // NB: Ensure the layout tree exists prior to hit testing, and that the viewport has its size.
    selector.update_layout_of_sized_viewport(UpdateLayoutReason::DocumentElementFromPoint);
    let Some(position) = selector.point_in_viewport(x, y) else {
        return false;
    };

    //    * The topmost box in the viewport in paint order that would be a target for hit testing at coordinates x,y
    //      when applying the transforms that apply to the descendants of the viewport, has an element associated to
    //      it that's in a shadow tree whose shadow root is not contained by options.shadowRoots.
    // AD-HOC: If the element is inside a UA internal shadow root, retarget to the host, as elementFromPoint()
    //         does. UA internal shadow roots can never be passed in options.shadowRoots.
    let mut root = None;
    selector.for_each_hit_element(position, HitWalk::TopmostFirst, |element| {
        root = Some(crate::editing::document_editing::host_outside_user_agent_shadow_trees(element).root());
        ControlFlow::Break(())
    });
    root.is_none_or(|root| !root.is_shadow_root() || is_allowed_shadow_root(root.cell()))
}

/// Hands `append` each element of what elementsFromPoint() answers for `context`, a document or a shadow root, in
/// order. The element is only guaranteed to stay alive until `append` next calls into C++, so it must root it, as
/// wrapping it does, before then.
/// https://drafts.csswg.org/cssom-view/#dom-document-elementsfrompoint
pub fn elements_from_point(
    cx: impl crate::dom::bindings::OnMainThread,
    context: &NodeCell,
    x: f64,
    y: f64,
    mut append: impl FnMut(&NodeCell),
) {
    let (mut main_thread, context) = crate::dom::bindings::main_thread_and_node(cx, context);
    let state = MouseSelection::idle();
    let document = context.document();
    let mut selector = MouseSelector::new(&mut main_thread, &state, document);

    // 1. Let sequence be a new empty sequence.
    // NB: The nodes are only compared, as the document keeps them alive.
    let mut sequence = Vec::new();

    // 2. If either argument is negative, x is greater than the viewport width excluding the size of a rendered scroll bar (if any),
    //    or y is greater than the viewport height excluding the size of a rendered scroll bar (if any),
    //    or there is no viewport associated with the document, return sequence and terminate these steps.
    // NB: Ensure the layout tree exists prior to hit testing, and that the viewport has its size.
    selector.update_layout_of_sized_viewport(UpdateLayoutReason::DocumentElementsFromPoint);
    let Some(position) = selector.point_in_viewport(x, y) else {
        return;
    };

    // 3. For each box in the viewport, in paint order, starting with the topmost box, that would be a target for
    //    hit testing at coordinates x,y even if nothing would be overlapping it, when applying the transforms that
    //    apply to the descendants of the viewport, append the associated element to sequence.
    // INTEROP: Chrome and Safari retarget hit elements against the document or shadow root making the query.
    // https://dom.spec.whatwg.org/#retarget
    selector.for_each_hit_element(position, HitWalk::All, |element| {
        let element = retarget_node(element, context);
        // NB: Avoid duplicates when multiple boxes resolve or retarget to the same element.
        if !sequence.contains(&element) {
            sequence.push(element);
        }
        ControlFlow::Continue(())
    });

    // 4. If the document has a root element, and the last item in sequence is not the root element,
    //    append the root element to sequence.
    if let Some(root_element) = document_element(document)
        && sequence.last() != Some(&root_element)
    {
        sequence.push(root_element);
    }

    // 5. Return sequence.
    for element in sequence {
        append(element.cell());
    }
}
