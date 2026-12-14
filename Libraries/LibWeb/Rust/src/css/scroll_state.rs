/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The scroll state of a document: its pending scroll events, the snap areas its scroll containers are snapped to, and
//! its scroll-state() query containers with the state their queries read.

use core::cell::{Cell, OnceCell, UnsafeCell};
use std::collections::HashMap;

use libcompositing_rust::css_pixels::FfiCssPixelPoint;
use libcompositing_rust::scrolling::{SnapAreaIdentity, SnappedAreas};
use libgc_api::Trace;

use crate::css::parser::query_parser::{
    SCROLL_STATE_EDGE_BOTTOM, SCROLL_STATE_EDGE_LEFT, SCROLL_STATE_EDGE_RIGHT, SCROLL_STATE_EDGE_TOP,
    SCROLL_STATE_SNAPPED_X, SCROLL_STATE_SNAPPED_Y,
};
use crate::css::style::arrivals::web_css_request_frame_for_first_recorded_input;
use crate::css::style::boundary::StyleChange;
use crate::css::style::tree::StyleNodeID;
use crate::dom::box_description::{FfiAsyncScrollNodeStableId, async_scroll_node_stable_id, dom_node_of_row};
use crate::dom::cssom_view::{PendingScrollEvents, last_relative_scroll_direction, set_last_relative_scroll_direction};
use crate::dom::node::NodeCell;
use crate::dom::node_core::NodeMember;
use crate::dom::node_directory::unique_id;
use crate::dom::node_ref::NodeRef;
use crate::dom::rare_extras::{ensure_rare_extras, rare_extras};
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::layout::node_facts::{kind_and_style_make_scroll_container, kind_is_text};
use crate::layout::render_state_row_scroll_offset;
use crate::layout::shell_reads::{layout_row_bound_to_style_node, layout_row_containing_block_if_live};
use crate::painting::ffi::{
    FfiOptionalOverflowData, layout_row_paintable_maximum_scroll_offset, layout_row_paintable_minimum_scroll_offset,
    layout_row_paintable_wheel_scrollable_axes, render_state_has_paintable_row, render_state_is_scroll_snap_container,
    render_state_paintable_scrollable_overflow, render_state_sticky_device_offset,
};
use crate::painting::host::FfiSnapAreaIdentity;
use crate::painting::style_queries::is_sticky_position;
use crate::render_state::{ArenaChange, BegunRead, DocumentHost};
use crate::stage::MainThread;

/// The state a scroll-state() query reads. stuck, scrollable and scrolled are sets of physical edges, and snapped is a
/// set of physical axes, encoded with the SCROLL_STATE_EDGE_* and SCROLL_STATE_SNAPPED_* bits of the query parser.
/// https://drafts.csswg.org/css-conditional-5/#scroll-state-container
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct ScrollStateSnapshot {
    stuck: u8,
    snapped: u8,
    scrollable: u8,
    scrolled: u8,
}

struct Container {
    element: NodeMember,
    snapshot: ScrollStateSnapshot,
    /// The identity the snapshot was published under: a moved element has a new one, which holds no state until it is
    /// published again.
    published_style_node_id: u32,
    has_been_snapshotted: bool,
}

/// The scroll state of a document.
#[derive(Default)]
pub(crate) struct DocumentScrollState {
    pub(crate) pending_scroll_events: PendingScrollEvents,
    /// The snap areas each scroll container is snapped to, by what names its scroll node.
    snapped_areas: UnsafeCell<HashMap<(i64, u8, u8), SnappedAreas>>,
    /// The scroll-state query containers, by the unique ID of their element. A query does not read a container's live
    /// scroll state, but the snapshot taken after layout in the last rendering update, so that the style it decides
    /// cannot feed back into the state it read within one style and layout pass.
    containers: UnsafeCell<HashMap<i64, Container>>,
    viewport_last_relative_scroll_direction: Cell<u8>,
}

