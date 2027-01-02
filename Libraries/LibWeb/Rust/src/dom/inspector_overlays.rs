/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the developer tools have a document paint over its boxes: the box model of a highlighted node, and the tracks
//! and lines of grid and flex containers. A document names the nodes by their unique IDs, which do not keep them alive.

use super::entry_node::EntryNode;
use super::highlight_states::HighlightReads;
use super::node_core::NodeType;
use super::node_directory::{node_from_unique_id, unique_id};
use super::node_ref::NodeRef;
use super::rare_extras::{ensure_rare_extras, rare_extras};
use super::strings::FlyStringField;
use crate::animations::bindings_api::pseudo_element_name;
use crate::animations::timeline_source::row_of;
use crate::css::style::reaction_application::{DisplayListInvalidation, request_document_repaint};
use crate::layout::node_data::NodeSlotId;
use crate::painting::paint_read::GeometryRead;
use crate::painting::paintable_geometry::page_border_box_rect;
use crate::painting::record::inputs::{InspectorHighlight, InspectorOverlayInputs};
use crate::render_state::BegunRead;
use crate::stage::MainThread;
use libgfx_rust::Color;
use libsnapshot_rust::SnapshotInParts;
use std::cell::{Cell, OnceCell, RefCell};

const LONGEST_NAME_IN_LABEL: usize = 80;

#[derive(Default)]
struct InspectorOverlays {
    /// The highlighted node, and the pseudo-element of it that is, as CSS::PseudoElement numbers it.
    highlight: Cell<Option<(i64, Option<u8>)>>,
    grids: RefCell<Vec<(i64, GridOverlayOptions)>>,
    flexboxes: RefCell<Vec<(i64, Color)>>,
}

