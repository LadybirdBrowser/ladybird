/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The offsetParent and scrollParent IDL attributes of HTML elements.
//! https://drafts.csswg.org/cssom-view-1/#dom-htmlelement-offsetparent
//! https://drafts.csswg.org/cssom-view-1/#dom-htmlelement-scrollparent

use crate::css::css_enums::positioning;
use crate::css::style::style_nodes::node_for_style_node;
use crate::dom::cssom_view::{forced_read, layout_node, scrolling_element_without_layout_update};
use crate::dom::element::as_element;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::flat_tree_parent;
use crate::dom::queries::is_closed_shadow_hidden_from;
use crate::dom::strings::units_equal_ascii;
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::painting::paint_read::{GeometryRead, PaintRead, PaintSource};
use crate::painting::style_queries::{
    any_ancestor_establishes_a_fixed_position_containing_block, establishes_positioning_containing_blocks,
    is_anonymous, is_fixed_position, is_positioned, is_scroll_container,
};
use crate::render_state::DocumentHost;
use crate::stage::MainThread;

/// The nearest ancestor of `node` in the flat tree that is an element, if any.
pub(crate) fn flat_tree_parent_element(node: NodeRef) -> Option<NodeRef> {
    core::iter::successors(flat_tree_parent(node), |&ancestor| flat_tree_parent(ancestor))
        .find(|ancestor| ancestor.is_element())
}

/// The box of an element that can have an offsetParent and a scrollParent.
struct ElementBox {
    slot: NodeSlotId,
    is_fixed_position: bool,
    no_ancestor_establishes_a_fixed_position_containing_block: bool,
}

/// The first step of finding the offsetParent and the scrollParent of `element`: its box, or none if the element has
/// neither.
fn box_of_element(main_thread: &MainThread<'_>, host: &DocumentHost, element: NodeRef) -> Option<ElementBox> {
    // 1. If any of the following holds true return null and terminate this algorithm:
    //    - The element does not have an associated box.
    //    - The element is the root element.
    //    - The element is the HTML body element.
    //    - The element’s computed value of the position property is fixed and no ancestor establishes a fixed position
    //      containing block.
    let slot = layout_node(main_thread, host, element)?;
    if element
        .parent()
        .is_some_and(|parent| parent.node_type() == NodeType::DOCUMENT_NODE)
    {
        return None;
    }
    if element.class_id() == NodeClassId::HTMLBodyElement {
        return None;
    }
    let element_box = host.read_rows(forced_read(), false, |rows| ElementBox {
        slot,
        is_fixed_position: is_fixed_position(rows, slot),
        no_ancestor_establishes_a_fixed_position_containing_block:
            !any_ancestor_establishes_a_fixed_position_containing_block(rows, slot),
    });
    let has_neither =
        element_box.is_fixed_position && element_box.no_ancestor_establishes_a_fixed_position_containing_block;
    (!has_neither).then_some(element_box)
}

/// The scrollParent of `element`, an HTML element, or null, with layout up to date. Runs no script.
/// https://drafts.csswg.org/cssom-view-1/#dom-htmlelement-scrollparent
pub(crate) fn scroll_parent(main_thread: &MainThread<'_>, host: &DocumentHost, element: NodeRef) -> Option<NodeRef> {
    // 1. If any of the following holds true, return null and terminate this algorithm:
    //    - The element does not have an associated box.
    //    - The element is the root element.
    //    - The element is the body element.
    //    - The element’s computed value of the position property is fixed and no ancestor establishes a fixed position
    //      containing block.
    let element_box = box_of_element(main_thread, host, element)?;

    let document = element.document();
    // NB: The document stands for the initial containing block.
    let scroll_parent = host.read_rows(forced_read(), false, |rows| {
        // 2. Let ancestor be the containing block of the element in the flat tree and repeat these substeps:
        let mut ancestor = rows.node_containing_block_if_live(element_box.slot)?;
        loop {
            // 1. If ancestor is the initial containing block, return the scrollingElement for the element’s document if
            //    it is not closed-shadow-hidden from the element, otherwise return null.
            if rows.node_kind_if_live(ancestor) == Some(NodeKind::Viewport) {
                return Some(document);
            }

            // 2. If ancestor is not closed-shadow-hidden from the element, and is a scroll container, terminate this
            //    algorithm and return ancestor.
            let ancestor_node = (!is_anonymous(rows, ancestor))
                .then(|| rows.node_style_node(ancestor))
                .flatten()
                .and_then(|style_node| node_for_style_node(document, style_node.raw()));
            if let Some(ancestor_node) = ancestor_node
                && !is_closed_shadow_hidden_from(ancestor_node, element)
                && is_scroll_container(rows, ancestor)
            {
                return Some(ancestor_node);
            }

            // 3. If the computed value of the position property of ancestor is fixed, and no ancestor establishes a
            //    fixed position containing block, terminate this algorithm and return null.
            if is_fixed_position(rows, ancestor)
                && element_box.no_ancestor_establishes_a_fixed_position_containing_block
            {
                return None;
            }

            // 4. Let ancestor be the containing block of ancestor in the flat tree.
            ancestor = rows.node_containing_block_if_live(ancestor)?;
        }
    })?;
    if scroll_parent != document {
        return Some(scroll_parent);
    }
    scrolling_element_without_layout_update(main_thread, document)
        .filter(|&scrolling_element| !is_closed_shadow_hidden_from(scrolling_element, element))
}