/// The field of the rarer extras of a document that holds its DocumentScrollState.
#[derive(Default)]
pub(crate) struct DocumentScrollStateField(OnceCell<Box<DocumentScrollState>>);

// SAFETY: Visits the targets of the pending scroll events and the elements of the containers in place, in memory that
//         the document owns, which only the algorithms here grow, write and free while it lives, never a finalizer or
//         sweep callback.
unsafe impl Trace for DocumentScrollStateField {
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        if let Some(state) = self.0.get() {
            state.pending_scroll_events.trace(visitor);
            // SAFETY: Nothing writes the containers while the collector runs.
            for container in unsafe { &*state.containers.get() }.values() {
                container.element.trace(visitor);
            }
        }
    }
}

pub(crate) fn scroll_state<'a>(document: NodeRef) -> Option<&'a DocumentScrollState> {
    rare_extras(document)?
        .rarer()?
        .document_scroll_state
        .0
        .get()
        .map(|state| &**state)
}

pub(crate) fn ensure_scroll_state<'a>(main_thread: &mut MainThread<'_>, document: NodeRef) -> &'a DocumentScrollState {
    ensure_rare_extras(main_thread, document)
        .ensure_rarer()
        .document_scroll_state
        .0
        .get_or_init(Box::default)
}

/// The snap areas the scroll container `id` of `document` is snapped to.
pub(crate) fn snapped_areas_of_scroll_container(document: NodeRef, id: &FfiAsyncScrollNodeStableId) -> SnappedAreas {
    scroll_state(document)
        // SAFETY: Nothing borrows the map across a call out of this module.
        .and_then(|state| unsafe { &*state.snapped_areas.get() }.get(&key(id)).cloned())
        .unwrap_or_default()
}

fn key(id: &FfiAsyncScrollNodeStableId) -> (i64, u8, u8) {
    (id.node_id, id.kind, id.pseudo_element_type)
}

fn set_has_containers(document: NodeRef, state: &DocumentScrollState) {
    // SAFETY: Nothing borrows the containers across a call out of this module.
    let has_containers = !unsafe { &*state.containers.get() }.is_empty();
    document
        .document_core()
        .set_has_scroll_state_query_containers(has_containers);
}

fn is_scroll_state_container(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    element
        .read(main_thread)
        .as_element()
        .and_then(|element| element.installed_style())
        .is_some_and(|style| style.computed_values().box_values().is_scroll_state_container)
}

fn style_node_id(main_thread: &MainThread<'_>, element: NodeRef) -> u32 {
    element
        .read(main_thread)
        .core()
        .style_node_id()
        .map_or(0, StyleNodeID::raw)
}

fn row_of(host: &DocumentHost, read: &BegunRead, style_node: u32) -> Option<NodeSlotId> {
    Some(layout_row_bound_to_style_node(host, read, style_node)).filter(|row| !row.is_invalid())
}

fn is_scroll_container(host: &DocumentHost, read: &BegunRead, row: NodeSlotId) -> bool {
    let rows = host.fresh_rows(read);
    rows.node(row)
        .is_some_and(|node| kind_and_style_make_scroll_container(node.kind, node.style()))
}

// The scrolling box a scroll-state(scrollable) or scroll-state(scrolled) query asks about. The root element's is the
// viewport's.
fn scrolling_box_of(
    main_thread: &MainThread<'_>,
    host: &DocumentHost,
    read: &BegunRead,
    document: NodeRef,
    element: NodeRef,
) -> Option<NodeSlotId> {
    if crate::dom::cssom_view::document_element(document) == Some(element) {
        let identities = host.row_identities(read);
        return identities
            .bound_viewport_row()
            .filter(|&row| identities.shell_facts(row).is_some());
    }
    row_of(host, read, style_node_id(main_thread, element)).filter(|&row| is_scroll_container(host, read, row))
}

