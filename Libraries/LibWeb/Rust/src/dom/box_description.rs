/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The DOM node a box of the layout tree stands for, and the description of a box that layout traces and debug logs
//! name it by.

use super::bindings::html_uppercased_qualified_name;
use super::hooks;
use super::node::NodeCell;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use crate::layout::node_data::{NodeFlag, NodeKind, NodeSlotId};
use crate::layout::row_reads::RowSnapshot;
use crate::render_state::{BegunRead, DocumentHost};
use crate::stage::MainThread;
use std::ffi::c_void;

crate::stage::main_thread_ffi_entries!();

/// The DOM node of `document` the row `row` of its layout stands for, if any. Runs no script.
pub(crate) fn dom_node_of_row(
    main_thread: &mut MainThread<'_>,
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
    hooks::node_for_style_node(main_thread, document, style_node.raw())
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
    let node_name = match node.node_type() {
        NodeType::ELEMENT_NODE => String::from_utf16_lossy(&html_uppercased_qualified_name(node).to_utf16()),
        NodeType::TEXT_NODE => "#text".into(),
        NodeType::CDATA_SECTION_NODE => "#cdata-section".into(),
        _ => "#document".into(),
    };
    description.push('<');
    description.push_str(&node_name);
    description.push('>');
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
