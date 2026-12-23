/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of the input of pointing devices that need the tree, style and layout of a document, for
//! Bindings/Rust/src/ui_events and Page/EventHandler.cpp.

use core::ptr::NonNull;

use crate::css::css_pixels::CssPixelPoint;
use crate::css::style::arrival_walk::record_hover;
use crate::css::style::style_nodes::node_for_style_node;
use crate::css::style::tree::StyleNodeID;
use crate::dom::bindings::{OnMainThread, OnMainThreadByContract, main_thread_and_node};
use crate::dom::cssom_view::{MouseEventGeometry, document_and_host, forced_read, layout_node};
use crate::dom::hooks::{self, GeometryRead};
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::dom::visual_viewport;
pub use crate::html::input_interaction::{
    committed_slider_value, drag_slider_to, end_slider_drag, may_drag_slider, slider_dragged_by_press, slider_value,
};
use crate::html::offset_parent::flat_tree_parent_element;
pub use crate::html::popover::LightDismissEventType;
use crate::html::{dialog, mouse_selection, press_targets};
use crate::layout::node_data::{
    GENERATED_FOR_AFTER, GENERATED_FOR_BACKDROP, GENERATED_FOR_BEFORE, NodeKind, NodeSlotId,
};
use crate::layout::row_reads::RowIdentities;
use crate::render_state::DocumentHost;
use crate::render_state::mouse_event_is_outdated as host_mouse_event_is_outdated;
use crate::stage::MainThread;

unsafe extern "C" {
    /// Makes `node`, or none where it is null, the hovered node of the document.
    fn web_dom_document_set_hovered_node(document: &NodeCell, node: Option<&NodeCell>);
}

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
    if let Some(host) = document_and_host(&main_thread, document_node) {
        // A node that is no element hovers the element it is inside of.
        let element = node.and_then(|node| {
            let (_, node) = main_thread_and_node(cx, node);
            if node.is_element() {
                Some(node)
            } else {
                node.parent().filter(|parent| parent.is_element())
            }
        });
        let target = element.and_then(|element| element.read(&main_thread).core().style_node_id());
        record_hover(host, document_node, target);
    }
    // SAFETY: The nodes are live.
    unsafe { web_dom_document_set_hovered_node(document, node) };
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
        if rows.shell_facts(slot)?.kind == NodeKind::Viewport {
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
    let host = document_and_host(main_thread, document)?;
    let rows = host.row_identities(forced_read());
    let mut node_of_row = NodeOfRow::of_node(main_thread, node)?;
    if matches!(
        rows.generated_for(slot),
        GENERATED_FOR_BACKDROP | GENERATED_FOR_AFTER | GENERATED_FOR_BEFORE
    ) {
        let generator = rows.style_node(slot)?;
        node_of_row = NodeOfRow::StyleNode(generator);
        if let Some(generator_row) = rows.bound_row(generator).filter(|&row| rows.shell_facts(row).is_some()) {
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
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    hooks::prepare_geometry_read(&mut main_thread, document, GeometryRead::MouseSelection).is_rendered
}

/// What a hit test finds under a pointer.
pub struct Hit {
    pub node: Option<NonNull<NodeCell>>,
    /// The box that was hit, which is not always one of the node's own, if it is committed.
    pub slot: Option<NodeSlotId>,
}

/// Hit tests `document` at `position` in its visual viewport.
pub fn hit_test(cx: impl OnMainThread, document: &NodeCell, position: CssPixelPoint) -> Option<Hit> {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    let (node, slot) = mouse_selection::hit_test(&mut main_thread, document, position)?;
    Some(Hit {
        node: node.map(|node| NonNull::from(node.cell())),
        slot,
    })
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

/// The box of the layout node of `element`, if it has one.
pub fn box_of_element(cx: impl OnMainThread, element: &NodeCell) -> Option<NodeSlotId> {
    let (main_thread, element) = main_thread_and_node(cx, element);
    layout_node(
        &main_thread,
        document_and_host(&main_thread, element.document())?,
        element,
    )
}

/// The position in the viewport of the content navigable that the box in `slot` of the layout of `document` shows, of
/// `position` in the visual viewport of the document, or none if that box shows no content navigable.
pub fn position_in_content_navigable(
    cx: impl OnMainThread,
    document: &NodeCell,
    slot: NodeSlotId,
    position: CssPixelPoint,
) -> Option<CssPixelPoint> {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    let facts = hooks::prepare_geometry_read(&mut main_thread, document, GeometryRead::DocumentState);
    let geometry = MouseEventGeometry::of_document(&main_thread, document, &facts);
    geometry.position_in_content_navigable(slot, position)
}

/// Whether the mouse event with the id `input_event_id` is older than the newest pointer move that `document` heard of,
/// which notes the id of one that is not.
pub fn mouse_event_is_outdated(cx: impl OnMainThread, document: &NodeCell, input_event_id: u64) -> bool {
    let (main_thread, document) = main_thread_and_node(cx, document);
    document_and_host(&main_thread, document)
        .is_some_and(|host| host_mouse_event_is_outdated(host, input_event_id, false))
}

/// The id of the last pointer input that `document` handled, or 0.
pub fn last_handled_pointer_input_event(cx: impl OnMainThread, document: &NodeCell) -> u64 {
    let (main_thread, document) = main_thread_and_node(cx, document);
    document_and_host(&main_thread, document).map_or(0, DocumentHost::last_handled_pointer_input_event)
}

/// Focuses what a press of a touch or a pen at `position` lands on, as a press of the primary button of a mouse does.
pub fn focus_for_press(cx: impl OnMainThread, document: &NodeCell, position: CssPixelPoint) {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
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
    let (mut main_thread, target) = main_thread_and_node(cx, target);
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

/// See [`event_dispatch_target`], for C++, which has `slot` replaced with the box the coordinates are relative to.
///
/// # Safety
///
/// The node must be live, the slot must hold a box of the layout of its document, and the call must be made on the main
/// thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_event_dispatch_target(
    node: &NodeCell,
    slot: &mut NodeSlotId,
) -> Option<NonNull<NodeCell>> {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, node) = main_thread_and_node(unsafe { OnMainThreadByContract::new() }, node);
    let (target, box_of_coordinates) = event_dispatch_target(&main_thread, node, *slot)?;
    *slot = box_of_coordinates;
    Some(NonNull::from(target.cell()))
}
