/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The DOM node a box of the layout tree stands for, and the description of a box that layout traces and debug logs
//! name it by.

use super::bindings::html_uppercased_qualified_name;
use super::node::NodeCell;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use crate::layout::node_data::{NodeFlag, NodeKind, NodeSlotId};
use crate::layout::row_reads::RowSnapshot;
use crate::painting::paint_read::PaintRow;
use crate::render_state::{BegunRead, DocumentHost};
use crate::stage::MainThread;
use libcompositing_rust::scrolling::{AsyncScrollNodeKind, AsyncScrollNodeStableID};
use std::ffi::c_void;

crate::stage::main_thread_ffi_entries!();

/// The DOM node of `document` the row `row` of its layout stands for, if any. Runs no script.
pub(crate) fn dom_node_of_row(
    _main_thread: &mut MainThread<'_>,
    document: NodeRef,
    rows: &RowSnapshot,
    row: NodeSlotId,
) -> Option<NodeRef> {
    let node = rows.node(row)?;
    if node.flags & NodeFlag::Anonymous as u32 != 0 {
        return None;
    }
    // The document has no StyleNodeID; its row is the viewport.
    if node.kind == NodeKind::Viewport {
        return Some(document);
    }
    // A row kept after its node was removed has no style node and names nothing.
    let style_node = node.style_node?;
    crate::css::style::style_nodes::node_for_style_node(document, style_node.raw())
}

/// The description of the box of the row `id` of the layout of `document`, whose host is `host`, as debug dumps and
/// traces name it, read from the rows as of every write the host made, spending `read`. Runs no script.
pub(crate) fn describe_box(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    host: &DocumentHost,
    read: &BegunRead,
    id: NodeSlotId,
) -> String {
    let rows = host.fresh_rows(read);
    describe_row(main_thread, document, &rows, id)
}

/// The kind of the box of the row `row`, then the name, id and classes of the DOM node it stands for, or "(anonymous)".
fn describe_row(main_thread: &mut MainThread<'_>, document: NodeRef, rows: &RowSnapshot, row: NodeSlotId) -> String {
    let mut description = rows
        .node(row)
        .map_or_else(String::new, |node| format!("{:?}", node.kind));
    let Some(node) = dom_node_of_row(main_thread, document, rows, row) else {
        description.push_str("(anonymous)");
        return description;
    };
    description.push_str(&describe_node(main_thread, node));
    description
}

/// The name, id and classes of `node`, as debug logs name it.
pub(crate) fn describe_node(main_thread: &mut MainThread<'_>, node: NodeRef) -> String {
    let node_name = match node.node_type() {
        NodeType::ELEMENT_NODE => String::from_utf16_lossy(&html_uppercased_qualified_name(node).to_utf16()),
        NodeType::TEXT_NODE => "#text".into(),
        NodeType::CDATA_SECTION_NODE => "#cdata-section".into(),
        _ => "#document".into(),
    };
    let mut description = format!("<{node_name}>");
    if let Some(element) = node.read(main_thread).as_element() {
        if let Some(id) = element.id() {
            description.push('#');
            description.push_str(&String::from_utf16_lossy(&id.to_fly_string().to_utf16()));
        }
        for class_name in element.classes() {
            description.push('.');
            description.push_str(&String::from_utf16_lossy(&class_name.to_fly_string().to_utf16()));
        }
    }
    description
}

/// Hands the description of the box of the row `id` of the layout of `document` to `append` as UTF-8, for a layout
/// trace or a debug log. Runs no script.
///
/// # Safety
///
/// `host` must be the host of the live document `document`, the row must be live, `append` must copy the bytes it is
/// handed before it returns, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_layout_row_describe(
    document: &NodeCell,
    host: &DocumentHost,
    read: &BegunRead,
    id: NodeSlotId,
    sink: *mut c_void,
    append: unsafe extern "C" fn(*mut c_void, *const u8, usize),
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread(host) };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    let rows = host.fresh_rows(read);
    let description = describe_row(&mut main_thread, document, &rows, id);
    // SAFETY: Guaranteed by the caller.
    unsafe { append(sink, description.as_ptr(), description.len()) };
}

