/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of the input of pointing devices that need the tree, style and layout of a document, for
//! Bindings/Rust/src/ui_events and Bindings/Rust/src/page/pointers.

use crate::dom::queries::hovered_element_of;
use core::ptr::NonNull;

use crate::css::css_pixels::CssPixelPoint;
use crate::css::element_states;
use crate::css::style::arrival_walk::record_hover;
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::css::style::sheet_input::host_if_made;
use crate::css::style::style_nodes::node_for_style_node;
use crate::css::style::tree::StyleNodeID;
use crate::dom::bindings::main_thread_and_node;
use crate::dom::bindings::{OnMainThread, may_run_script_and_node};
use crate::dom::cssom_view::{ContentNavigablePointer, MouseEventGeometry, forced_read, layout_node, unscaled};
use crate::dom::document::{self, UpdateLayoutReason};
use crate::dom::entry_node::EntryNode;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::dom::visual_viewport;
pub use crate::html::content_viewport::report_viewport_ahead_of_input;
use crate::html::hover_link::enclosing_link_element;
pub use crate::html::input_interaction::{
    committed_slider_value, drag_slider_to, end_slider_drag, may_drag_slider, slider_dragged_by_press, slider_value,
};
use crate::html::navigable_container::{natural_size_of_shown_content_document, zoom_of_content_navigable};
use crate::html::offset_parent::flat_tree_parent_element;
pub use crate::html::popover::LightDismissEventType;
pub use crate::html::select_rendering::{choose_pressed_list_box_option, report_list_box_choice};
use crate::html::{cursor, dialog, focus, mouse_selection, press_targets};
use crate::layout::node_data::{
    GENERATED_FOR_AFTER, GENERATED_FOR_BACKDROP, GENERATED_FOR_BEFORE, NodeKind, NodeSlotId,
};
use crate::layout::row_reads::RowIdentities;
use crate::painting::ffi::{event_dispatch_target_of_paintable, render_state_has_paintable_row};
use crate::render_state::DocumentHost;
use crate::render_state::mouse_event_is_outdated as host_mouse_event_is_outdated;
use crate::stage::MainThread;

/// Notes that the boundary events of a pointer target a node of `document`, so that the removal of one moves the target.
pub fn note_pointer_boundary_target(cx: impl OnMainThread, document: &NodeCell) {
    let (main_thread, document) = main_thread_and_node(cx, document);
    document
        .read(&main_thread)
        .document_core()
        .note_pointer_boundary_target();
}

/// Moves the hover of `document` to `node`, which the boundary events of the mouse move to, or away from it.
pub fn set_hovered_node(cx: impl OnMainThread, document: &NodeCell, node: Option<&NodeCell>) {
    // The style's hover follows the node the events hover. A hover beside the host may have moved it already, while the
    // hovered node of the events stayed.
    let (main_thread, document_node) = main_thread_and_node(cx, document);
    let hovered_node = node.map(|node| NodeRef::from_cell(node, &main_thread));
    if let Some(host) = host_if_made(document_node) {
        let target = hovered_node
            .and_then(hovered_element_of)
            .and_then(|element| element.read(&main_thread).core().style_node_id());
        record_hover(host, document_node, target);
    }
    document_node.document_core().set_hovered_node(hovered_node);
    if node.is_some() {
        note_pointer_boundary_target(cx, document);
    }
}

/// The node that a row of the layout is of.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NodeOfRow {
    Document,
    /// An element or a text node.
    StyleNode(StyleNodeID),
}

impl NodeOfRow {
    fn of_node(main_thread: &MainThread<'_>, node: NodeRef) -> Option<Self> {
        if node.is_document() {
            return Some(Self::Document);
        }
        node.read(main_thread).core().style_node_id().map(Self::StyleNode)
    }

