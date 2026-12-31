/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What follows from the style that a box takes.

use super::document_of;
use super::node_data::{NodeKind, NodeSlotId};
use super::node_facts::kind_and_style_make_scroll_container;
use crate::css::computed_value_views::{ComputedValuesView, StyleRecordGroups};
use crate::css::css_enums::scroll_snap_strictness;
use crate::css::scroll_state::forget_snapped_areas;
use crate::dom::cssom_view::document_element;
use crate::dom::element_style::push_highlight_pseudo_styles_if_any;
use crate::dom::entry_node::{EntryHost, LentNode};
use crate::painting::ffi::is_scroll_snap_container;

crate::render_state::held_node_entries!();

/// Takes in that the box `slot` of `kind` has `style` now. `element` is the element it stands for, if any.
///
/// # Safety
///
/// `style` must be the live style of the box, which the host holds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn layout_did_update_style_of_box(
    host: EntryHost<'_>,
    slot: NodeSlotId,
    kind: NodeKind,
    style: &StyleRecordGroups,
    element: Option<&LentNode>,
) {
    let (mut main_thread, host) = host.enter();
    let document = document_of(host);
    let element = element.map(|element| element.hold(&main_thread));
    let style = ComputedValuesView::of_record_groups(style);
    if let Some(element) = element {
        push_highlight_pseudo_styles_if_any(&main_thread, element);
    }

    let has_snap_type = style.misc_interaction().scroll_snap_strictness != scroll_snap_strictness::NONE;
    if has_snap_type {
        document.document_core().may_have_scroll_snap_areas.set(true);
    }

    // The scroll snap properties specified on the root element apply to the viewport rather than to its own box.
    let read = host.begun_read_of_held_node(node_read());
    let is_viewport = kind == NodeKind::Viewport || (element.is_some() && element == document_element(document));
    let scroll_container = if is_viewport {
        // NB: The root element's style can be published before the layout tree gives the document a viewport to snap
        //     with, and is published again once building the layout tree binds this node's style record.
        let identities = host.row_identities(read);
        let Some(viewport) = identities
            .bound_viewport_row()
            .filter(|&row| identities.shell_facts(row).is_some())
        else {
            return;
        };
        viewport
    } else if kind_and_style_make_scroll_container(kind, Some(style)) {
        slot
    } else {
        return;
    };

    // A style change can make a box a snap container without the paint tree being built again, so the box registers
    // itself here as well as when it is built.
    if (is_viewport || has_snap_type) && is_scroll_snap_container(&main_thread, document, host, scroll_container) {
        host.host_tables().register_scroll_snap_container(scroll_container);
        return;
    }

    // A box that does not snap is snapped to no snap areas, so that a scroll it is given while it does not snap is not
    // undone by a re-snap once it snaps again.
    forget_snapped_areas(&mut main_thread, document, host, read, scroll_container);
}