// https://drafts.csswg.org/css-conditional-5/#stuck
fn stuck_edges(host: &DocumentHost, read: &BegunRead, row: NodeSlotId) -> u8 {
    let rows = host.fresh_rows(read);
    let is_sticky = rows
        .node(row)
        .is_some_and(|node| !kind_is_text(node.kind) && node.style().is_some_and(is_sticky_position));
    drop(rows);
    if !is_sticky {
        return 0;
    }
    // A sticky box is stuck to the edge whose inset moved it from its normal position.
    let mut offset = libgfx_rust::FloatPoint::default();
    // SAFETY: The row is one the document's layout bound, which the read holds.
    if !unsafe { render_state_sticky_device_offset(host, row, &mut offset) } {
        return 0;
    }
    let mut edges = 0;
    if offset.y > 0.0 {
        edges |= SCROLL_STATE_EDGE_TOP;
    } else if offset.y < 0.0 {
        edges |= SCROLL_STATE_EDGE_BOTTOM;
    }
    if offset.x > 0.0 {
        edges |= SCROLL_STATE_EDGE_LEFT;
    } else if offset.x < 0.0 {
        edges |= SCROLL_STATE_EDGE_RIGHT;
    }
    edges
}

// https://drafts.csswg.org/css-conditional-5/#scrollable
fn scrollable_edges(host: &DocumentHost, scrolling_box: NodeSlotId) -> u8 {
    if !render_state_has_paintable_row(host, scrolling_box) {
        return 0;
    }
    let mut overflow = FfiOptionalOverflowData::default();
    render_state_paintable_scrollable_overflow(host, scrolling_box, &mut overflow);
    if !overflow.has_value {
        return 0;
    }

    // Only the directions the user can scroll in count. A box with hidden overflow in an axis can still be scrolled
    // programmatically in it, so its scroll range alone does not say that.
    let user_scrollable_axes = layout_row_paintable_wheel_scrollable_axes(host, scrolling_box);

    let mut offset = FfiCssPixelPoint::default();
    render_state_row_scroll_offset(host, scrolling_box, &mut offset);
    let mut minimum_offset = FfiCssPixelPoint::default();
    layout_row_paintable_minimum_scroll_offset(host, scrolling_box, &mut minimum_offset);
    let mut maximum_offset = FfiCssPixelPoint::default();
    layout_row_paintable_maximum_scroll_offset(host, scrolling_box, &mut maximum_offset);
    let mut edges = 0;
    if user_scrollable_axes.vertical {
        if offset.y > minimum_offset.y {
            edges |= SCROLL_STATE_EDGE_TOP;
        }
        if offset.y < maximum_offset.y {
            edges |= SCROLL_STATE_EDGE_BOTTOM;
        }
    }
    if user_scrollable_axes.horizontal {
        if offset.x > minimum_offset.x {
            edges |= SCROLL_STATE_EDGE_LEFT;
        }
        if offset.x < maximum_offset.x {
            edges |= SCROLL_STATE_EDGE_RIGHT;
        }
    }
    edges
}

// https://drafts.csswg.org/css-conditional-5/#snapped
fn snapped_axes(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    read: &BegunRead,
    document: NodeRef,
    element: NodeRef,
    row: NodeSlotId,
) -> u8 {
    // A snap area is snapped by its nearest ancestor scroll container, if that is a snap container.
    let mut snap_container = layout_row_containing_block_if_live(host, row);
    while !snap_container.is_invalid() && !is_scroll_container(host, read, snap_container) {
        snap_container = layout_row_containing_block_if_live(host, snap_container);
    }
    // SAFETY: The document is live, and the row is one its layout bound.
    if snap_container.is_invalid()
        || !unsafe { render_state_is_scroll_snap_container(document.cell(), host, snap_container, false) }
    {
        return 0;
    }

    let Some(stable_node_id) = async_scroll_node_stable_id(main_thread, document, host, read, snap_container) else {
        return 0;
    };

    let snapped_areas = snapped_areas_of_scroll_container(document, &stable_node_id);
    let identity = SnapAreaIdentity::from(FfiSnapAreaIdentity {
        node_id: unique_id(main_thread, element),
        pseudo_element_type: 0,
    });
    let mut axes = 0;
    if snapped_areas.x.contains(&identity) {
        axes |= SCROLL_STATE_SNAPPED_X;
    }
    if snapped_areas.y.contains(&identity) {
        axes |= SCROLL_STATE_SNAPPED_Y;
    }
    axes
}

