/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The FFI entry points of the parent module that mint a main thread token. The token's marker
//! can be made only here, and this module is private, so the parent's own code can neither mint
//! a token nor call an entry that does.

use super::*;
use crate::painting::host::FfiCaretAt;
use crate::painting::host::FfiVisualContextTreeInputs;
use crate::painting::paint_passes::{PassEffect, run as run_paint_pass};
use crate::painting::visual_context::SpatialNodeTransforms;

crate::stage::main_thread_ffi_entries!();

/// Answers `read` from the rows of `host`'s document as of every write the host made, spending `wait`, with every
/// row's overflow measured, as input and chrome read boxes: scroll limits, wheel targets, scrollbars and snap areas.
fn read_measured_rows<R>(
    host: &crate::render_state::DocumentHost,
    wait: impl crate::render_state::RenderWait,
    read: impl FnOnce(&crate::painting::paint_read::PaintSource<'_>) -> R,
) -> R {
    host.read_rows(wait, true, read)
}

/// The cursor over the resizer of the box in `slot`, or none where the box has no committed box.
/// https://drafts.csswg.org/css-ui#resize
#[unsafe(no_mangle)]
pub extern "C" fn render_state_resizer_cursor(
    host: &crate::render_state::DocumentHost,
    slot: NodeSlotId,
) -> crate::render_state::StandardCursor {
    use crate::css::css_enums::cursor_predefined;
    use crate::painting::chrome_geometry::{is_chrome_mirrored, physical_resize_axes};
    let cursor = read_measured_rows(host, super::node_read(), |rows| {
        if !rows.paintable_row_is_populated(slot) {
            return None;
        }
        let axes = physical_resize_axes(rows, slot);
        Some(match (axes.horizontal, axes.vertical) {
            (true, true) if is_chrome_mirrored(rows, slot) => cursor_predefined::SW_RESIZE,
            (true, true) => cursor_predefined::SE_RESIZE,
            (false, true) => cursor_predefined::NS_RESIZE,
            _ => cursor_predefined::EW_RESIZE,
        })
    });
    cursor.map_or(
        crate::render_state::StandardCursor::None,
        crate::render_state::standard_cursor_for_css_cursor,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn layout_row_paintable_minimum_scroll_offset(
    host: &crate::render_state::DocumentHost,
    slot: NodeSlotId,
    out: &mut FfiCssPixelPoint,
) {
    *out = {
        read_measured_rows(host, super::node_read(), |rows| {
            crate::painting::chrome_geometry::minimum_scroll_offset(rows, slot)
        })
    }
    .into();
}

#[unsafe(no_mangle)]
pub extern "C" fn layout_row_paintable_maximum_scroll_offset(
    host: &crate::render_state::DocumentHost,
    slot: NodeSlotId,
    out: &mut FfiCssPixelPoint,
) {
    *out = {
        read_measured_rows(host, super::node_read(), |rows| {
            crate::painting::chrome_geometry::maximum_scroll_offset(rows, slot)
        })
    }
    .into();
}

#[unsafe(no_mangle)]
pub extern "C" fn layout_row_paintable_wheel_scrollable_axes(
    host: &crate::render_state::DocumentHost,
    slot: NodeSlotId,
) -> FfiPhysicalResizeAxes {
    let axes = read_measured_rows(host, super::node_read(), |rows| {
        crate::painting::chrome_geometry::wheel_scrollable_axes(rows, slot)
    });
    FfiPhysicalResizeAxes {
        horizontal: axes.horizontal,
        vertical: axes.vertical,
    }
}

fn snap_container_geometry(
    host: &crate::render_state::DocumentHost,
    snap_container: NodeSlotId,
) -> Option<libcompositing_rust::scrolling::scroll_snap_selection::SnapContainerGeometry> {
    read_measured_rows(host, super::node_read(), |rows| {
        crate::painting::scroll_snap::snap_container_geometry(rows, snap_container)
    })
    .map(Into::into)
}

fn snap_areas(
    host: &crate::render_state::DocumentHost,
    snap_container: NodeSlotId,
) -> Vec<libcompositing_rust::scrolling::scroll_snap_selection::SnapAreaGeometry> {
    read_arena(host, super::node_read(), snap_container, |arena, snap_container| {
        let mut areas = Vec::new();
        crate::painting::scroll_snap::for_each_snap_area(&arena.paintable_rows(), snap_container, |slot, mut area| {
            // A re-snap right after layout runs ahead of the visual context tree that names the area's
            // element, so the area is named by what the build stamped onto its row.
            area.node_id = arena.unique_node_ids().id(slot);
            areas.push(area.into());
        });
        areas
    })
}

/// # Safety
///
/// `receive` must copy what it keeps of the destination synchronously.
unsafe fn receive_snap_destination(
    destination: libcompositing_rust::scrolling::SnapDestination,
    receiver: *mut c_void,
    receive: unsafe extern "C" fn(*mut c_void, &crate::painting::host::FfiSnapDestination<'_>),
) {
    use crate::painting::host::{FfiSnapAreaIdentity, FfiSnapDestination};
    let x: Vec<FfiSnapAreaIdentity> = destination.snapped_areas.x.into_iter().map(Into::into).collect();
    let y: Vec<FfiSnapAreaIdentity> = destination.snapped_areas.y.into_iter().map(Into::into).collect();
    let destination = FfiSnapDestination {
        position: destination.position.into(),
        snapped_x: destination.snapped_x,
        snapped_y: destination.snapped_y,
        evaluated_x: destination.evaluated_x,
        evaluated_y: destination.evaluated_y,
        snapped_areas_x: ak::Span::new(&x),
        snapped_areas_y: ak::Span::new(&y),
    };
    // SAFETY: The caller copies what it keeps of the destination synchronously.
    unsafe { receive(receiver, &destination) };
}

/// Answers false, without calling `receive`, for a box that snaps along none of the axes the scroll selects a snap
/// position in.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread. `receive` must copy what it keeps of the
/// destination synchronously.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_select_snap_destination(
    host: &crate::render_state::DocumentHost,
    snap_container: NodeSlotId,
    destination: FfiCssPixelPoint,
    strategy: &crate::painting::host::FfiSnapSelectionStrategy,
    receiver: *mut c_void,
    receive: unsafe extern "C" fn(*mut c_void, &crate::painting::host::FfiSnapDestination<'_>),
) -> bool {
    use libcompositing_rust::scrolling::scroll_snap_selection::{axes_to_evaluate, select_snap_destination};
    let Some(geometry) = snap_container_geometry(host, snap_container) else {
        return false;
    };
    let strategy = strategy.into();
    if axes_to_evaluate(geometry.axes, &strategy).is_empty() {
        return false;
    }
    let destination = select_snap_destination(
        &geometry,
        &snap_areas(host, snap_container),
        destination.into(),
        &strategy,
    );
    // SAFETY: The caller copies what it keeps of the destination synchronously.
    unsafe { receive_snap_destination(destination, receiver, receive) };
    true
}

/// What resnap selection asks of the DOM about snap areas, answered from the DOM with the focused node and the targeted
/// element.
struct SnapAreaDomRelationsOfDocument<'a, 'm> {
    // NB: Finding the element of an area reads the node directory, which takes the token mutably.
    main_thread: core::cell::RefCell<&'a mut crate::stage::MainThread<'m>>,
    focused_node: Option<crate::dom::node_ref::NodeRef>,
    targeted_element: Option<crate::dom::node_ref::NodeRef>,
}

impl SnapAreaDomRelationsOfDocument<'_, '_> {
    /// The element a snap area's box belongs to, which is the generating element of a pseudo-element's box.
    fn element_of_area(
        &self,
        area: libcompositing_rust::scrolling::SnapAreaIdentity,
    ) -> Option<crate::dom::node_ref::NodeRef> {
        if !area.is_valid() {
            return None;
        }
        let node = crate::dom::node_directory::node_from_unique_id(&mut self.main_thread.borrow_mut(), area.node_id.0)?;
        node.is_element().then_some(node)
    }

    fn area_contains_node(
        &self,
        area: libcompositing_rust::scrolling::SnapAreaIdentity,
        node: Option<crate::dom::node_ref::NodeRef>,
    ) -> bool {
        // A box generated by a pseudo-element has no content of its own that could be focused or targeted.
        let Some(node) = node else {
            return false;
        };
        if area.pseudo_element_type != 0 {
            return false;
        }
        let Some(element) = self.element_of_area(area) else {
            return false;
        };
        let main_thread = self.main_thread.borrow();
        element
            .read(&main_thread)
            .is_inclusive_ancestor_of(node.read(&main_thread))
    }
}

impl crate::painting::scroll_resnap::SnapAreaDomRelations for SnapAreaDomRelationsOfDocument<'_, '_> {
    fn area_contains_focused_node(&self, area: libcompositing_rust::scrolling::SnapAreaIdentity) -> bool {
        self.area_contains_node(area, self.focused_node)
    }

    fn area_contains_targeted_element(&self, area: libcompositing_rust::scrolling::SnapAreaIdentity) -> bool {
        self.area_contains_node(area, self.targeted_element)
    }

    fn element_of_area_is_ancestor_of_element_of(
        &self,
        area: libcompositing_rust::scrolling::SnapAreaIdentity,
        other_area: libcompositing_rust::scrolling::SnapAreaIdentity,
    ) -> bool {
        if area.pseudo_element_type != 0 {
            return false;
        }
        let Some(element) = self.element_of_area(area) else {
            return false;
        };
        let Some(other_element) = self.element_of_area(other_area) else {
            return false;
        };
        let main_thread = self.main_thread.borrow();
        other_element != element
            && element
                .read(&main_thread)
                .is_inclusive_ancestor_of(other_element.read(&main_thread))
    }
}

/// Answers false, without calling `receive`, for a box that snaps along no axis.
///
/// # Safety
///
/// `host` must be a live document host, on the main thread. `focused_node` and `targeted_element` must each be null or
/// live, and `receive` must copy what it keeps of the destination synchronously.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_select_resnap_destination(
    host: &crate::render_state::DocumentHost,
    snap_container: NodeSlotId,
    current_offset: FfiCssPixelPoint,
    snapped_areas_x: ak::Span<'_, crate::painting::host::FfiSnapAreaIdentity>,
    snapped_areas_y: ak::Span<'_, crate::painting::host::FfiSnapAreaIdentity>,
    focused_node: Option<&crate::dom::node::NodeCell>,
    targeted_element: Option<&crate::dom::node::NodeCell>,
    receiver: *mut c_void,
    receive: unsafe extern "C" fn(*mut c_void, &crate::painting::host::FfiSnapDestination<'_>),
) -> bool {
    let Some(geometry) = snap_container_geometry(host, snap_container) else {
        return false;
    };
    if geometry.axes.is_empty() {
        return false;
    }
    let selection = libcompositing_rust::scrolling::SnappedAreas {
        x: snapped_areas_x.as_slice().iter().copied().map(Into::into).collect(),
        y: snapped_areas_y.as_slice().iter().copied().map(Into::into).collect(),
    };
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread(host) };
    // SAFETY: The nodes are live, as the caller guarantees.
    let focused_node = focused_node.map(|node| unsafe { crate::dom::node_ref::NodeRef::from_cell(node, &main_thread) });
    // SAFETY: As above.
    let targeted_element =
        targeted_element.map(|node| unsafe { crate::dom::node_ref::NodeRef::from_cell(node, &main_thread) });
    let relations = SnapAreaDomRelationsOfDocument {
        main_thread: core::cell::RefCell::new(&mut main_thread),
        focused_node,
        targeted_element,
    };
    let destination = crate::painting::scroll_resnap::select_resnap_destination(
        &geometry,
        &snap_areas(host, snap_container),
        current_offset.into(),
        &selection,
        &relations,
    );
    // SAFETY: The caller copies what it keeps of the destination synchronously.
    unsafe { receive_snap_destination(destination, receiver, receive) };
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn layout_row_scroll_snapport_rect(
    host: &crate::render_state::DocumentHost,
    snap_container: NodeSlotId,
    scrollport: FfiCssPixelRect,
    out: &mut FfiCssPixelRect,
) {
    *out = {
        read_measured_rows(host, super::node_read(), |rows| {
            crate::painting::scroll_snap::scroll_snapport_rect(rows, snap_container, scrollport.into())
        })
    }
    .into();
}

/// Whether the root element of `document` has a scroll snap type in the style it installed, which the viewport snaps
/// with.
fn root_element_snaps(main_thread: &crate::stage::MainThread<'_>, document: crate::dom::node_ref::NodeRef) -> bool {
    crate::dom::cssom_view::document_element(document)
        .and_then(|element| {
            let style = element.read(main_thread).as_element()?.installed_style()?;
            Some(
                style.computed_values().misc_interaction().scroll_snap_strictness
                    != crate::css::css_enums::scroll_snap_strictness::NONE,
            )
        })
        .unwrap_or(false)
}

/// Whether the box in `slot` is a scroll snap container, which the host registers for the next re-snap to snap where
/// `register` says so. Runs no script.
///
/// # Safety
///
/// `host` must be the live document host of the live document `document`, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_is_scroll_snap_container(
    document: &crate::dom::node::NodeCell,
    host: &crate::render_state::DocumentHost,
    slot: NodeSlotId,
    register: bool,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread(host) };
    // SAFETY: The document is live.
    let document = unsafe { crate::dom::node_ref::NodeRef::from_cell(document, &main_thread) };
    let root_element_snaps = root_element_snaps(&main_thread, document);
    // NB: The kind and style of a box say whether it snaps, without the rows being measured.
    let is_scroll_snap_container = host.read_rows(super::node_read(), false, |rows| {
        crate::painting::scroll_snap::is_scroll_snap_container(rows, slot, root_element_snaps)
    });
    if is_scroll_snap_container
        && register
        && let Some(host_tables) = main_thread.host_tables()
    {
        host_tables.register_scroll_snap_container(slot);
    }
    is_scroll_snap_container
}

/// Visits the boxes a re-snap of `document` snaps: each registered scroll snap container that is still a scroll snap
/// container, and has a box the latest commit painted, in the order they registered. A registered box that is no longer
/// live is forgotten. Runs no script.
///
/// # Safety
///
/// `host` must be the live document host of the live document `document`, on its document's thread, and `visit` a
/// function that takes `sink`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_collect_scroll_snap_containers(
    document: &crate::dom::node::NodeCell,
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
    sink: *mut c_void,
    visit: unsafe extern "C" fn(*mut c_void, NodeSlotId),
) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread(host) };
    let Some(host_tables) = main_thread.host_tables() else {
        return;
    };
    // A registered box whose row a style or layout update freed is no longer a box of this document.
    let mut registered = host_tables.scroll_snap_containers.take();
    let rows = host.row_identities(read);
    registered.retain(|&slot| rows.shell_facts(slot).is_some());
    let candidates = registered.clone();
    host_tables.scroll_snap_containers.replace(registered);
    // SAFETY: The document is live.
    let document = unsafe { crate::dom::node_ref::NodeRef::from_cell(document, &main_thread) };
    let root_element_snaps = root_element_snaps(&main_thread, document);
    for slot in candidates {
        // The scroll snap properties of a registered box can stop making it a snap container without its row being
        // freed, and a registered box the latest commit left out has no committed box to snap with.
        if !crate::painting::ffi::render_state_has_paintable_row(host, slot) {
            continue;
        }
        // NB: The kind and style of a box say whether it snaps, without the rows being measured.
        let is_scroll_snap_container = host.read_rows(super::node_read(), false, |rows| {
            crate::painting::scroll_snap::is_scroll_snap_container(rows, slot, root_element_snaps)
        });
        if is_scroll_snap_container {
            // SAFETY: Guaranteed by the caller.
            unsafe { visit(sink, slot) };
        }
    }
}

