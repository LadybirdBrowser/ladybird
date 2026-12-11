/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The used value of `user-select`, which decides what of a node's text a user can select, for a DOM node and for a
//! box of the layout tree.
//! https://drafts.csswg.org/css-ui/#propdef-user-select

use super::editability::is_editing_host;
use super::hooks;
use super::node::NodeCell;
use super::node_class::NodeClassId;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use super::queries::flat_tree_parent;
use crate::css::css_enums::user_select;
use crate::editing::exec_command::is_mutable;
use crate::html::focus::is_inert;
use crate::layout::node_data::{GENERATED_FOR_AFTER, GENERATED_FOR_BEFORE, NodeFlag, NodeKind, NodeSlotId};
use crate::layout::row_reads::RowSnapshot;
use crate::render_state::{BegunRead, DocumentHost};
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!();

/// The used value of `user-select` of `node`, as CSS::UserSelect numbers it.
/// https://drafts.csswg.org/css-ui/#propdef-user-select
fn user_select_used_value(main_thread: &MainThread<'_>, node: NodeRef) -> u8 {
    // https://html.spec.whatwg.org/multipage/interaction.html#inert-subtrees
    // NB: The user can't select the text of inert nodes. The inert flags of HTML elements tell inertness, which a
    //     modal dialog escapes, so it doesn't pass down to children the way user-select: none does.
    if is_inert(node) {
        return user_select::NONE;
    }

    let element = if node.is_element() {
        Some(node)
    } else {
        let node_type = node.node_type();
        if node_type != NodeType::TEXT_NODE && node_type != NodeType::CDATA_SECTION_NODE {
            return user_select::TEXT;
        }
        flat_tree_parent_element(node)
    };

    element.map_or(user_select::NONE, |element| {
        used_user_select_for_element(main_thread, element)
    })
}

/// The nearest ancestor of `node` in the flat tree that is an element.
fn flat_tree_parent_element(node: NodeRef) -> Option<NodeRef> {
    std::iter::successors(flat_tree_parent(node), |&parent| flat_tree_parent(parent)).find(|parent| parent.is_element())
}

fn used_user_select_for_element(main_thread: &MainThread<'_>, element: NodeRef) -> u8 {
    let Some(element_read) = element.read(main_thread).as_element() else {
        return user_select::NONE;
    };
    let Some(style) = element_read.installed_style() else {
        return user_select::NONE;
    };

    // The used value is the same as the computed value, except:
    let computed_value = style.computed_values().misc_interaction().user_select;

    let is_text_control = matches!(
        element.class_id(),
        NodeClassId::HTMLInputElement | NodeClassId::HTMLTextAreaElement
    );
    if is_editing_host(main_thread, element) || (is_text_control && is_mutable(main_thread, element)) {
        return user_select::CONTAIN;
    }

    if computed_value != user_select::AUTO {
        return computed_value;
    }

    if let Some(parent_element) = element_read.element_to_inherit_style_from() {
        let parent_used_value = used_user_select_for_element(main_thread, parent_element.node().into());
        if parent_used_value == user_select::ALL || parent_used_value == user_select::NONE {
            return parent_used_value;
        }
    }

    user_select::TEXT
}

/// What the used value of `user-select` of a box reads: the rows of the document's layout, and the document's nodes.
struct BoxReads<'a, 'm> {
    main_thread: &'a mut MainThread<'m>,
    document: NodeRef,
    rows: &'a RowSnapshot,
}

impl BoxReads<'_, '_> {
    fn flags(&self, row: NodeSlotId) -> u32 {
        self.rows.node(row).map_or(0, |node| node.flags)
    }

    fn parent(&self, row: NodeSlotId) -> Option<NodeSlotId> {
        self.rows
            .node(row)
            .map(|node| node.parent)
            .filter(|parent| !parent.is_invalid())
    }

    fn has_style(&self, row: NodeSlotId) -> bool {
        self.flags(row) & NodeFlag::HasStyle as u32 != 0
    }

    fn has_style_or_parent_with_style(&self, row: NodeSlotId) -> bool {
        std::iter::successors(Some(row), |&row| self.parent(row)).any(|row| self.has_style(row))
    }

    /// The computed `user-select` of the row, which carries a style.
    fn user_select(&self, row: NodeSlotId) -> u8 {
        self.rows
            .node(row)
            .and_then(|node| node.style)
            .map_or(user_select::AUTO, |style| {
                // SAFETY: The rows keep the style of each row alive.
                unsafe { style.view() }.misc_interaction().user_select
            })
    }

    /// The DOM node the row stands for, if any.
    fn dom_node(&mut self, row: NodeSlotId) -> Option<NodeRef> {
        let node = self.rows.node(row)?;
        if node.flags & NodeFlag::Anonymous as u32 != 0 {
            return None;
        }
        // The document has no StyleNodeID; its row is the viewport.
        if node.kind == NodeKind::Viewport {
            return Some(self.document);
        }
        // A row kept after its node was removed has no style node and names nothing.
        let style_node = node.style_node?;
        hooks::node_for_style_node(self.main_thread, self.document, style_node.raw())
    }

    /// The used value of `user-select` of the box of the row.
    /// https://drafts.csswg.org/css-ui/#propdef-user-select
    fn used_value(&mut self, row: NodeSlotId) -> u8 {
        if !self.has_style_or_parent_with_style(row) {
            return user_select::NONE;
        }

        let generated_for = self.rows.node(row).map_or(0, |node| node.generated_for);
        if generated_for == 0
            && let Some(node) = self.dom_node(row)
        {
            return user_select_used_value(self.main_thread, node);
        }

        let style_source = if self.has_style(row) {
            Some(row)
        } else {
            self.parent(row)
        };
        let computed_value = style_source.map_or(user_select::AUTO, |row| self.user_select(row));
        if computed_value != user_select::AUTO {
            return computed_value;
        }

        if generated_for == GENERATED_FOR_BEFORE || generated_for == GENERATED_FOR_AFTER {
            return user_select::NONE;
        }

        if let Some(parent) = self.parent(row) {
            return self.used_value(parent);
        }

        user_select::TEXT
    }
}

/// The used value of `user-select` of the box of the row `id` of the layout of `document`, as CSS::UserSelect numbers
/// it. Runs no script.
///
/// # Safety
///
/// `host` must be the host of the live document `document`, the row must be one a layout node the caller holds
/// stands for, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_layout_user_select_used_value(
    document: &NodeCell,
    host: &DocumentHost,
    read: &BegunRead,
    id: NodeSlotId,
) -> u8 {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread(host) };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    let rows = host.fresh_rows(read);
    BoxReads {
        main_thread: &mut main_thread,
        document,
        rows: &rows,
    }
    .used_value(id)
}