// The style engine's container queries read the same snapshot; a container it knows of takes its box geometry from
// every layout commit as well.
fn publish_scroll_state(main_thread: &MainThread<'_>, element: NodeRef, snapshot: ScrollStateSnapshot) -> u32 {
    let style_node = style_node_id(main_thread, element);
    let document = element.document();
    let (Some(node), Some(host)) = (
        StyleNodeID::from_raw(style_node),
        document.document_core().style_engine_host(),
    ) else {
        return 0;
    };
    host.queue_change(ArenaChange::Style(StyleChange::SetElementScrollState {
        node,
        stuck: snapshot.stuck,
        snapped: snapshot.snapped,
        scrollable: snapshot.scrollable,
        scrolled: snapshot.scrolled,
    }));
    style_node
}

fn record_size_container_query_dependents(document: NodeRef, container: u32) {
    let (Some(container), Some(host)) = (
        StyleNodeID::from_raw(container),
        document.document_core().style_engine_host(),
    ) else {
        return;
    };
    // SAFETY: The document is live.
    unsafe { web_css_request_frame_for_first_recorded_input(document.cell(), true) };
    host.queue_change(ArenaChange::Style(StyleChange::RecordSizeContainerQueryDependents {
        container: Some(container),
    }));
}

/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
unsafe fn main_thread_and_node(node: &NodeCell) -> (MainThread<'_>, NodeRef) {
    // SAFETY: Guaranteed by the caller.
    crate::dom::bindings::main_thread_and_node(unsafe { crate::dom::bindings::OnMainThreadByContract::new() }, node)
}

/// Has a scroll-state() query of a style ask about `container`, whose snapshot it reads. The container is snapshotted
/// from the first query on, so a container queried for the first time reads no state until the next snapshot.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_css_scroll_state_container_queried(container: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, container) = unsafe { main_thread_and_node(container) };
    let document = container.document();
    let id = unique_id(&mut main_thread, container);
    let state = ensure_scroll_state(&mut main_thread, document);
    // SAFETY: Nothing borrows the containers across a call out of this module, and publishing calls nothing outside it.
    let entry = unsafe { &mut *state.containers.get() }
        .entry(id)
        .or_insert_with(|| Container {
            element: NodeMember::null(),
            snapshot: ScrollStateSnapshot::default(),
            published_style_node_id: 0,
            has_been_snapshotted: false,
        });
    if entry.element.get().is_none() {
        entry.element.set(Some(container.pointer()));
    }
    if entry.published_style_node_id != style_node_id(&main_thread, container) {
        entry.published_style_node_id = publish_scroll_state(&main_thread, container, entry.snapshot);
    }
    set_has_containers(document, state);
}