/// The box a scroll brings the caret at `offset` in the text of `text` into view in, which it scrolls to `*offset_out`, or
/// an invalid slot for none.
#[unsafe(no_mangle)]
pub extern "C" fn render_state_scroll_target_for_text_position(
    host: &crate::render_state::DocumentHost,
    text: NodeSlotId,
    offset: usize,
    affinity_is_downstream: bool,
    scroll_block_axis: bool,
    viewport_mapping: crate::painting::viewport_mapping::FfiViewportMapping<'_>,
    offset_out: &mut FfiCssPixelPoint,
) -> NodeSlotId {
    let viewport_mapping = viewport_mapping.resolve();
    let target = {
        read_arena(
            host,
            super::node_read(),
            (
                text,
                offset,
                affinity_is_downstream,
                scroll_block_axis,
                &viewport_mapping,
            ),
            |arena, (text, offset, affinity_is_downstream, scroll_block_axis, viewport_mapping)| {
                arena.settle_scrollable_overflow();
                crate::painting::scroll_chain::scroll_target_for_text_position(
                    &arena.paintable_rows(),
                    &viewport_mapping.mapping(),
                    text,
                    offset,
                    affinity_is_downstream,
                    scroll_block_axis,
                )
            },
        )
    };
    let Some((container, scroll_offset)) = target else {
        return NodeSlotId::INVALID;
    };
    *offset_out = scroll_offset.into();
    container
}