    fn of_row(rows: &RowIdentities, slot: NodeSlotId) -> Option<Self> {
        if rows.is_anonymous(slot) {
            return None;
        }
        // The document has no StyleNodeID; its row is the viewport.
        if rows.row_facts(slot)?.kind == NodeKind::Viewport {
            return Some(Self::Document);
        }
        rows.style_node(slot).map(Self::StyleNode)
    }

    fn is_element(self) -> bool {
        matches!(self, Self::StyleNode(style_node) if style_node.element_index().is_some())
    }

    fn is_text(self) -> bool {
        self != Self::Document && !self.is_element()
    }

    fn resolve(self, document: NodeRef) -> Option<NodeRef> {
        match self {
            Self::Document => Some(document),
            Self::StyleNode(style_node) => node_for_style_node(document, style_node.raw()),
        }
    }
}

/// The node that the events of a pointer over `node`, in the box in `slot`, are dispatched to, which is an element unless
/// the pointer is over nothing but the viewport, and the box that their coordinates are relative to.
fn event_dispatch_target(
    main_thread: &MainThread<'_>,
    node: NodeRef,
    mut slot: NodeSlotId,
) -> Option<(NodeRef, NodeSlotId)> {
    let document = node.document();
    let host = host_if_made(document)?;
    let rows = host.row_identities(forced_read());
    let mut node_of_row = NodeOfRow::of_node(main_thread, node)?;
    if matches!(
        rows.generated_for(slot),
        GENERATED_FOR_BACKDROP | GENERATED_FOR_AFTER | GENERATED_FOR_BEFORE
    ) {
        let generator = rows.style_node(slot)?;
        node_of_row = NodeOfRow::StyleNode(generator);
        if let Some(generator_row) = rows.bound_row(generator) {
            slot = generator_row;
        }
    }

    // NB: Text dispatches to its parent element in the flat tree, which has no box of its own when it is
    //     `display: contents`. The walk below still finds the box the event coordinates are relative to.
    let text_parent = node_of_row
        .is_text()
        .then(|| node_of_row.resolve(document))
        .flatten()
        .and_then(flat_tree_parent_element);

    while !node_of_row.is_element() {
        if let Some(node_of_this_row) = NodeOfRow::of_row(&rows, slot)
            && node_of_this_row != node_of_row
        {
            node_of_row = node_of_this_row;
            continue;
        }
        let Some(parent) = rows.parent(slot) else {
            break;
        };
        slot = parent;
    }
    Some((text_parent.or_else(|| node_of_row.resolve(document))?, slot))
}

/// Brings the whole layout of `document` up to date for the events of a pointer, and answers whether the document has the
/// committed box of its viewport.
pub fn update_layout(cx: impl OnMainThread, document: &NodeCell) -> bool {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    document::update_layout(
        &mut main_thread,
        document,
        UpdateLayoutReason::EventHandlerHandleMouseDown,
    );
    document.cpp_flags().is_rendered()
}

/// What a hit test finds under a pointer.
pub struct Hit {
    pub node: Option<NonNull<NodeCell>>,
    /// The box that was hit, which is not always one of the node's own, if it is committed.
    pub slot: Option<NodeSlotId>,
    /// The box whose resize handle was hit, if one was.
    pub resize_handle: Option<NodeSlotId>,
    pub is_scrollbar: bool,
    pub is_text_fragment: bool,
    /// The offset in the text of the node that was hit, or 0.
    pub index_in_node: usize,
}

/// Hit tests `document` at `position` in its visual viewport.
pub fn hit_test(cx: impl OnMainThread, document: &NodeCell, position: CssPixelPoint) -> Option<Hit> {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    let hit = mouse_selection::hit_test(&mut main_thread, document, position)?;
    Some(Hit {
        node: hit.node.map(|node| NonNull::from(node.cell())),
        slot: hit.row,
        resize_handle: hit.resize_handle,
        is_scrollbar: hit.is_scrollbar,
        is_text_fragment: hit.is_text_fragment,
        index_in_node: hit.index_in_node,
    })
}