/// What finding the offsetParent of an element asks about the box of an ancestor.
#[derive(Default)]
struct AncestorBox {
    is_fixed_position: bool,
    contains_absolutely_positioned: bool,
    contains_fixed_positioned: bool,
}

impl AncestorBox {
    fn of(rows: &PaintSource<'_>, slot: NodeSlotId) -> Self {
        let (contains_absolutely_positioned, contains_fixed_positioned) =
            establishes_positioning_containing_blocks(rows, slot);
        Self {
            is_fixed_position: is_fixed_position(rows, slot),
            // NB: is_positioned() covers positioned inline ancestors, which
            //     establishes_positioning_containing_blocks() excludes because they do not generate a box.
            contains_absolutely_positioned: contains_absolutely_positioned || is_positioned(rows, slot),
            contains_fixed_positioned,
        }
    }
}

/// The computed value of the position property of `element`, which has style.
fn style_position(main_thread: &MainThread<'_>, element: NodeRef) -> u8 {
    let style = as_element(main_thread, element).installed_style();
    style.expect("the element has style").computed_values().position()
}

/// The offsetParent of `element`, an HTML element, or null, with layout up to date. Runs no script.
/// https://drafts.csswg.org/cssom-view-1/#dom-htmlelement-offsetparent
pub(crate) fn offset_parent(main_thread: &MainThread<'_>, host: &DocumentHost, element: NodeRef) -> Option<NodeRef> {
    let ElementBox {
        is_fixed_position: element_is_fixed_position,
        no_ancestor_establishes_a_fixed_position_containing_block,
        ..
    } = box_of_element(main_thread, host, element)?;

    // NB: The spec does not define "the element is in a fixed position containing block".  Other engines treat it as
    //     holding only when the element itself is fixed-positioned. We also set it to true for the remainder of the
    //     walk once a fixed-positioned ancestor is crossed.
    let mut element_is_in_a_fixed_position_containing_block = element_is_fixed_position;

    // 2. Let ancestor be the parent of the element in the flat tree and repeat these substeps:
    let mut ancestor = flat_tree_parent_element(element)?;
    loop {
        // 1. If ancestor is closed-shadow-hidden from the element, its computed value of the position property is
        //    fixed, and no ancestor establishes a fixed position containing block, terminate this algorithm and return
        //    null.
        let ancestor_is_closed_shadow_hidden = is_closed_shadow_hidden_from(ancestor, element);
        let ancestor_is_fixed_position = style_position(main_thread, ancestor) == positioning::FIXED;
        if ancestor_is_closed_shadow_hidden
            && ancestor_is_fixed_position
            && no_ancestor_establishes_a_fixed_position_containing_block
        {
            return None;
        }

        // NB: An ancestor in the flat tree may not have a layout node (e.g., it has display: none).
        //     Such ancestors can't be positioned or establish containing blocks, so we skip those checks.
        let ancestor_box = layout_node(main_thread, host, ancestor)
            .map(|slot| host.read_rows(forced_read(), false, |rows| AncestorBox::of(rows, slot)))
            .unwrap_or_default();

        // 2. If ancestor is not closed-shadow-hidden from the element and satisfies at least one of the following,
        //    terminate this algorithm and return ancestor.
        if !ancestor_is_closed_shadow_hidden {
            // - The element is in a fixed position containing block, and ancestor is a containing block for
            //   fixed-positioned descendants.
            if element_is_in_a_fixed_position_containing_block {
                if ancestor_box.contains_fixed_positioned {
                    return Some(ancestor);
                }
            }
            // - The element is not in a fixed position containing block, and:
            else {
                // - ancestor is a containing block of absolutely-positioned descendants (regardless of whether there
                //   are any absolutely-positioned descendants).
                if ancestor_box.contains_absolutely_positioned {
                    return Some(ancestor);
                }
                // - It is the body element.
                if ancestor.class_id() == NodeClassId::HTMLBodyElement {
                    return Some(ancestor);
                }
                // - The computed value of the position property of the element is static and the ancestor is one of
                //   the following HTML elements: td, th, or table.
                if style_position(main_thread, element) == positioning::STATIC {
                    let ancestor_element = as_element(main_thread, ancestor);
                    let local_name = ancestor_element.local_name().units();
                    if ["td", "th", "table"]
                        .iter()
                        .any(|name| units_equal_ascii(local_name, name))
                    {
                        return Some(ancestor);
                    }
                }
            }
            // - FIXME: The element has a different effective zoom than ancestor.
        }

        if ancestor_box.is_fixed_position {
            element_is_in_a_fixed_position_containing_block = true;
        }

        // 3. If there is no more parent of ancestor in the flat tree, terminate this algorithm and return null.
        // 4. Let ancestor be the parent of ancestor in the flat tree.
        ancestor = flat_tree_parent_element(ancestor)?;
    }
}