#[unsafe(no_mangle)]
pub extern "C" fn render_state_box_ending_scroll_chain(
    host: &crate::render_state::DocumentHost,
    start: NodeSlotId,
    delta_x: f64,
    delta_y: f64,
) -> NodeSlotId {
    read_arena(
        host,
        node_read(),
        (start, delta_x, delta_y),
        |arena, (start, delta_x, delta_y)| {
            crate::painting::scroll_chain::box_ending_scroll_chain(&arena.paintable_rows(), start, delta_x, delta_y)
        },
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn render_state_first_wheel_scrollable_box_in_containing_block_chain(
    host: &crate::render_state::DocumentHost,
    start: NodeSlotId,
) -> NodeSlotId {
    read_arena(host, node_read(), start, |arena, start| {
        arena.settle_scrollable_overflow();
        crate::painting::scroll_chain::first_wheel_scrollable_box_in_containing_block_chain(
            &arena.paintable_rows(),
            start,
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn render_state_first_wheel_scrollable_box_along_axis_in_containing_block_chain(
    host: &crate::render_state::DocumentHost,
    start: NodeSlotId,
    vertical: bool,
    chain_passes_scrolls_on_out: &mut bool,
) -> NodeSlotId {
    let (node, chain_passes_scrolls_on) =
        read_arena(host, node_read(), (start, vertical), |arena, (start, vertical)| {
            arena.settle_scrollable_overflow();
            crate::painting::scroll_chain::first_wheel_scrollable_box_along_axis_in_containing_block_chain(
                &arena.paintable_rows(),
                start,
                vertical,
            )
        });
    *chain_passes_scrolls_on_out = chain_passes_scrolls_on;
    node
}

/// Brings the paint and hit testing properties of `host`'s document up to date, for an entry of this module that hands
/// the host what they are prepared into.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread, as the calling entry's contract requires.
unsafe fn prepare_paint_properties(host: &crate::render_state::DocumentHost, read: &crate::render_state::BegunRead) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread(host) };
    crate::painting::paint_passes::prepare_paint_properties(&mut main_thread, host, read);
}

/// Whether the visual context tree of `host`'s document, prepared up to date, changed since a frame last took it to the
/// compositor, which the caller's frame now does.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_take_visual_context_tree_compositor_update(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { prepare_paint_properties(host, read) };
    host.paint_preparation()
        .visual_context_tree_needs_compositor_update
        .replace(false)
}

#[unsafe(no_mangle)]
pub extern "C" fn render_state_update_visual_viewport_transform(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
    inputs: FfiVisualContextTreeInputs,
) {
    run_paint_pass(read, host, PassEffect::StalesPaintPreparation, |arena| {
        crate::painting::paint_passes::update_visual_viewport_transform(arena, &inputs);
    });
    host.paint_preparation()
        .visual_context_tree_needs_compositor_update
        .set(true);
}

/// Starts an update pass of the compositor animations of `host`'s document, with none published.
#[unsafe(no_mangle)]
pub extern "C" fn render_state_begin_compositor_animation_update(host: &crate::render_state::DocumentHost) {
    host.begin_compositor_animation_update();
}

/// Ends the current update pass of the compositor animations of `host`'s document, and gives the visual context tree,
/// prepared up to date, what its effects published where `publish_pending`, or none.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_publish_compositor_animations(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
    publish_pending: bool,
) {
    // SAFETY: Guaranteed by the caller.
    unsafe { prepare_paint_properties(host, read) };
    let mut animations = host.take_compositor_animations();
    if !publish_pending {
        animations.clear();
    }
    if animations.is_empty() && !host.has_published_compositor_animations() {
        return;
    }
    let has_animations = !animations.is_empty();
    let outcome = run_paint_pass(read, host, PassEffect::KeepsPaintPreparation, |arena| {
        crate::painting::visual_context::publish_compositor_animations(
            &mut arena.paint_state_mut().visual_context,
            animations,
        )
    });
    host.set_has_published_compositor_animations(has_animations);
    if !outcome.published {
        return;
    }
    host.paint_preparation()
        .visual_context_tree_needs_compositor_update
        .set(true);
    if outcome.parameters_changed {
        crate::animations::rendering_trace::note_rendering_trace_event("compositor animations updated");
    }
    if outcome.timing_anchors_changed {
        crate::animations::rendering_trace::note_rendering_trace_event("compositor animation timing anchor updated");
    }
}

/// The visual context tree of `host`'s document, prepared up to date.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread.
pub(crate) unsafe fn main_visual_context_tree(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
) -> Option<std::sync::Arc<crate::painting::visual_context::VisualContextTree>> {
    // SAFETY: Guaranteed by the caller.
    unsafe { prepare_paint_properties(host, read) };
    if let Some(tree) = host.read_known_rows(|rows, _| rows.visual_context_tree.clone()) {
        return tree;
    }
    read_arena(host, read, (), |arena, ()| {
        arena.paint_state().visual_context.tree.clone()
    })
}

/// Whether the scroll translations of the space `slot`'s box is painted in, in the visual context tree of `host`'s
/// document, prepared up to date, and the origins drawn in that space round to whole device pixels: no transform but
/// identities lies above it.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_translations_snap_to_device_pixels(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
    slot: NodeSlotId,
) -> bool {
    // NB: Preparing the tree can move the box's visual context to other nodes, so the box's space is read after.
    // SAFETY: Guaranteed by the caller.
    let Some(tree) = (unsafe { main_visual_context_tree(host, read) }) else {
        return false;
    };
    let spatial = host.read_rows(node_read(), false, |rows| {
        rows.paintable_row_is_populated(slot)
            .then(|| rows.paintable_data(slot).accumulated_visual_context.spatial)
    });
    spatial.is_some_and(|spatial| tree.translations_snap_to_device_pixels(spatial))
}

/// The structural epoch of the visual context tree of `host`'s document, prepared up to date.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_visual_context_tree_structural_epoch(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
) -> u64 {
    // SAFETY: Guaranteed by the caller.
    unsafe { prepare_paint_properties(host, read) };
    let known = host.read_known_rows(|rows, _| {
        rows.visual_context_tree
            .as_ref()
            .map_or(0, |tree| tree.structural_epoch)
    });
    known.unwrap_or_else(|| {
        read_arena(host, read, (), |arena, ()| {
            let paint_state = arena.paint_state();
            paint_state.visual_context.structural_epoch()
        })
    })
}

/// How far sticky positioning moved `paintable` from its normal position, in device pixels, as the scroll state of
/// `host`'s document, prepared up to date, resolved it. Answers false when the accumulated visual context tree holds no
/// sticky node for `paintable`.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_sticky_device_offset(
    host: &crate::render_state::DocumentHost,
    paintable: NodeSlotId,
    out: &mut libgfx_rust::FloatPoint,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { prepare_paint_properties(host, host.begun_read_of_held_node(super::node_read())) };
    let sticky_node_index = read_arena(host, super::node_read(), paintable, |arena, paintable| {
        let paint_state = arena.paint_state();
        paint_state
            .visual_context
            .scroll_state
            .states()
            .iter()
            .find(|state| state.is_sticky && state.paintable == paintable)
            .map(|state| state.node_index)
    });
    let Some(sticky_node_index) = sticky_node_index else {
        return false;
    };
    *out = host.scroll_state().device_offset_for_index(sticky_node_index);
    true
}

/// Hands `append_line` each node of the prepared visual context tree the box in `slot` owns, as the tree dump describes
/// it: its kind (0 for spatial, 1 for clip, 2 for effect), its index and its description.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread, and `append_line` must copy the bytes synchronously.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_dump_box_visual_context_nodes(
    host: &crate::render_state::DocumentHost,
    slot: NodeSlotId,
    context: *mut std::ffi::c_void,
    append_line: unsafe extern "C" fn(*mut std::ffi::c_void, u8, u32, *const u8, usize),
) {
    // SAFETY: Guaranteed by the caller.
    unsafe { prepare_paint_properties(host, host.begun_read_of_held_node(super::node_read())) };
    let lines = read_arena(host, super::node_read(), slot, |arena, slot| {
        use crate::painting::visual_context::dump::VisualContextTreeDump;
        let Some(tree) = arena.paint_state().visual_context.tree.clone() else {
            return Vec::new();
        };
        arena.with_paintable_visual_context_node_handles(slot, |handles| {
            let spatial = handles
                .spatial
                .iter()
                .map(|&index| (0, index.0, tree.dump_spatial_node(index)));
            let clips = handles
                .clip_handles()
                .map(|index| (1, index.0, tree.dump_clip_node(index)));
            let effects = handles
                .effects
                .iter()
                .map(|&index| (2, index.0, tree.dump_effect_node(index)));
            spatial.chain(clips).chain(effects).collect::<Vec<_>>()
        })
    });
    for (kind, index, text) in lines {
        // SAFETY: Guaranteed by the caller.
        unsafe { append_line(context, kind, index, text.as_ptr(), text.len()) };
    }
}