#[derive(Default, SnapshotInParts)]
pub(crate) struct InspectorOverlaysField(
    #[snapshot(refused = "what the developer tools paint over the page")] OnceCell<Box<InspectorOverlays>>,
);

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct GridOverlayOptions {
    pub color: Color,
    pub show_area_names: bool,
    pub show_line_numbers: bool,
    pub show_track_sizes: bool,
    pub show_infinite_lines: bool,
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InspectorOverlayKind {
    Highlight,
    Grid,
    Flexbox,
}

fn overlays<'a>(document: NodeRef) -> Option<&'a InspectorOverlays> {
    let overlays = rare_extras(document)?.rarer()?.inspector_overlays.0.get()?;
    Some(overlays)
}

/// Puts an overlay over `node` with `put`, which gets the unique ID of the node.
fn put_overlay(main_thread: &mut MainThread<'_>, node: NodeRef, put: impl FnOnce(&InspectorOverlays, i64)) {
    let (document, id) = (node.document(), unique_id(main_thread, node));
    let extras = ensure_rare_extras(main_thread, document).ensure_rarer();
    put(extras.inspector_overlays.0.get_or_init(Box::default), id);
    request_document_repaint(main_thread, document, DisplayListInvalidation::PaintCommands);
}

fn put_in_list<T>(list: &RefCell<Vec<(i64, T)>>, id: i64, options: T) {
    let mut list = list.borrow_mut();
    list.retain(|(other, _)| *other != id);
    list.push((id, options));
}

/// Highlights `node`, or its pseudo-element `pseudo_element`, in place of what is.
pub(super) fn put_highlight(main_thread: &mut MainThread<'_>, node: NodeRef, pseudo_element: Option<u8>) {
    put_overlay(main_thread, node, |overlays, id| {
        overlays.highlight.set(Some((id, pseudo_element)));
    });
}

/// As `put_highlight`, where a `pseudo_element` of `u8::MAX` is none.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_put_inspector_highlight(node: EntryNode<'_>, pseudo_element: u8) {
    let (mut main_thread, node) = node.enter();
    put_highlight(
        &mut main_thread,
        node,
        (pseudo_element != u8::MAX).then_some(pseudo_element),
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_put_grid_overlay(node: EntryNode<'_>, options: &GridOverlayOptions) {
    let (mut main_thread, node) = node.enter();
    put_overlay(&mut main_thread, node, |overlays, id| {
        put_in_list(&overlays.grids, id, *options);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_put_flexbox_overlay(node: EntryNode<'_>, color: &Color) {
    let (mut main_thread, node) = node.enter();
    put_overlay(&mut main_thread, node, |overlays, id| {
        put_in_list(&overlays.flexboxes, id, *color);
    });
}

/// Removes the overlays of `kind` of `document` from the node whose unique ID is `node_id`, or all of them where that
/// is 0.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_remove_inspector_overlays(
    document: EntryNode<'_>,
    kind: InspectorOverlayKind,
    node_id: i64,
) {
    let (mut main_thread, document) = document.enter();
    remove_overlays(&mut main_thread, document, kind, node_id);
}

pub(super) fn remove_overlays(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    kind: InspectorOverlayKind,
    node_id: i64,
) {
    let Some(overlays) = overlays(document) else {
        return;
    };
    let stays = |id| node_id != 0 && id != node_id;
    match kind {
        InspectorOverlayKind::Highlight => overlays
            .highlight
            .set(overlays.highlight.get().filter(|(id, _)| stays(*id))),
        InspectorOverlayKind::Grid => overlays.grids.borrow_mut().retain(|(id, _)| stays(*id)),
        InspectorOverlayKind::Flexbox => overlays.flexboxes.borrow_mut().retain(|(id, _)| stays(*id)),
    }
    request_document_repaint(main_thread, document, DisplayListInvalidation::PaintCommands);
}

/// The overlays a recording of the document of `reads` paints.
pub(super) fn inspector_overlay_inputs(reads: &mut HighlightReads<'_, '_>, read: &BegunRead) -> InspectorOverlayInputs {
    let Some(overlays) = overlays(reads.document) else {
        return InspectorOverlayInputs::default();
    };
    InspectorOverlayInputs {
        highlight: overlays
            .highlight
            .get()
            .and_then(|(id, pseudo_element)| highlight(reads, read, id, pseudo_element)),
        grids: rows_of(reads, &overlays.grids),
        flexboxes: rows_of(reads, &overlays.flexboxes),
    }
}

fn rows_of<T: Copy>(reads: &mut HighlightReads<'_, '_>, list: &RefCell<Vec<(i64, T)>>) -> Vec<(NodeSlotId, T)> {
    let list = list.borrow();
    list.iter()
        .filter_map(|&(id, options)| {
            let node = node_of(reads, id)?;
            Some((reads.row_of(node)?, options))
        })
        .collect()
}

fn node_of(reads: &mut HighlightReads<'_, '_>, id: i64) -> Option<NodeRef> {
    node_from_unique_id(reads.main_thread, id).filter(|node| node.document() == reads.document)
}

fn highlight(
    reads: &mut HighlightReads<'_, '_>,
    read: &BegunRead,
    id: i64,
    pseudo_element: Option<u8>,
) -> Option<InspectorHighlight> {
    let node = node_of(reads, id)?;
    let row = match pseudo_element {
        Some(_) if node.is_element() => row_of(reads.main_thread, reads.host, node, pseudo_element),
        _ => reads.row_of(node),
    }?;
    let border_box = reads.host.read_rows(read, false, |rows| {
        rows.paintable_row_is_populated(row)
            .then(|| page_border_box_rect(rows, row).on_page())
    })?;
    let mut name = name_of(reads.main_thread, node);
    if let Some(pseudo_element) = pseudo_element {
        name.push_str("::");
        name.push_str(pseudo_element_name(pseudo_element));
    }
    let rounded = |length: f64| (length * 100.0).round() / 100.0;
    Some(InspectorHighlight {
        paintable: row,
        label: format!(
            "{name}  {} \u{d7} {}",
            rounded(border_box.width.to_double()),
            rounded(border_box.height.to_double())
        ),
    })
}

/// The name of a node as the author of a style sheet would select it.
fn name_of(main_thread: &MainThread<'_>, node: NodeRef) -> String {
    let Some(element) = node.read(main_thread).as_element() else {
        return if node.node_type() == NodeType::TEXT_NODE {
            "#text"
        } else {
            "#document"
        }
        .into();
    };
    let text_of = |name: &FlyStringField| String::from_utf16_lossy(&name.to_fly_string().to_utf16());
    let mut name = text_of(element.local_name());
    if let Some(id) = element.id() {
        name.push('#');
        name.push_str(&text_of(id));
    }
    for class_name in element.classes() {
        name.push('.');
        name.push_str(&text_of(class_name));
    }
    name.chars().take(LONGEST_NAME_IN_LABEL).collect()
}