/// Records the direction of a relative scroll of the scrolling box in `row` by `delta`, which scroll-state(scrolled)
/// reads for the element whose scrolling box it is. The direction is kept whether or not the element is a query
/// container yet, so a query that starts asking later reads it too.
///
/// # Safety
///
/// The document must be live, `host` its host, `read` a read of it, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_css_did_scroll_relatively(
    document: &NodeCell,
    host: &DocumentHost,
    read: &BegunRead,
    row: NodeSlotId,
    delta: FfiCssPixelPoint,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    let rows = host.fresh_rows(read);
    let Some(node) = rows.node(row) else {
        return;
    };
    let mut element = None;
    if node.kind != NodeKind::Viewport {
        if node.generated_for != 0 {
            return;
        }
        element = dom_node_of_row(&mut main_thread, document, &rows, row).filter(|node| node.is_element());
        if element.is_none() {
            return;
        }
    }
    drop(rows);

    // https://drafts.csswg.org/css-conditional-5/#scrolled
    // The most recent scroll in each axis decides that axis, and a scroll in one axis keeps the other's.
    let mut direction = match element {
        Some(element) => last_relative_scroll_direction(element),
        None => scroll_state(document).map_or(0, |state| state.viewport_last_relative_scroll_direction.get()),
    };
    if delta.x.raw_value() != 0 {
        direction &= !(SCROLL_STATE_EDGE_LEFT | SCROLL_STATE_EDGE_RIGHT);
        direction |= if delta.x.raw_value() > 0 {
            SCROLL_STATE_EDGE_RIGHT
        } else {
            SCROLL_STATE_EDGE_LEFT
        };
    }
    if delta.y.raw_value() != 0 {
        direction &= !(SCROLL_STATE_EDGE_TOP | SCROLL_STATE_EDGE_BOTTOM);
        direction |= if delta.y.raw_value() > 0 {
            SCROLL_STATE_EDGE_BOTTOM
        } else {
            SCROLL_STATE_EDGE_TOP
        };
    }
    match element {
        Some(element) => set_last_relative_scroll_direction(&mut main_thread, element, direction),
        None => ensure_scroll_state(&mut main_thread, document)
            .viewport_last_relative_scroll_direction
            .set(direction),
    }
}

// https://github.com/whatwg/html/pull/11613
/// Snapshots the scroll state of the containers, or only of those not snapshotted yet, invalidating the styles that
/// queried a state that changed. Returns whether any did.
///
/// # Safety
///
/// The document must be live, `read` a read of it, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_css_snapshot_post_layout_state(
    document: &NodeCell,
    read: &BegunRead,
    new_containers_only: bool,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    let main_thread = &mut main_thread;
    let host = document
        .document_core()
        .style_engine_host()
        .filter(|host| host.host_tables().has_layout_arena());
    let Some(state) = scroll_state(document) else {
        return false;
    };
    // NB: Each container is looked up by its key again after the steps that read the layout, and no borrow of the
    //     containers is held across a call out of this module.
    // SAFETY: As above.
    let containers = || unsafe { &mut *state.containers.get() };
    if containers().is_empty()
        || (new_containers_only && containers().values().all(|container| container.has_been_snapshotted))
    {
        return false;
    }
    let keys: Vec<i64> = containers().keys().copied().collect();

    let mut containers_to_forget = Vec::new();
    let mut any_state_changed = false;
    for key in keys {
        let container = containers().get_mut(&key).expect("only this loop removes a container");
        if new_containers_only && container.has_been_snapshotted {
            continue;
        }
        container.has_been_snapshotted = true;
        // SAFETY: The containers keep their elements alive.
        let element = unsafe { NodeRef::from_member(&container.element) }.expect("a container has an element");
        if !element.is_connected() || element.document() != document || !is_scroll_state_container(main_thread, element)
        {
            containers_to_forget.push(key);
            continue;
        }

        let mut snapshot = ScrollStateSnapshot::default();
        if let Some(host) = host {
            let row = row_of(host, read, style_node_id(main_thread, element));
            if let Some(row) = row.filter(|&row| render_state_has_paintable_row(host, row)) {
                snapshot.stuck = stuck_edges(host, read, row);
                snapshot.snapped = snapped_axes(main_thread, host, read, document, element, row);
            }
            if let Some(scrolling_box) = scrolling_box_of(main_thread, host, read, document, element) {
                snapshot.scrollable = scrollable_edges(host, scrolling_box);
                let rows = host.fresh_rows(read);
                snapshot.scrolled = match rows.node(scrolling_box).map(|node| node.kind) {
                    Some(NodeKind::Viewport) => state.viewport_last_relative_scroll_direction.get(),
                    _ => last_relative_scroll_direction(element),
                };
            }
        }

        let container = containers().get_mut(&key).expect("only this loop removes a container");
        if snapshot == container.snapshot {
            // A moved element's state is published again under its new identity. The state did not change, so neither
            // did anything that read it.
            if container.published_style_node_id != style_node_id(main_thread, element) {
                container.published_style_node_id = publish_scroll_state(main_thread, element, snapshot);
            }
            continue;
        }
        container.snapshot = snapshot;
        container.published_style_node_id = publish_scroll_state(main_thread, element, snapshot);
        any_state_changed = true;
        record_size_container_query_dependents(document, style_node_id(main_thread, element));
    }

    for key in containers_to_forget {
        let container = containers().remove(&key).expect("only this loop removes a container");
        set_has_containers(document, state);
        // SAFETY: The container kept the element alive until now, and the stack does from here on.
        let element = unsafe { NodeRef::from_member(&container.element) }.expect("a container has an element");
        // A container that goes away with state still has styles that read it, and they read no state now.
        if container.snapshot != ScrollStateSnapshot::default() && element.is_connected() {
            publish_scroll_state(main_thread, element, ScrollStateSnapshot::default());
            any_state_changed = true;
            record_size_container_query_dependents(document, style_node_id(main_thread, element));
        }
    }
    any_state_changed
}