/// Brings the paint and hit testing properties of `host`'s document up to date, for a test.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_prepare_paint_properties_for_testing(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
) {
    // SAFETY: Guaranteed by the caller.
    unsafe { prepare_paint_properties(host, read) };
}

/// Brings the paint and hit testing properties of `host`'s document up to date before the document hit tests.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_prepare_paint_properties_before_hit_test(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
) {
    // SAFETY: Guaranteed by the caller.
    unsafe { prepare_paint_properties(host, read) };
}

/// Where the stacking context structure below the viewport of `host`'s document differs from what paint preparation
/// recorded, handed to `consume` unless it does not.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread, and `consume` must copy the bytes synchronously.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_stacking_context_structure_verification_report(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
    viewport: NodeSlotId,
    context: *mut c_void,
    consume: unsafe extern "C" fn(*mut c_void, *const u8, usize),
) {
    // SAFETY: Guaranteed by the caller.
    unsafe { prepare_paint_properties(host, read) };
    let report = read_arena(host, read, viewport, |arena, viewport| {
        crate::painting::stacking_context::verify::verification_report(arena, viewport)
    });
    if !report.is_empty() {
        // SAFETY: Guaranteed by the caller.
        unsafe { consume(context, report.as_ptr(), report.len()) };
    }
}

/// # Safety
///
/// `host` must be a live document host, on its document's thread; the callbacks in `publish` are called
/// synchronously with their context while the recording's resources are live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_publish_recording(
    host: &crate::render_state::DocumentHost,
    publish: crate::painting::host::FfiRecordingPublishCallbacks,
) {
    // SAFETY: Guaranteed by the entry point's contract.
    let main_thread = unsafe { main_thread(host) };
    let mut recording = host.recording();
    if let Some(publication) = recording.take_publication() {
        crate::painting::record::publish::publish_recording(host, publication, &main_thread, &publish);
    }
}

/// Adds the trace of the recording that landed last, if it left one, to the recording traces of `host`.
///
/// # Safety
///
/// `host` must be the live document host of the live document `document`, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_take_recording_trace(
    document: &crate::dom::node::NodeCell,
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
) {
    let Some(pending) = host.recording().take_pending_recording_trace() else {
        return;
    };
    let recording = read_arena(host, read, (), |arena, ()| arena.paint_state().last_recording.clone());
    let Some(log) = recording.as_ref().and_then(|recording| recording.capture_log.as_ref()) else {
        return;
    };
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread(host) };
    // SAFETY: The document is live.
    let document = unsafe { crate::dom::node_ref::NodeRef::from_cell(document, &main_thread) };
    let mut name = |slot| {
        if slot == pending.viewport {
            return "@viewport".into();
        }
        crate::dom::box_description::describe_box(&mut main_thread, document, host, read, slot)
    };
    let text = format!(
        "recording (overlay={})\n{}",
        pending.should_paint_overlay,
        log.format(&mut name)
    );
    host.host_tables().recording_traces.borrow_mut().push_str(&text);
}

/// The recording traces of `host`, which it forgets.
pub(crate) fn take_recording_traces(host: &crate::render_state::DocumentHost) -> String {
    std::mem::take(&mut *host.host_tables().recording_traces.borrow_mut())
}

/// The recorder state of `host`'s document, for a recording to take, once the last recording was published.
fn take_recorder_for_recording(
    host: &crate::render_state::DocumentHost,
    _: &crate::render_state::BegunRead,
) -> crate::painting::record::recorder_state::RecorderState {
    let mut recording = host.recording();
    debug_assert!(
        !recording.has_pending_recording() && !recording.has_recording_in_flight(),
        "a recording must be published before the next one starts"
    );
    recording.discard_pending_recording();
    recording.take_recorder()
}

/// What freezing the frame of a document's `viewport` for a recording with `inputs` reads.
fn frame_inputs(
    viewport: NodeSlotId,
    inputs: &crate::painting::host::FfiRecordingInputs,
    recorder: &crate::painting::record::recorder_state::RecorderState,
) -> crate::painting::recording_slot::FrameInputs {
    crate::painting::recording_slot::FrameInputs {
        viewport,
        css_viewport_rect: inputs.css_viewport_rect.into(),
        publishes_recording: inputs.publishes_recording,
        published_root_background_canvas_rect: recorder
            .published_recording
            .as_ref()
            .map(|recording| recording.root_background_canvas_rect),
    }
}

/// Records `host`'s document's viewport with `inputs` on the Paint thread, in step with the host, which publishes the
/// recording and presents nothing. Answers whether the viewport had a box to record.
///
/// # Safety
///
/// `host` must be the live document host of the live document `document`, on its document's thread, and the text
/// fragment ranges must be live. Input arrays and byte buffers must be valid and immutable for this call; fonts for
/// enabled overlays must be live `Gfx::Font`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_record_display_list(
    document: &crate::dom::node::NodeCell,
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
    viewport: NodeSlotId,
    inputs: crate::painting::host::FfiRecordingInputs,
    text_fragment_ranges: ak::Span<'_, crate::dom::range::RangeRef>,
) -> FfiRecordingStart {
    let document_facts = {
        // SAFETY: Guaranteed by the caller.
        let mut main_thread = unsafe { main_thread(host) };
        crate::dom::highlight_states::document_recording_facts(
            &mut main_thread,
            document,
            host,
            read,
            text_fragment_ranges.as_slice(),
        )
    };
    let recorder = take_recorder_for_recording(host, read);
    let frame_inputs = frame_inputs(viewport, &inputs, &recorder);
    // SAFETY: The host lends the input arrays and buffers for this call, and the inputs copy what they read of them.
    let inputs = unsafe { inputs.recording_inputs(document_facts) };
    let Some(frame) = read_arena(
        host,
        read,
        frame_inputs,
        crate::painting::recording_slot::freeze_recording_frame,
    ) else {
        host.recording().give_back_recorder(recorder);
        return FfiRecordingStart::NothingToRecord;
    };
    let inputs = inputs.for_frame(frame.tree_inputs, frame.root_background_source);
    let answer =
        crate::painting::recording_slot::RecordingJob::new(frame, recorder, viewport, None).run_on_paint_thread(inputs);
    host.recording().accept_recording_answer(answer);
    FfiRecordingStart::Recorded
}