/// The element that a tick of the render clock's lane hovered as it took the pointer move with the id `input_event_id`,
/// if one did.
pub fn lane_hover_target(cx: impl OnMainThread, document: &NodeCell, input_event_id: u64) -> Option<NonNull<NodeCell>> {
    let (_, document) = main_thread_and_node(cx, document);
    let target = host_if_made(document)?.lane_hover_target_for(input_event_id)??;
    node_for_style_node(document, target.raw()).map(|node| NonNull::from(node.cell()))
}

/// See [`event_dispatch_target`].
pub fn event_dispatch_target_of_hit(
    cx: impl OnMainThread,
    node: &NodeCell,
    slot: NodeSlotId,
) -> Option<(NonNull<NodeCell>, NodeSlotId)> {
    let (main_thread, node) = main_thread_and_node(cx, node);
    let (target, slot) = event_dispatch_target(&main_thread, node, slot)?;
    Some((NonNull::from(target.cell()), slot))
}

/// The node that a wheel event over the box in `slot` of the layout of `document` is dispatched to, and the box that its
/// offset is relative to.
pub fn wheel_event_target_of_box(
    cx: impl OnMainThread,
    document: &NodeCell,
    slot: NodeSlotId,
) -> Option<(NonNull<NodeCell>, NodeSlotId)> {
    let (main_thread, document) = main_thread_and_node(cx, document);
    let (target, target_slot) = wheel_event_target(&main_thread, document, slot)?;
    Some((NonNull::from(target.cell()), target_slot))
}

fn wheel_event_target(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    slot: NodeSlotId,
) -> Option<(NodeRef, NodeSlotId)> {
    let host = host_if_made(document)?;
    let node = event_dispatch_target_of_paintable(host, slot);
    let node = if node.is_document {
        document
    } else {
        node_for_style_node(document, node.style_node)?
    };
    // NB: Search for the first parent of the hit target that's an element.
    let (target, target_slot) = event_dispatch_target(main_thread, node, slot)?;
    let target_slot = if render_state_has_paintable_row(host, target_slot) {
        target_slot
    } else {
        slot
    };
    Some((target, target_slot))
}

/// The box of the layout node of `element`, if it has one.
pub fn box_of_element(cx: impl OnMainThread, element: &NodeCell) -> Option<NodeSlotId> {
    let (main_thread, element) = main_thread_and_node(cx, element);
    layout_node(&main_thread, host_if_made(element.document())?, element)
}

/// The pseudo-element that generated the box in `slot` of the layout of `document`, as [`box_of_wheel_target`] takes it.
pub fn generated_for(cx: impl OnMainThread, document: &NodeCell, slot: NodeSlotId) -> u8 {
    let (_, document) = main_thread_and_node(cx, document);
    host_if_made(document).map_or(0, |host| host.row_identities(forced_read()).generated_for(slot))
}

/// The box that the wheel events of a gesture go on to go to: that of `node`, or of its pseudo-element `generated_for`,
/// unless that is 0. None if `document` has the node no more, or the node has no such box.
pub fn box_of_wheel_target(
    cx: impl OnMainThread,
    document: &NodeCell,
    node: &NodeCell,
    generated_for: u8,
) -> Option<NodeSlotId> {
    let (main_thread, document) = main_thread_and_node(cx, document);
    let (_, node) = main_thread_and_node(cx, node);
    if node.document() != document || !node.is_connected() {
        return None;
    }
    let rows = host_if_made(document)?.row_identities(forced_read());
    let slot = if node == document {
        rows.bound_viewport_row()?
    } else {
        let style_node = node.read(&main_thread).core().style_node_id()?;
        match generated_for {
            0 => rows.bound_row(style_node)?,
            _ => rows.bound_pseudo_element_row(style_node, generated_for)?,
        }
    };
    // A hit on text is a hit on the text's parent, which has the paintable row that events are dispatched from.
    if rows.row_facts(slot)?.kind == NodeKind::TextNode {
        return rows.parent(slot);
    }
    Some(slot)
}