/// What names the scroll node of a box across layouts: the unique ID of the element or document it stands for, or of
/// the element that generates its pseudo-element, the kind of scroll node, and the pseudo-element as
/// CSS::PseudoElement numbers it, or 0. Laid out as Web::AsyncScrollNodeStableID.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FfiAsyncScrollNodeStableId {
    pub node_id: i64,
    pub kind: AsyncScrollNodeKind,
    pub pseudo_element_type: u8,
}

impl FfiAsyncScrollNodeStableId {
    pub fn of(node_id: i64, kind: AsyncScrollNodeKind) -> Self {
        Self {
            node_id,
            kind,
            pseudo_element_type: 0,
        }
    }

    pub fn is_of_a_viewport(self) -> bool {
        matches!(
            self.kind,
            AsyncScrollNodeKind::Viewport | AsyncScrollNodeKind::VisualViewport
        )
    }
}

impl From<AsyncScrollNodeStableID> for FfiAsyncScrollNodeStableId {
    fn from(id: AsyncScrollNodeStableID) -> Self {
        Self {
            node_id: id.node_id.0,
            kind: id.kind,
            pseudo_element_type: id.pseudo_element_type,
        }
    }
}

impl From<FfiAsyncScrollNodeStableId> for AsyncScrollNodeStableID {
    fn from(id: FfiAsyncScrollNodeStableId) -> Self {
        Self {
            node_id: libcompositing_rust::display_list::commands::UniqueNodeId(id.node_id),
            kind: id.kind,
            pseudo_element_type: id.pseudo_element_type,
        }
    }
}

/// Writes what names the scroll node of the box of the row `id` of the layout of `document` to `out`, and answers
/// whether it has one: a box of no element, document or generating element has none. Runs no script.
///
/// # Safety
///
/// `host` must be the host of the live document `document`, the row must be one a layout node the caller holds stands
/// for, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_layout_row_async_scroll_node_stable_id(
    document: &NodeCell,
    host: &DocumentHost,
    read: &BegunRead,
    id: NodeSlotId,
    out: &mut FfiAsyncScrollNodeStableId,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread(host) };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    let Some(id) = async_scroll_node_stable_id(&mut main_thread, document, host, read, id) else {
        return false;
    };
    *out = id;
    true
}

/// What names the scroll node of the box of the row `id` of the layout of `document`, if it has one: a box of no
/// element, document or generating element has none. Runs no script.
pub(crate) fn async_scroll_node_stable_id(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    host: &DocumentHost,
    read: impl crate::render_state::RenderWait,
    id: NodeSlotId,
) -> Option<FfiAsyncScrollNodeStableId> {
    let rows = host.fresh_rows(read);
    let row = rows.node(id)?;
    let generated_for = row.generated_for;
    let (node, kind) = if row.kind == NodeKind::Viewport {
        (document, AsyncScrollNodeKind::Viewport)
    } else if generated_for != 0 {
        // A stale row's StyleNodeID is gone once its generator disconnects, so it names nothing.
        let generator = row
            .style_node
            .and_then(|style_node| crate::css::style::style_nodes::node_for_style_node(document, style_node.raw()))
            .filter(|generator| generator.is_element())?;
        (generator, AsyncScrollNodeKind::PseudoElement)
    } else {
        let owner = row.scroll_owner(id, |parent| rows.node(parent).map(|row| row.kind));
        let element = dom_node_of_row(main_thread, document, &rows, owner)
            .filter(|node| node.node_type() == NodeType::ELEMENT_NODE)?;
        (element, AsyncScrollNodeKind::Element)
    };
    Some(FfiAsyncScrollNodeStableId {
        node_id: super::node_directory::unique_id(main_thread, node),
        kind,
        pseudo_element_type: generated_for.saturating_sub(1),
    })
}