/// Records the box `subtree` of `host`'s document alone, with `inputs` and the viewport `viewport`, and has the
/// compositor rasterize it under `token` into a bitmap `target` allocates, without the transforms, effects and clips
/// around the box. The raster covers the box and what it draws, scaled down to fit in `maximum_size`, if given, and in
/// 8192 device pixels on a side. Answers the raster's size in `out_size` and where `point_in_viewport`, if given, lands
/// in it in `out_point`, in CSS pixels. The recording is not published.
///
/// # Safety
///
/// As for [`render_state_record_display_list`]. `connection` must hold one reference to the live connection to the
/// compositor of this thread, and `poster` one reference to a live poster on its transport, which the caller gives up,
/// and a bitmap `target` allocates must be live for the call.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn render_state_rasterize_element(
    connection: libipc_rust::cpp_connection::FfiConnection,
    poster: libipc_rust::cpp_connection::FfiThreadSafeMessagePoster,
    token: u64,
    document: &crate::dom::node::NodeCell,
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
    viewport: NodeSlotId,
    inputs: crate::painting::host::FfiRecordingInputs,
    text_fragment_ranges: ak::Span<'_, crate::dom::range::RangeRef>,
    subtree: NodeSlotId,
    publish: crate::painting::host::FfiRecordingPublishCallbacks,
    maximum_size: Option<&crate::layout::used_values::FfiCssPixelSize>,
    point_in_viewport: Option<&crate::layout::used_values::FfiCssPixelPoint>,
    target: crate::painting::rasterize::FfiElementRasterTarget,
    out_size: &mut crate::layout::used_values::FfiCssPixelSize,
    out_point: &mut crate::layout::used_values::FfiCssPixelPoint,
) -> crate::painting::rasterize::RasterizationOutcome {
    use crate::painting::rasterize::{RasterizationOutcome, context_around_subtree, point_in_space_of_viewport_point};
    use libcompositing_rust::display_list::raster_inside_context::{
        RasterInsideContext, bounds_of_runs_inside_context, geometry_inside_context,
    };
    use libcompositing_rust::display_list::reach::Reach;

    const MAXIMUM_RASTER_DIMENSION: f64 = 8192.0;

    // SAFETY: Guaranteed by the caller.
    let (connection, poster) = unsafe {
        (
            libipc_rust::cpp_connection::CppConnection::adopt(connection),
            crate::paint_stage::CompositorPoster::adopt(poster),
        )
    };
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread(host) };
    let document_facts = crate::dom::highlight_states::document_recording_facts(
        &mut main_thread,
        document,
        host,
        read,
        text_fragment_ranges.as_slice(),
    );
    let mut recorder = crate::painting::record::recorder_state::RecorderState::default();
    let frame_inputs = frame_inputs(viewport, &inputs, &recorder);
    // SAFETY: The host lends the input arrays and buffers for this call, and the inputs copy what they read of them.
    let inputs = unsafe { inputs.recording_inputs(document_facts) };
    let Some(frozen) = read_arena(
        host,
        read,
        frame_inputs,
        crate::painting::recording_slot::freeze_recording_frame,
    ) else {
        return RasterizationOutcome::NotRasterized;
    };
    let scroll_offsets = host.scroll_state().device_offsets().to_vec();
    let device_pixels_per_css_pixel = frozen.tree_inputs.device_pixels_per_css_pixel;
    let to_device_pixels = |value: CssPixels| (value.to_double() * device_pixels_per_css_pixel) as f32;
    let (tree, context, space, border_box, point_in_space) = {
        let absolute_rects = core::cell::RefCell::default();
        let source = crate::painting::paint_read::PaintSource::new(&frozen.frame, &absolute_rects);
        if !source.paintable_row_is_populated(subtree) {
            return RasterizationOutcome::NotRasterized;
        }
        let Some(tree) = source.frame().paint_state().visual_context_tree.clone() else {
            return RasterizationOutcome::NotRasterized;
        };
        let context = context_around_subtree(&source, &tree, subtree);
        let space = source.paintable_data(subtree).accumulated_visual_context.spatial;
        let border_box = crate::painting::paintable_geometry::absolute_border_box_rect(&source, subtree);
        let border_box = libgfx_rust::FloatRect {
            x: to_device_pixels(border_box.x),
            y: to_device_pixels(border_box.y),
            width: to_device_pixels(border_box.width),
            height: to_device_pixels(border_box.height),
        };
        let point_in_space = match point_in_viewport {
            Some(point) => {
                let point = libgfx_rust::FloatPoint {
                    x: to_device_pixels(point.x),
                    y: to_device_pixels(point.y),
                };
                let Some(point) = point_in_space_of_viewport_point(&tree, &scroll_offsets, space, point) else {
                    return RasterizationOutcome::NotRasterized;
                };
                Some(point)
            }
            None => None,
        };
        (tree, context, space, border_box, point_in_space)
    };
    let mut inputs = inputs.for_frame(frozen.tree_inputs, frozen.root_background_source);
    inputs.isolated_subtree = Some(subtree);
    let frame = frozen.frame;
    let (pending, recorder) = crate::paint_stage::paint_thread().run(move || {
        let (pending, _) = crate::painting::recording_slot::record_frame(frame, &mut recorder, viewport, false, inputs);
        (pending, recorder)
    });
    let output = crate::painting::record::publish::publish_to_host(pending, &recorder, &main_thread, &publish);

    let geometry = geometry_inside_context(&tree, &scroll_offsets, context);
    let border_box_in_raster = geometry
        .world
        .bounds_in_root_of_rect_drawn_in(space, border_box)
        .filter(|rect| !rect.is_empty())
        .map_or(Reach::Nothing, Reach::Within);
    let Reach::Within(bounds) =
        bounds_of_runs_inside_context(&tree, &output.display_list.command_runs, context, &geometry)
            .united(border_box_in_raster)
    else {
        return RasterizationOutcome::NotRasterized;
    };
    let in_css_pixels = |value: f32| CssPixels::nearest_value_for(f64::from(value) / device_pixels_per_css_pixel);
    let rect = CssPixelRect {
        x: in_css_pixels(bounds.x),
        y: in_css_pixels(bounds.y),
        width: in_css_pixels(bounds.width),
        height: in_css_pixels(bounds.height),
    };
    if rect.is_empty() {
        return RasterizationOutcome::NotRasterized;
    }
    let point_in_rect = match point_in_space {
        Some(point) => {
            let Some(point) = geometry
                .world
                .bounds_in_root_of_rect_drawn_in(space, libgfx_rust::FloatRect::new(point.x, point.y, 0.0, 0.0))
                .map(libgfx_rust::FloatRect::top_left)
            else {
                return RasterizationOutcome::NotRasterized;
            };
            Some((in_css_pixels(point.x - bounds.x), in_css_pixels(point.y - bounds.y)))
        }
        None => None,
    };
    drop(geometry);

    let (width, height) = (rect.width.to_double(), rect.height.to_double());
    let scale = maximum_size.map_or(1.0, |maximum_size| {
        1f64.min(maximum_size.width.to_double() / width)
            .min(maximum_size.height.to_double() / height)
    });
    let device_scale = (device_pixels_per_css_pixel * scale)
        .min(MAXIMUM_RASTER_DIMENSION / width)
        .min(MAXIMUM_RASTER_DIMENSION / height);
    let device_size = libgfx_rust::IntSize {
        width: ((width * device_scale).ceil() as i32).max(1),
        height: ((height * device_scale).ceil() as i32).max(1),
    };
    let target_bitmap = target.allocate(device_size);
    if target_bitmap.is_null() {
        return RasterizationOutcome::NotRasterized;
    }
    let raster_scale = (device_scale / device_pixels_per_css_pixel) as f32;
    let inside_context = RasterInsideContext {
        context,
        raster_scale,
        origin: libgfx_rust::FloatPoint {
            x: to_device_pixels(rect.x) * raster_scale,
            y: to_device_pixels(rect.y) * raster_scale,
        },
    };
    let outcome = crate::painting::rasterize::rasterize(
        &connection,
        &poster,
        token,
        &output.display_list,
        tree,
        scroll_offsets,
        Some(inside_context),
        libgfx_rust::Color::TRANSPARENT,
        &output.resources,
        target_bitmap,
    );
    *out_size = crate::layout::used_values::FfiCssPixelSize {
        width: rect.width.scaled(scale),
        height: rect.height.scaled(scale),
    };
    if let Some((x, y)) = point_in_rect {
        *out_point = crate::layout::used_values::FfiCssPixelPoint {
            x: x.scaled(scale),
            y: y.scaled(scale),
        };
    }
    outcome
}

/// Commits the frame of `host`'s document as the rendering update leaves it to the render owner, with `recorder`, which
/// samples it beside the event loop at `timestamp`, the time of the document's timeline the update sampled its
/// animations at, and hands it to the Paint thread, which presents it as `seal` sealed it. The frame flies until the
/// host takes it in.
///
/// # Safety
///
/// `seal` must name a live presenter, and buffers of the sizes it gives.
unsafe fn commit_frame(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
    recorder: crate::painting::record::recorder_state::RecorderState,
    content: crate::render_state::CommittedContent,
    held_for_testing: bool,
    timestamp: f64,
    seal: &crate::painting::presentation::FfiSeal,
) {
    let publishes_recording = match &content {
        crate::render_state::CommittedContent::Recording { frame_inputs, .. } => frame_inputs.publishes_recording,
        crate::render_state::CommittedContent::Unrecorded { .. } => false,
    };
    // SAFETY: Guaranteed by the caller.
    let presentation = unsafe {
        crate::painting::presentation::Presentation::adopt(
            seal,
            &host.scroll_state(),
            recorder.published_recording.clone(),
            publishes_recording,
        )
    };
    let commit = crate::render_state::CommittedFrame {
        content,
        recorder,
        presentation,
        timestamp,
        held_for_testing,
    };
    let flight = host.commit_rendering_update(read, commit);
    host.recording().fly(flight);
}

/// Commits the frame of `host`'s document as a recording of its viewport with `inputs` (see [`commit_frame`]).
///
/// # Safety
///
/// As for [`render_state_record_display_list`], and `seal` must be as [`commit_frame`] takes it.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn render_state_commit_recorded_frame(
    document: &crate::dom::node::NodeCell,
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
    viewport: NodeSlotId,
    inputs: crate::painting::host::FfiRecordingInputs,
    text_fragment_ranges: ak::Span<'_, crate::dom::range::RangeRef>,
    timestamp: f64,
    seal: &crate::painting::presentation::FfiSeal,
) {
    let document_facts = {
        // SAFETY: Guaranteed by the caller.
        let mut main_thread = unsafe { main_thread(host) };
        crate::dom::highlight_states::document_recording_facts(
            &mut main_thread,
            document,
            host,
            read,
            text_fragment_ranges.as_slice(),
        )
    };
    let recorder = take_recorder_for_recording(host, read);
    let content = crate::render_state::CommittedContent::Recording {
        frame_inputs: frame_inputs(viewport, &inputs, &recorder),
        // SAFETY: The host lends the input arrays and buffers for this call, and the inputs copy what they read of them.
        inputs: unsafe { inputs.recording_inputs(document_facts) },
    };
    let held_for_testing = crate::painting::recording_slot::take_recording_hold_for_testing();
    // SAFETY: Guaranteed by the caller.
    unsafe { commit_frame(host, read, recorder, content, held_for_testing, timestamp, seal) };
}

