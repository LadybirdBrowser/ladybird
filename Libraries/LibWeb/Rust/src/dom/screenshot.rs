/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a screenshot of more than the viewport shows.

use super::bindings::OnMainThreadByContract;
use super::cssom_view::{ScrollBox, forced_read, viewport_mapping_of};
use super::document::{UpdateLayoutReason, update_layout};
use super::element_visibility::show_contents_of_auto_content_visibility;
use super::entry_node::EntryNode;
use super::node_ref::NodeRef;
use crate::layout::used_values::FfiCssPixelRect;
use crate::painting::client_rects::{border_box_rect_of_fragments, bounding_client_rect};
use crate::stage::MayRunScript;

/// The box of `node`, once the layout of its document is up to date.
// NB: What is outside the viewport may have skipped its contents, which the screenshot shows.
fn lay_out_box<'a>(main_thread: &mut MayRunScript<'_>, document: &'a NodeRef, node: NodeRef) -> Option<ScrollBox<'a>> {
    update_layout(main_thread, *document, UpdateLayoutReason::ProcessScreenshot);
    show_contents_of_auto_content_visibility(main_thread, *document);
    update_layout(main_thread, *document, UpdateLayoutReason::ProcessScreenshot);
    ScrollBox::of_node(OnMainThreadByContract::of(main_thread), document.cell(), node.cell())
        .filter(|node_box| node_box.has_committed_box())
}

/// Writes the rect that `node` paints its box into, on the page of its document, to `border_box`, and where that box
/// shows in the viewport, past every scroll that moves it (or none, for a fixed box), to `client_rect`. Returns whether
/// it has a box.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_node_rects_for_screenshot(
    node: EntryNode<'_>,
    border_box: &mut FfiCssPixelRect,
    client_rect: &mut FfiCssPixelRect,
) -> bool {
    let (mut main_thread, node) = node.enter_to_run_script();
    let document = node.document();
    let Some(node_box) = lay_out_box(&mut main_thread, &document, node) else {
        return false;
    };
    let mapping = viewport_mapping_of(&main_thread, node_box.host(), document);
    node_box.host().read_rows(forced_read(), false, |rows| {
        *border_box = border_box_rect_of_fragments(rows, node_box.slot()).on_page().into();
        *client_rect = bounding_client_rect(rows, node_box.slot(), &mapping.mapping()).into();
    });
    true
}

/// Writes the rect of everything that `document`, which is rendered, can be scrolled to, on its page, to `rect`.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_rect_for_screenshot(document: EntryNode<'_>, rect: &mut FfiCssPixelRect) {
    let (mut main_thread, document) = document.enter_to_run_script();
    let viewport = lay_out_box(&mut main_thread, &document, document).expect("a rendered document has a viewport box");
    *rect = viewport.scrolling_area().0.into();
}
