/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The offsetParent IDL attribute of HTML elements.
//! https://drafts.csswg.org/cssom-view-1/#dom-htmlelement-offsetparent
//!
//! What the layout nodes and the computed styles of the elements it walks are, C++ answers through
//! [`hooks::offset_parent_step`].

use core::ffi::c_void;

use crate::dom::hooks;
use crate::dom::hooks::OffsetParentStep;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::flat_tree_parent;
use crate::dom::queries::is_closed_shadow_hidden_from;
use crate::dom::strings::units_equal_ascii;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The nearest ancestor of `node` in the flat tree that is an element, if any.
fn flat_tree_parent_element(node: NodeRef) -> Option<NodeRef> {
    core::iter::successors(flat_tree_parent(node), |&ancestor| flat_tree_parent(ancestor))
        .find(|ancestor| ancestor.is_element())
}

/// https://drafts.csswg.org/cssom-view-1/#dom-htmlelement-offsetparent
fn offset_parent(main_thread: &mut MainThread<'_>, read: *const c_void, element: NodeRef) -> Option<NodeRef> {
    let step = |main_thread: &mut MainThread<'_>, node, step| hooks::offset_parent_step(main_thread, read, node, step);

    // 1. If any of the following holds true return null and terminate this algorithm:
    //    - The element does not have an associated box.
    //    - The element is the root element.
    //    - The element is the HTML body element.
    //    - The element’s computed value of the position property is fixed and no ancestor establishes a fixed position
    //      containing block.
    if !step(main_thread, element, OffsetParentStep::HasLayoutNode) {
        return None;
    }
    if element
        .parent()
        .is_some_and(|parent| parent.node_type() == NodeType::DOCUMENT_NODE)
    {
        return None;
    }
    if element.class_id() == NodeClassId::HTMLBodyElement {
        return None;
    }
    let no_ancestor_establishes_a_fixed_position_containing_block = step(
        main_thread,
        element,
        OffsetParentStep::NoAncestorEstablishesAFixedPositionContainingBlock,
    );
    let element_is_fixed_position = step(main_thread, element, OffsetParentStep::LayoutNodeIsFixedPosition);
    if element_is_fixed_position && no_ancestor_establishes_a_fixed_position_containing_block {
        return None;
    }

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
        let ancestor_is_fixed_position = step(main_thread, ancestor, OffsetParentStep::StylePositionIsFixed);
        if ancestor_is_closed_shadow_hidden
            && ancestor_is_fixed_position
            && no_ancestor_establishes_a_fixed_position_containing_block
        {
            return None;
        }

        // 2. If ancestor is not closed-shadow-hidden from the element and satisfies at least one of the following,
        //    terminate this algorithm and return ancestor.
        if !ancestor_is_closed_shadow_hidden {
            // NB: An ancestor in the flat tree may not have a layout node (e.g., it has display: none).
            //     Such ancestors can't be positioned or establish containing blocks, so we skip those checks.
            // - The element is in a fixed position containing block, and ancestor is a containing block for
            //   fixed-positioned descendants.
            if element_is_in_a_fixed_position_containing_block {
                if step(
                    main_thread,
                    ancestor,
                    OffsetParentStep::EstablishesAFixedPositioningContainingBlock,
                ) {
                    return Some(ancestor);
                }
            }
            // - The element is not in a fixed position containing block, and:
            else {
                // - ancestor is a containing block of absolutely-positioned descendants (regardless of whether there
                //   are any absolutely-positioned descendants).
                // NB: is_positioned() covers positioned inline ancestors, which
                //     establishes_an_absolute_positioning_containing_block() excludes because they do not generate a
                //     box.
                if step(
                    main_thread,
                    ancestor,
                    OffsetParentStep::IsPositionedOrEstablishesAnAbsolutePositioningContainingBlock,
                ) {
                    return Some(ancestor);
                }
                // - It is the body element.
                if ancestor.class_id() == NodeClassId::HTMLBodyElement {
                    return Some(ancestor);
                }
                // - The computed value of the position property of the element is static and the ancestor is one of
                //   the following HTML elements: td, th, or table.
                if step(main_thread, element, OffsetParentStep::StylePositionIsStatic) {
                    let ancestor_element = ancestor
                        .read(main_thread)
                        .as_element()
                        .expect("the ancestor is an element");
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

        if step(main_thread, ancestor, OffsetParentStep::LayoutNodeIsFixedPosition) {
            element_is_in_a_fixed_position_containing_block = true;
        }

        // 3. If there is no more parent of ancestor in the flat tree, terminate this algorithm and return null.
        // 4. Let ancestor be the parent of ancestor in the flat tree.
        ancestor = flat_tree_parent_element(ancestor)?;
    }
}

/// The offsetParent of `element`, an HTML element, or null, where `read` is the C++ Layout::BegunRead that the caller
/// holds, with layout up to date. Runs no script.
/// https://drafts.csswg.org/cssom-view-1/#dom-htmlelement-offsetparent
///
/// # Safety
///
/// The element must be live, `read` held for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_offset_parent(element: &NodeCell, read: *const c_void) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    offset_parent(&mut main_thread, read, element)
        // SAFETY: The offset parent is a flat tree ancestor of the element, which keeps it alive.
        .map(|offset_parent| unsafe { &*core::ptr::from_ref(offset_parent.cell()) })
}