/// Commits the frame of `host`'s document as one that keeps the display list the compositor has, and sends the render
/// state's visual context tree where `sends_visual_context_tree` says it changed (see [`commit_frame`]).
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread, and `seal` must be as [`commit_frame`] takes it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_commit_unrecorded_frame(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
    sends_visual_context_tree: bool,
    timestamp: f64,
    seal: &crate::painting::presentation::FfiSeal,
) {
    let recorder = take_recorder_for_recording(host, read);
    let content = crate::render_state::CommittedContent::Unrecorded {
        sends_visual_context_tree,
    };
    // SAFETY: Guaranteed by the caller.
    unsafe { commit_frame(host, read, recorder, content, false, timestamp, seal) };
}

/// Renders the SVG images of the committed frame of `host`'s document that waits for them, with the callbacks in
/// `publish`, and hands the frame back to the Paint thread, which presents it with them. The frame flies again until the
/// host takes it in.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread, whose committed frame landed as
/// [`FfiRecordingLanding::NeedsVectorImages`]; the callbacks in `publish` are called synchronously with their context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_render_vector_images(
    host: &crate::render_state::DocumentHost,
    publish: crate::painting::host::FfiRecordingPublishCallbacks,
) {
    // SAFETY: Guaranteed by the entry point's contract.
    let main_thread = unsafe { main_thread(host) };
    let (frame, recorder) = host
        .recording()
        .take_vector_image_frame()
        .expect("a committed frame waits for its SVG images");
    let display_lists =
        crate::painting::record::publish::render_vector_images(frame.get().requests(), &main_thread, &publish);
    let flight = crate::paint_stage::submit_presenting(frame, move |frame, presenting| {
        frame.into_inner().present(recorder, &display_lists, presenting)
    });
    host.recording().fly(flight);
}

/// Holds the next recording that flies before it reads its frame, until the test releases it or the host waits for it.
#[unsafe(no_mangle)]
pub extern "C" fn render_state_hold_next_recording_for_testing() {
    crate::painting::recording_slot::hold_next_recording_for_testing();
}

/// Keeps the Render thread from claiming the next style update that flies, until the test releases it or the host waits
/// for it, which then takes it back.
#[unsafe(no_mangle)]
pub extern "C" fn render_state_hold_next_style_flight_claim_for_testing() {
    crate::painting::recording_slot::hold_next_style_flight_claim_for_testing();
}

/// Holds the next style update that flies before it reads anything, until the test releases it or the host waits
/// for it.
#[unsafe(no_mangle)]
pub extern "C" fn render_state_hold_next_style_flight_for_testing() {
    crate::painting::recording_slot::hold_next_style_flight_for_testing();
}

/// Lets the recording held for the test go.
#[unsafe(no_mangle)]
pub extern "C" fn render_state_release_held_recording_for_testing() {
    crate::painting::recording_slot::release_held_recording_for_testing();
}

/// Takes the recording in flight of `host`'s document in where it has finished, and answers how it landed. The event
/// loop calls it between two tasks, so it never waits. A recording that landed writes whether presenting its frame sent
/// the compositor other scroll offsets than the frame before to `presented_other_scroll_offsets`.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread, and the event loop must call this between two tasks.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_take_finished_recording_in(
    host: &crate::render_state::DocumentHost,
    presented_other_scroll_offsets: &mut bool,
) -> FfiRecordingLanding {
    let boundary = crate::render_state::TaskBoundary::at_event_loop_entry(&TAKES_FINISHED_RECORDING_IN);
    let landing = host.recording().take_finished_recording_in(
        &boundary,
        |rows_version| landed_recording_stands(host, rows_version),
        &mut |output, publishes_recording| {
            take_in_presented_recording(host, output, publishes_recording);
        },
    );
    recording_landing(landing, presented_other_scroll_offsets)
}

/// Waits for the recording in flight of `host`'s document and takes it in, and answers how it landed (see
/// [`render_state_take_finished_recording_in`]).
#[unsafe(no_mangle)]
pub extern "C" fn render_state_join_recording_in_flight(
    host: &crate::render_state::DocumentHost,
    presented_other_scroll_offsets: &mut bool,
) -> FfiRecordingLanding {
    let landing = host.recording().join_recording_in_flight(
        |rows_version| landed_recording_stands(host, rows_version),
        &mut |output, publishes_recording| {
            take_in_presented_recording(host, output, publishes_recording);
        },
    );
    recording_landing(landing, presented_other_scroll_offsets)
}

/// Takes the output of a recording that presented itself in as the document's last.
fn take_in_presented_recording(
    host: &crate::render_state::DocumentHost,
    output: std::sync::Arc<crate::painting::record::RecordingOutput>,
    publishes_recording: bool,
) {
    host.take_in_recording(output, publishes_recording);
}

/// Decodes the images that the recording `host`'s document took in last draws at another size than their frames hold
/// pixels for again, at the size their draws need, where the device pixels the draws are in are shown at
/// `device_pixel_scale` times their size.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread, which is the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_decode_images_at_sizes_drawn(
    host: &crate::render_state::DocumentHost,
    device_pixel_scale: f64,
) {
    crate::html::bitmap_image::decode_images_at_sizes_drawn(
        &host.image_draw_scales_of_landed_recording(),
        device_pixel_scale,
    );
}

/// Answers how a recording landed, and writes what the presentation it gave back presented to
/// `presented_other_scroll_offsets`.
fn recording_landing(
    landing: crate::painting::recording_slot::RecordingLanding,
    presentation: &mut bool,
) -> FfiRecordingLanding {
    use crate::painting::recording_slot::RecordingLanding;
    match landing {
        RecordingLanding::NoneInFlight => FfiRecordingLanding::NoneInFlight,
        RecordingLanding::StillInFlight => FfiRecordingLanding::StillInFlight,
        RecordingLanding::Landed(given_back) => {
            give_back(given_back, presentation);
            FfiRecordingLanding::Landed
        }
        RecordingLanding::LandedBehindRows(given_back) => {
            give_back(given_back, presentation);
            FfiRecordingLanding::LandedBehindRows
        }
        RecordingLanding::NothingRecorded(given_back) => {
            give_back(given_back, presentation);
            FfiRecordingLanding::NothingRecorded
        }
        RecordingLanding::PresentedUnrecorded(given_back) => {
            give_back(given_back, presentation);
            FfiRecordingLanding::PresentedUnrecorded
        }
        RecordingLanding::NeedsVectorImages => FfiRecordingLanding::NeedsVectorImages,
    }
}

/// Writes whether the presentation a recording gave back, if any, sent the compositor other scroll offsets than the
/// frame before to `presented_other_scroll_offsets`.
fn give_back(
    given_back: Option<crate::painting::presentation::Presentation>,
    presented_other_scroll_offsets: &mut bool,
) {
    *presented_other_scroll_offsets =
        given_back.is_some_and(|presentation| presentation.presented_other_scroll_offsets());
}

/// Whether the rows of `host`'s document are still at `version`, so that a recording that landed with a frame frozen
/// there shows what a hit test of the rows finds. The recording dropped its frame and the lease it held, so the style
/// engine frees what it kept for that lease here too, however idle the document stays.
fn landed_recording_stands(host: &crate::render_state::DocumentHost, version: crate::layout::RowsVersion) -> bool {
    // A frame in flight, or a round that flew and is not paid yet, writes the rows, which then stand for no recording
    // made before it.
    let Some(here) = host.layout_waits_for_no_frame() else {
        return false;
    };
    host.ask(here, |state| {
        let arena = state.arena_mut();
        arena.with_style_engine(|engine| engine.free_style_records_kept_for_leases());
        arena.rows_version() == version
    })
}