/// The box of the viewport of `document`, if it has one.
pub fn box_of_viewport(cx: impl OnMainThread, document: &NodeCell) -> Option<NodeSlotId> {
    let (_, document) = main_thread_and_node(cx, document);
    host_if_made(document)?
        .row_identities(forced_read())
        .bound_viewport_row()
}

/// The position in the viewport of the content navigable that the box in `slot` of the layout of `document` shows, of
/// `position` in the visual viewport of the document, or none if that box shows no content navigable, or `pointer` hits
/// the container itself there.
pub fn position_in_content_navigable(
    cx: impl OnMainThread,
    document: &NodeCell,
    slot: NodeSlotId,
    position: CssPixelPoint,
    pointer: ContentNavigablePointer,
) -> Option<CssPixelPoint> {
    let (main_thread, document) = main_thread_and_node(cx, document);
    let geometry = MouseEventGeometry::of_document(&main_thread, document);
    // NB: The paint facts of the box have the natural size as of the last frame, which may be older than the layout.
    let container = host_if_made(document)?
        .row_identities(forced_read())
        .style_node(slot)
        .and_then(|container| node_for_style_node(document, container.raw()));
    let natural_size = container
        .and_then(natural_size_of_shown_content_document)
        .unwrap_or_default();
    let position = geometry.position_in_content_navigable(slot, &natural_size, position, pointer)?;
    let zoom = container.map_or(1.0, zoom_of_content_navigable);
    Some(CssPixelPoint::new(
        unscaled(position.x, zoom),
        unscaled(position.y, zoom),
    ))
}

/// Whether the mouse event with the id `input_event_id` is older than the newest pointer move that `document` heard of,
/// which notes the id of one that is not.
pub fn mouse_event_is_outdated(cx: impl OnMainThread, document: &NodeCell, input_event_id: u64) -> bool {
    let (_, document) = main_thread_and_node(cx, document);
    host_if_made(document).is_some_and(|host| host_mouse_event_is_outdated(host, input_event_id, false))
}

/// The id of the last pointer input that `document` handled, or 0.
pub fn last_handled_pointer_input_event(cx: impl OnMainThread, document: &NodeCell) -> u64 {
    let (_, document) = main_thread_and_node(cx, document);
    host_if_made(document).map_or(0, DocumentHost::last_handled_pointer_input_event)
}

/// Focuses what a press of a touch or a pen at `position` lands on, as a press of the primary button of a mouse does.
pub fn focus_for_press(cx: impl OnMainThread, document: &NodeCell, position: CssPixelPoint) {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    mouse_selection::focus_for_press(&mut main_thread, document, position);
}

/// See [`press_targets::target_for_click_event`].
pub fn target_for_click_event(
    cx: impl OnMainThread,
    down_target: Option<&NodeCell>,
    up_target: &NodeCell,
    pointer_capture_target: Option<&NodeCell>,
) -> Option<NonNull<NodeCell>> {
    let node = |cell| main_thread_and_node(cx, cell).1;
    press_targets::target_for_click_event(down_target.map(node), node(up_target), pointer_capture_target.map(node))
        .map(|target| NonNull::from(target.cell()))
}

/// See [`press_targets::link_reached_by_click`].
pub fn link_reached_by_click(cx: impl OnMainThread, click_target: &NodeCell) -> Option<NonNull<NodeCell>> {
    let (main_thread, click_target) = main_thread_and_node(cx, click_target);
    press_targets::link_reached_by_click(&main_thread, click_target).map(|link| NonNull::from(link.cell()))
}

/// Whether a press of the middle button on `node` may start a middle button scroll.
pub fn middle_press_may_scroll(cx: impl OnMainThread, node: &NodeCell) -> bool {
    let (main_thread, node) = main_thread_and_node(cx, node);
    press_targets::middle_press_may_scroll(&main_thread, node)
}

/// Whether the text at `node` has words that a dictionary lookup can find.
pub fn has_words_to_look_up(cx: impl OnMainThread, node: &NodeCell) -> bool {
    press_targets::has_words_to_look_up(main_thread_and_node(cx, node).1)
}

