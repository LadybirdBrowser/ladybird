/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The used value of `user-select`, which decides what of a node's text a user can select, for a DOM node and for a
//! box of the layout tree.
//! https://drafts.csswg.org/css-ui/#propdef-user-select

use super::box_description::dom_node_of_row;
use super::editability::is_editing_host;
use super::node_class::NodeClassId;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use crate::css::css_enums::user_select;
use crate::editing::exec_command::is_mutable;
use crate::html::focus::is_inert;
use crate::html::offset_parent::flat_tree_parent_element;
use crate::layout::node_data::{GENERATED_FOR_AFTER, GENERATED_FOR_BEFORE, NodeFlag, NodeSlotId};
use crate::layout::row_reads::RowSnapshot;

use crate::stage::MainThread;

/// The used value of `user-select` that an element has whatever its ancestors have, or none where they decide.
/// https://drafts.csswg.org/css-ui/#propdef-user-select
pub(crate) fn own_used_value(computed_value: u8, is_editing_host_or_mutable_text_control: bool) -> Option<u8> {
    // The used value is the same as the computed value, except:
    if is_editing_host_or_mutable_text_control {
        return Some(user_select::CONTAIN);
    }
    (computed_value != user_select::AUTO).then_some(computed_value)
}

/// The used value of `user-select` of `element`, from what [`own_used_value`] is of it and of the elements it inherits
/// its style from.
/// https://drafts.csswg.org/css-ui/#propdef-user-select
pub(crate) fn used_value_from_ancestors<N: Copy>(
    element: N,
    own_used_value: impl Fn(N) -> Option<u8>,
    parent: impl Fn(N) -> Option<N>,
) -> u8 {
    own_used_value(element).unwrap_or_else(|| {
        std::iter::successors(parent(element), |&ancestor| parent(ancestor))
            .find_map(own_used_value)
            .filter(|&value| value == user_select::ALL || value == user_select::NONE)
            .unwrap_or(user_select::TEXT)
    })
}

/// The used value of `user-select` of `node`, as CSS::UserSelect numbers it.
/// https://drafts.csswg.org/css-ui/#propdef-user-select
pub(crate) fn user_select_used_value(main_thread: &MainThread<'_>, node: NodeRef) -> u8 {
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
        user_select_used_value_of_element(main_thread, element, None)
    })
}

/// The used value of `user-select` of `element`, inert or not, where that of an ancestor may be known already.
pub(crate) fn user_select_used_value_of_element(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    known_ancestor: Option<(NodeRef, u8)>,
) -> u8 {
    used_value_from_ancestors(
        element,
        |element| match known_ancestor {
            Some((ancestor, value)) if ancestor == element => Some(value),
            _ => own_used_value_of_element(main_thread, element),
        },
        |element| {
            let parent = element
                .read(main_thread)
                .as_element()?
                .element_to_inherit_style_from()?;
            Some(parent.node().into())
        },
    )
}

/// Whether the used value of `user-select` of `node` is `contain`, which no ancestor decides.
pub(crate) fn contains_selection(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    node.is_element() && !is_inert(node) && own_used_value_of_element(main_thread, node) == Some(user_select::CONTAIN)
}

fn own_used_value_of_element(main_thread: &MainThread<'_>, element: NodeRef) -> Option<u8> {
    let Some(style) = element
        .read(main_thread)
        .as_element()
        .and_then(|element| element.installed_style())
    else {
        return Some(user_select::NONE);
    };
    let is_text_control = matches!(
        element.class_id(),
        NodeClassId::HTMLInputElement | NodeClassId::HTMLTextAreaElement
    );
    own_used_value(
        style.computed_values().misc_interaction().user_select,
        is_editing_host(main_thread, element) || (is_text_control && is_mutable(main_thread, element)),
    )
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

    /// The used value of `user-select` of the box of the row.
    /// https://drafts.csswg.org/css-ui/#propdef-user-select
    fn used_value(&mut self, row: NodeSlotId) -> u8 {
        if !self.has_style_or_parent_with_style(row) {
            return user_select::NONE;
        }

        let generated_for = self.rows.node(row).map_or(0, |node| node.generated_for);
        if generated_for == 0
            && let Some(node) = dom_node_of_row(self.main_thread, self.document, self.rows, row)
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

/// The used value of `user-select` of the box of the row `id` of `rows`, the layout of `document`, as CSS::UserSelect
/// numbers it. Runs no script.
pub(crate) fn box_user_select_used_value(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    rows: &RowSnapshot,
    id: NodeSlotId,
) -> u8 {
    BoxReads {
        main_thread,
        document,
        rows,
    }
    .used_value(id)
}