/// `tree` with the compositor's animations sampled at the time the query reads them at, where it reads them so, kept in
/// `sampled`; otherwise `tree` itself.
fn tree_as_the_query_reads_it<'tree>(
    tree: &'tree crate::painting::visual_context::VisualContextTree,
    callbacks: &crate::painting::host::FfiHitTestQueryCallbacks,
    sampled: &'tree mut Option<crate::painting::visual_context::VisualContextTree>,
) -> &'tree crate::painting::visual_context::VisualContextTree {
    match callbacks.visual_animation_sample_time_ns() {
        Some(sample_time_ns) if tree.has_visual_animations() => {
            sampled.insert(tree.with_visual_animation_samples(sample_time_ns))
        }
        _ => tree,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn layout_hit_test_items_on_screen_generation(host: &crate::render_state::DocumentHost) -> u64 {
    host.recording().hit_test_items_generation()
}

/// The DOM node a hit on the paintable dispatches events to.
#[unsafe(no_mangle)]
pub extern "C" fn layout_paintable_event_dispatch_target(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
    slot: NodeSlotId,
) -> crate::painting::host::FfiNodeIdentity {
    read_measured_rows(host, read, |rows| {
        crate::painting::hit_test::resolve::event_dispatch_target_of_paintable(rows, slot)
    })
}

/// Answers `query` about `point` through `answer`, from the rows as of every write the host made, with every row's
/// scrollable overflow and ink overflow measured, in `read`. A hit test paints nothing, so it walks the overlays a
/// frame paints.
fn with_point_query<R>(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
    query: &crate::painting::host::FfiHitTestQuery,
    point: FfiCssPixelPoint,
    default: R,
    answer: impl FnOnce(
        &crate::layout::row_reads::RowSnapshot,
        &crate::painting::paint_read::PaintSource<'_>,
        crate::painting::hit_test::walk::PointQuery<'_>,
    ) -> R,
) -> R {
    let scroll_state = host.scroll_state();
    let callbacks =
        crate::painting::host::FfiHitTestQueryCallbacks::for_host_query(query, scroll_state.device_offsets());
    host.read_rows_measured_for_hit_testing(read, |rows, source| {
        let Some(tree) = rows.visual_context_tree.as_deref() else {
            return default;
        };
        let mut sampled = None;
        let tree = tree_as_the_query_reads_it(tree, &callbacks, &mut sampled);
        let world = callbacks.build_world_transforms(tree);
        let callbacks = &callbacks.with_world_transforms(&world);
        answer(
            rows,
            source,
            crate::painting::hit_test::walk::PointQuery {
                tree,
                callbacks,
                viewport: rows.viewport,
                paint_overlay: true,
                point: point.into(),
            },
        )
    })
}

fn ffi_point_hit(
    rows: &crate::layout::row_reads::RowSnapshot,
    source: &crate::painting::paint_read::PaintSource<'_>,
    hit: &crate::painting::hit_test::walk::PointHit,
    root_element: u32,
    image_map_area: ImageMapArea,
) -> crate::painting::host::FfiPointHit {
    use crate::layout::node_data::{FfiNodeIdentity, NodeKind};
    use crate::painting::paint_read::GeometryRead;
    assert!(
        source.paintable_row_is_populated(hit.item.paintable),
        "a hit names a paintable that has a row"
    );
    let resolved = crate::painting::hit_test::resolve::resolve_hit(source, &hit.item, hit.local_point);
    let mut hit_node = hit.item.hit_node;
    let mut node = FfiNodeIdentity::default();
    let paintable_kind = rows.shell_facts(hit.item.paintable).map(|facts| facts.kind);

    // https://drafts.csswg.org/cssom-view/#dom-document-elementfrompoint
    // 2. If there is a box in the viewport that would be a target for hit testing at coordinates x,y, when applying
    //    the transforms that apply to the descendants of the viewport, return the associated element and terminate
    //    these steps.
    // 3. If the document has a root element, return the root element and terminate these steps.
    // AD-HOC: Our viewport refers to the document instead of the root element. The steps above imply that we should
    //         not hit test the viewport as a box, and report the root element as hit when we otherwise miss, so we
    //         correct those hits here. This is where both pointer event hit testing and elementFromPoint() converge.
    if paintable_kind == Some(NodeKind::Viewport)
        && let Some(root_row) = crate::css::style::tree::StyleNodeID::from_raw(root_element)
            .and_then(|root_element| rows.bound_row(root_element))
            .filter(|&row| rows.shell_facts(row).is_some() && source.paintable_row_is_populated(row))
    {
        node = FfiNodeIdentity {
            style_node: root_element,
            is_document: false,
        };
        hit_node = root_row;
    }

    // https://html.spec.whatwg.org/multipage/image-maps.html#image-map-processing-model
    // NB: The image publishes the areas of the map it is associated with onto its row, so the hit names one of them
    //     without asking the DOM for the map or for the areas' attributes.
    let mut image_map_area_is_unresolved = false;
    if node.is_none() && paintable_kind.is_some() {
        match image_map_area {
            ImageMapArea::Resolve => {
                node.style_node = image_map_area_at(rows, source, hit.item.paintable, hit.local_point);
            }
            ImageMapArea::LeaveToConsumer => image_map_area_is_unresolved = true,
        }
    }
    if node.is_none() {
        node = resolved.dispatch;
    }
    if node.is_none() {
        node = resolved.fallback_dispatch;
    }

    crate::painting::host::FfiPointHit {
        paintable: hit.item.paintable,
        hit_node,
        node,
        chrome_widget_kind: hit.item.chrome_widget_kind,
        local: hit.local_point.into(),
        resolved,
        image_map_area_is_unresolved,
    }
}

/// Whether a hit names the area of an image map under it right away, or leaves that to whoever consumes the hit.
#[derive(Clone, Copy)]
enum ImageMapArea {
    Resolve,
    LeaveToConsumer,
}

/// The area of the image map of the image whose paintable row is `paintable` that covers `local_point`, named by its
/// style-tree identity, or zero for none.
fn image_map_area_at(
    rows: &crate::layout::row_reads::RowSnapshot,
    source: &crate::painting::paint_read::PaintSource<'_>,
    paintable: NodeSlotId,
    local_point: crate::css::css_pixels::CssPixelPoint,
) -> u32 {
    // For historical reasons, the coordinates must be interpreted relative to the displayed image after any
    // stretching caused by the CSS 'width' and 'height' properties.
    let origin = crate::painting::paintable_geometry::absolute_rect_or_default(source, paintable).location();
    let x = (local_point.x - origin.x).to_float();
    let y = (local_point.y - origin.y).to_float();
    rows.image_map_area_for_point(paintable, x, y)
}

/// The area of an image map that the hit of `paintable` at `local` names, which a hit of all hits left to its
/// consumer, named by its style-tree identity, or zero for none.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn layout_hit_image_map_area(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
    paintable: NodeSlotId,
    local: FfiCssPixelPoint,
) -> u32 {
    host.read_rows_measured_for_hit_testing(read, |rows, source| {
        image_map_area_at(rows, source, paintable, local.into())
    })
}

/// Writes the topmost thing under `point` to `out` and answers whether there is one.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn layout_hit_test_topmost_hit(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
    query: crate::painting::host::FfiHitTestQuery,
    point: FfiCssPixelPoint,
    out: &mut crate::painting::host::FfiPointHit,
) -> bool {
    match topmost_point_hit(host, read, &query, point) {
        Some(hit) => {
            *out = hit;
            true
        }
        None => false,
    }
}

/// The topmost hit under `point`, as `query` reads the rows of `host`, spending `read`.
pub(crate) fn topmost_point_hit(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
    query: &crate::painting::host::FfiHitTestQuery,
    point: FfiCssPixelPoint,
) -> Option<crate::painting::host::FfiPointHit> {
    with_point_query(host, read, query, point, None, |rows, source, point_query| {
        crate::painting::hit_test::walk::topmost_hit(source, point_query)
            .map(|hit| ffi_point_hit(rows, source, &hit, query.root_element, ImageMapArea::Resolve))
    })
}

/// Where the caret goes for `point`, as `query` reads the rows of `host`, spending `read`, constrained to the subtree
/// of the row `constraint_scope` unless that is the invalid slot.
pub(crate) fn caret_at_point(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
    query: &crate::painting::host::FfiHitTestQuery,
    point: FfiCssPixelPoint,
    constraint_scope: NodeSlotId,
) -> FfiCaretAt {
    with_point_query(host, read, query, point, None, |_, source, point_query| {
        crate::painting::hit_test::caret::caret_position_from_point(source, point_query, constraint_scope)
    })
    .unwrap_or_else(FfiCaretAt::none)
}

/// Hands `visit` everything under `point`, topmost first.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread; the sink pointer must stay valid for this
/// synchronous call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn layout_hit_test_all_hits(
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
    query: crate::painting::host::FfiHitTestQuery,
    point: FfiCssPixelPoint,
    sink: *mut c_void,
    visit: unsafe extern "C" fn(*mut c_void, &crate::painting::host::FfiPointHit),
) {
    let hits = with_point_query(host, read, &query, point, Vec::new(), |rows, source, point_query| {
        crate::painting::hit_test::walk::all_hits(source, point_query)
            .iter()
            // NB: The caller can stop at any hit, so the ones it never consumes look up no area.
            .map(|hit| ffi_point_hit(rows, source, hit, query.root_element, ImageMapArea::LeaveToConsumer))
            .collect()
    });
    for hit in &hits {
        // SAFETY: The C++ sink consumes the hit synchronously.
        unsafe { visit(sink, hit) };
    }
}