// https://drafts.csswg.org/css-scroll-snap-1/#re-snap
// If the scroll container was snapped before the content change and those same snap areas still exist (e.g. their
// associated elements were not deleted), the scroll container must be re-snapped to those same snap areas after the
// content change.
/// Records the snap areas `x` and `y` the scroll container `id` of `document` is snapped to, in each axis the selection
/// evaluated. Returns whether it was already snapped to each of them, and to some.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_css_record_snapped_areas(
    document: &NodeCell,
    id: &FfiAsyncScrollNodeStableId,
    x: ak::Span<'_, FfiSnapAreaIdentity>,
    y: ak::Span<'_, FfiSnapAreaIdentity>,
    evaluated_x: bool,
    evaluated_y: bool,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    let (x, y) = (x.as_slice(), y.as_slice());
    // SAFETY: Nothing borrows the map across a call out of this module.
    let map = unsafe { &mut *ensure_scroll_state(&mut main_thread, document).snapped_areas.get() };
    let is_subset_of = |areas: &[FfiSnapAreaIdentity], other_areas: &[SnapAreaIdentity]| {
        areas.iter().all(|&area| other_areas.contains(&area.into()))
    };
    let mut snapped_areas = map.remove(&key(id)).unwrap_or_default();
    let re_snapped_to_same_areas =
        !(x.is_empty() && y.is_empty()) && is_subset_of(x, &snapped_areas.x) && is_subset_of(y, &snapped_areas.y);
    // NB: An axis the selection did not evaluate keeps the snap areas it is already snapped to.
    if evaluated_x {
        snapped_areas.x = x.iter().copied().map(Into::into).collect();
    }
    if evaluated_y {
        snapped_areas.y = y.iter().copied().map(Into::into).collect();
    }
    if !snapped_areas.is_empty() {
        map.insert(key(id), snapped_areas);
    }
    re_snapped_to_same_areas
}

/// Has the scroll container `row` of the layout of `document` be snapped to no snap areas.
///
/// # Safety
///
/// The document must be live, `host` its host, `read` a read of it, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_css_forget_snapped_areas(
    document: &NodeCell,
    host: &DocumentHost,
    read: &BegunRead,
    row: NodeSlotId,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    let Some(state) = scroll_state(document) else {
        return;
    };
    // SAFETY: Nothing borrows the map across a call out of this module.
    let map = || unsafe { &mut *state.snapped_areas.get() };
    if map().is_empty() {
        return;
    }
    if let Some(id) = async_scroll_node_stable_id(&mut main_thread, document, host, read, row) {
        map().remove(&key(&id));
    }
}