pub fn document_element(cx: impl OnMainThread, document: &NodeCell) -> Option<NonNull<NodeCell>> {
    let (_, document) = main_thread_and_node(cx, document);
    crate::dom::cssom_view::document_element(document).map(|element| NonNull::from(element.cell()))
}

/// The focused area of `document`, if it has one.
pub fn focused_area_of(cx: impl OnMainThread, document: &NodeCell) -> Option<NonNull<NodeCell>> {
    let (_, document) = main_thread_and_node(cx, document);
    focus::focused_area(document).map(|node| NonNull::from(node.cell()))
}

/// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-active
pub fn set_being_activated(cx: impl OnMainThread, element: &NodeCell, active: bool) {
    let (mut main_thread, element) = may_run_script_and_node(cx, element);
    flush_deferred_style_change_event(&mut main_thread, element.document());
    element_states::set_being_activated(&mut main_thread, element, active);
}

/// https://drafts.csswg.org/selectors-4/#useraction-pseudos
pub fn set_node_and_ancestors_being_activated(cx: impl OnMainThread, node: &NodeCell, active: bool) {
    let (mut main_thread, node) = may_run_script_and_node(cx, node);
    flush_deferred_style_change_event(&mut main_thread, node.document());
    element_states::set_node_and_ancestors_being_activated(&mut main_thread, Some(node), active);
}

/// Whether `node` is in a link, as the flat tree has it.
pub fn is_in_link(cx: impl OnMainThread, node: &NodeCell) -> bool {
    let (main_thread, node) = main_thread_and_node(cx, node);
    enclosing_link_element(&main_thread, node).is_some()
}

/// `node` and its shadow-including ancestors, innermost first.
pub fn for_each_shadow_including_inclusive_ancestor(
    cx: impl OnMainThread,
    node: &NodeCell,
    mut callback: impl FnMut(NonNull<NodeCell>),
) {
    let (_, node) = main_thread_and_node(cx, node);
    for ancestor in core::iter::successors(Some(node), |node| node.parent_or_shadow_host()) {
        callback(NonNull::from(ancestor.cell()));
    }
}

/// The node that the event path of a child of `parent` goes on to: its host where it is a shadow root.
pub fn next_in_event_path_of_child(cx: impl OnMainThread, parent: &NodeCell) -> &NodeCell {
    let (_, node) = main_thread_and_node(cx, parent);
    let next = Some(node)
        .filter(|node| node.is_shadow_root())
        .and_then(|root| root.host())
        .unwrap_or(node);
    // SAFETY: The shadow root keeps its host alive.
    unsafe { &*core::ptr::from_ref(next.cell()) }
}

pub fn is_element(cx: impl OnMainThread, node: &NodeCell) -> bool {
    main_thread_and_node(cx, node).1.is_element()
}

/// Runs light dismiss activities for a trusted pointer event of `event_type` whose target is `target`, and which is at
/// `client` in the viewport.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#run-light-dismiss-activities
pub fn run_light_dismiss_activities(
    cx: impl OnMainThread,
    target: &NodeCell,
    event_type: LightDismissEventType,
    client: CssPixelPoint,
) {
    let (mut main_thread, target) = may_run_script_and_node(cx, target);
    dialog::run_light_dismiss_activities(
        &mut main_thread,
        target,
        event_type,
        client.x.to_double(),
        client.y.to_double(),
    );
}

/// Maps `position` from the visual viewport of `document` to its layout viewport.
pub fn map_to_layout_viewport(cx: impl OnMainThread, document: &NodeCell, position: CssPixelPoint) -> CssPixelPoint {
    visual_viewport::map_to_layout_viewport(cx, document, position)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_shows_image_cursor(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    cursor::shows_image_cursor(document)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_refresh_image_cursor(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter_to_run_script();
    cursor::refresh_image_cursor(&mut main_thread, document);
}