/// The caret position at `point`, or where `constraint_scope` is a box, the one that box gives it, with its boundary
/// named by the identity of its node. `element_style_nodes` is the node of each element StyleNodeID of the document,
/// as its StyleComputer keeps them. Runs no script.
///
/// # Safety
///
/// `host` must be the live document host of the live document `document`, on its document's thread, and each node of
/// `element_style_nodes` that is not null a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn layout_hit_test_caret_position_from_point(
    document: &crate::dom::node::NodeCell,
    element_style_nodes: ak::Span<'_, crate::dom::node_ref::NullableNodeRef>,
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
    query: crate::painting::host::FfiHitTestQuery,
    point: FfiCssPixelPoint,
    constraint_scope: NodeSlotId,
    out: &mut crate::painting::host::FfiHitCaretPosition,
) {
    let caret_at = caret_at_point(host, read, &query, point, constraint_scope);
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread(host) };
    // SAFETY: The document is live.
    let document = unsafe { crate::dom::node_ref::NodeRef::from_cell(document, &main_thread) };
    let element_of_style_node =
        |style_node: u32| Option::from(*element_style_nodes.as_slice().get(style_node as usize)?);
    *out = hit_caret_position(&main_thread, document, caret_at, element_of_style_node)
        .unwrap_or_else(crate::painting::host::FfiHitCaretPosition::none);
}

/// The identity of `node`, as DOM::NodeIdentity::of() gives it: the document, or the StyleNodeID of a shadow root, an
/// element or a text node.
fn node_identity_of(
    main_thread: &crate::stage::MainThread<'_>,
    node: crate::dom::node_ref::NodeRef,
) -> crate::painting::host::FfiNodeIdentity {
    use crate::dom::node_class::NodeClassId;
    if node.node_type() == crate::dom::node_core::NodeType::DOCUMENT_NODE {
        return crate::painting::host::FfiNodeIdentity {
            style_node: 0,
            is_document: true,
        };
    }
    let has_style_node = node.is_shadow_root() || node.is_element() || node.class_id().is_a(NodeClassId::Text);
    let style_node = has_style_node
        .then(|| node.read(main_thread).core().style_node_id())
        .flatten();
    crate::painting::host::FfiNodeIdentity {
        style_node: style_node.map_or(0, |style_node| style_node.raw()),
        is_document: false,
    }
}

/// The caret position `caret_at` resolves to in `document`, as Painting::CaretPosition names it, or none where its node
/// is gone, or it resolved before or after a node that has no parent. `element_of_style_node` finds the node of an
/// element StyleNodeID.
pub(crate) fn hit_caret_position(
    main_thread: &crate::stage::MainThread<'_>,
    document: crate::dom::node_ref::NodeRef,
    caret_at: FfiCaretAt,
    element_of_style_node: impl Fn(u32) -> Option<crate::dom::node_ref::NodeRef>,
) -> Option<crate::painting::host::FfiHitCaretPosition> {
    use crate::painting::host::{FfiBoundaryIdentity, FfiCaretBoundaryKind, FfiHitCaretPosition};
    let resolved = caret_at.caret;
    if !resolved.has_position || (!resolved.node.is_document && resolved.node.style_node == 0) {
        return None;
    }
    let mut position = FfiHitCaretPosition {
        has_position: true,
        paintable: caret_at.paintable,
        has_debug_rect: resolved.has_debug_rect,
        debug_rect: resolved.debug_rect,
        ..FfiHitCaretPosition::none()
    };
    if resolved.boundary == FfiCaretBoundaryKind::Offset {
        // NB: The node of a boundary in a node is named by the identity of its row, which a row loses with its node.
        position.boundary = FfiBoundaryIdentity {
            node: resolved.node,
            offset: resolved.offset as u32,
        };
        position.affinity_is_upstream = resolved.affinity_is_upstream;
        return Some(position);
    }
    // NB: A caret position before, after or at the index of a node only resolves on the box of an element.
    let dom_node = if resolved.node.is_document {
        document
    } else {
        element_of_style_node(resolved.node.style_node)?
    };
    let parent = dom_node.parent()?;
    let parent_identity = node_identity_of(main_thread, parent);
    let index =
        core::iter::successors(dom_node.previous_sibling(), |sibling| sibling.previous_sibling()).count() as u32;
    let before = FfiBoundaryIdentity {
        node: parent_identity,
        offset: index,
    };
    if resolved.boundary == FfiCaretBoundaryKind::IndexOfNodeInParent {
        position.boundary = before;
        return Some(position);
    }
    let after = FfiBoundaryIdentity {
        node: parent_identity,
        offset: index + 1,
    };
    let is_before = resolved.boundary == FfiCaretBoundaryKind::BeforeNode;
    position.boundary = if is_before { before } else { after };
    position.has_secondary_boundary = true;
    position.secondary_boundary = if is_before { after } else { before };
    Some(position)
}

/// The focus outline the image whose rendering makes the shape of the focused area element of `document` a focusable
/// area paints along that shape, where that element's outline-style is auto, as of every write `host` made, spending
/// `read`.
/// https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
///
/// # Safety
///
/// `host` must be the live document host of the live document `document`, and the call must be made on the main
/// thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_focused_area_outline(
    document: &crate::dom::node::NodeCell,
    host: &crate::render_state::DocumentHost,
    read: &crate::render_state::BegunRead,
) -> crate::painting::host::FfiFocusedAreaOutline {
    let no_outline = crate::painting::host::FfiFocusedAreaOutline {
        image: NodeSlotId::INVALID,
        area: 0,
    };
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread(host) };
    // SAFETY: Guaranteed by the caller.
    let document = unsafe { crate::dom::node_ref::NodeRef::from_cell(document, &main_thread) };
    let Some(area) = crate::html::focus::focused_area(&mut main_thread, document)
        .filter(|area| area.class_id() == crate::dom::node_class::NodeClassId::HTMLAreaElement)
    else {
        return no_outline;
    };
    let outline_is_auto = area
        .read(&main_thread)
        .as_element()
        .and_then(|element| element.installed_style())
        .is_some_and(|style| {
            style.computed_values().misc_layout().outline_style == crate::css::css_enums::outline_style::AUTO
        });
    if !outline_is_auto {
        return no_outline;
    }
    // The shapes of area elements in an image map associated with an img element that is being rendered and is not
    // inert. Focused area elements have no box of their own, so the image whose rendering makes the area's shape a
    // focusable area paints the focus outline along that shape.
    let identities = host.row_identities(read);
    let image_row = |img| {
        crate::html::hyperlink::row_of_box(&main_thread, &identities, img)
            .filter(|&row| crate::painting::ffi::render_state_has_paintable_row(host, row))
    };
    let outline = crate::html::image::first_image_associated_with_area(&main_thread, area, |img| {
        image_row(img).is_some() && !crate::html::focus::is_inert(img)
    })
    .and_then(image_row)
    .zip(area.read(&main_thread).core().style_node_id());
    match outline {
        Some((image, area)) => crate::painting::host::FfiFocusedAreaOutline {
            image,
            area: area.raw(),
        },
        None => no_outline,
    }
}

/// The flex layout the paintable recorded, as the devtools protocol serializes it, which names each flex item by its
/// DOM node's unique id while the row that recorded the item names it by its style node.
///
/// # Safety
///
/// `host` must be the live document host of the live document `document`, on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_paintable_flex_layout_json(
    document: &crate::dom::node::NodeCell,
    host: &DocumentHost,
    paintable: NodeSlotId,
    container_node_id: i64,
    context: *mut c_void,
    consume: unsafe extern "C" fn(*mut c_void, *const u8, usize),
) {
    let data = {
        read_arena(host, node_read(), paintable, |arena, paintable| {
            if !arena.paintable_row_is_populated(paintable) {
                return None;
            }
            crate::painting::paintable_geometry::committed_flex_layout_data(arena, paintable)
        })
    };
    let Some(data) = data else {
        return;
    };
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread(host) };
    // SAFETY: Guaranteed by the caller.
    let document = unsafe { crate::dom::node_ref::NodeRef::from_cell(document, &main_thread) };
    let main_thread = core::cell::RefCell::new(main_thread);
    let json = crate::painting::devtools_layout::serialize_flex_layout(&data, container_node_id, |style_node| {
        let main_thread = &mut *main_thread.borrow_mut();
        let node = crate::dom::hooks::node_for_style_node(main_thread, document, style_node.raw())?;
        Some(crate::dom::node_directory::unique_id(main_thread, node))
    });
    // SAFETY: The caller copies the bytes synchronously.
    unsafe { consume(context, json.as_ptr(), json.len()) };
}
