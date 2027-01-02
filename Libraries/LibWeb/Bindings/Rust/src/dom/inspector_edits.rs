/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The edits of the DOM that DevTools asks for.
//!
//! Each names nodes by their unique IDs, and answers with the unique ID of the node it leaves the user at, or None where
//! it does not apply, such as to a node that is gone by then.

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Utf16View, Vm};
use libweb_rust::dom::attributes::{element_remove_attribute, element_set_attribute_value};
use libweb_rust::dom::bindings::{self as dom_bindings, HookException, OnMainThreadByContract, TreeLink};
use libweb_rust::dom::element_factory::element_like_with_local_name;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::dom::node_directory::{live_node_from_unique_id, unique_id_of};
use libweb_rust::dom::pre_insert::PreInsertValidity;

use crate::bindings::dom_node::{DomNode, create_an_html_element};
use crate::bindings::interface::{realm_of_node_document, with_temporary_execution_context};
use crate::bindings::world::on_main_thread;
use crate::dom::element::set_outer_html_to_compliant_input;
use crate::dom::node::node_of;
use crate::html::html_insertion::fragment_serializing_algorithm_steps;

fn node_with_id(cx: OnMainThreadByContract, id: i64) -> Option<DomNode> {
    live_node_from_unique_id(cx, id).map(node_of)
}

/// Runs the steps of an edit of the node whose unique ID is `id`, which give the node to answer with.
fn edit(id: i64, steps: impl FnOnce(OnMainThreadByContract, DomNode) -> Option<DomNode>) -> Option<i64> {
    let cx = on_main_thread(Vm::of_this_thread());
    let node = node_with_id(cx, id)?;
    // NB: Without an execution context around it, the removal of a document element that is in a view transition would
    //     perform a microtask checkpoint while it is under way.
    with_temporary_execution_context(realm_of_node_document(node.cell()), || steps(cx, node))
        .map(|node| unique_id_of(cx, node.cell()))
}

/// As edit(), for an edit that applies to elements alone.
fn edit_element(id: i64, steps: impl FnOnce(OnMainThreadByContract, DomNode) -> Option<DomNode>) -> Option<i64> {
    edit(id, |cx, node| is_element(cx, &node).then(|| steps(cx, node)).flatten())
}

fn is_element(cx: OnMainThreadByContract, node: &DomNode) -> bool {
    dom_bindings::node_is_a(cx, node.cell(), NodeClassId::Element)
}

fn is_text_or_comment(cx: OnMainThreadByContract, node: &DomNode) -> bool {
    [NodeClassId::Text, NodeClassId::Comment]
        .iter()
        .any(|class| dom_bindings::node_is_a(cx, node.cell(), *class))
}

fn insert(cx: OnMainThreadByContract, parent: &DomNode, node: DomNode, child: Option<DomNode>) -> Option<DomNode> {
    let validity = dom_bindings::pre_insert(cx, parent.cell(), node.cell(), child.as_ref().map(DomNode::cell));
    (validity == PreInsertValidity::Valid).then_some(node)
}

fn set_data(cx: OnMainThreadByContract, node: DomNode, data: &Utf16String) -> Option<DomNode> {
    if !is_text_or_comment(cx, &node) {
        return None;
    }
    let length = dom_bindings::character_data_length_in_code_units(cx, node.cell());
    dom_bindings::replace_data(cx, node.cell(), 0, length, data, true).then_some(node)
}

fn link(cx: OnMainThreadByContract, node: &DomNode, link: TreeLink) -> Option<DomNode> {
    dom_bindings::tree_link(cx, node.cell(), link).map(node_of)
}

/// The markup of the element with the ID, or of its children alone without `outer`, or the data of the text or comment,
/// or None if it is no such node.
pub(crate) fn markup(id: i64, outer: bool) -> Option<Utf16String> {
    let cx = on_main_thread(Vm::of_this_thread());
    let node = node_with_id(cx, id)?;
    match is_element(cx, &node) {
        true => fragment_serializing_algorithm_steps(&node, cx, false, outer).ok(),
        false => is_text_or_comment(cx, &node).then(|| dom_bindings::character_data_data(cx, node.cell())),
    }
}

/// Sets the outerHTML of the element, or the data of the text or comment.
pub(crate) fn set_outer_html(id: i64, html: &Utf16String) -> Option<i64> {
    edit(id, |cx, node| match is_element(cx, &node) {
        true => set_outer_html_to_compliant_input(&node, cx, html, None)
            .ok()
            .map(|()| node),
        false => set_data(cx, node, html),
    })
}

pub(crate) fn set_text(id: i64, text: &Utf16String) -> Option<i64> {
    edit(id, |cx, node| set_data(cx, node, text))
}

/// Moves the children of `from` to the end of `to`, as far as script that runs meanwhile lets it.
fn move_children(cx: OnMainThreadByContract, from: &DomNode, to: &DomNode) {
    while let Some(child) = link(cx, from, TreeLink::FirstChild) {
        if insert(cx, to, child, None).is_none() {
            break;
        }
    }
}

/// Replaces the element with one that is named `name`, which takes its attributes and children.
pub(crate) fn set_tag(id: i64, name: &Utf16FlyString) -> Option<i64> {
    edit_element(id, |cx, element| {
        link(cx, &element, TreeLink::Parent)?;
        let new_element = node_of(element_like_with_local_name(cx, element.cell(), name));
        // NB: The new element gets its children before it is in the tree, because a script or a custom element uses
        //     them as soon as it is. Moving them can run script, such as the abort listener of a navigation in a
        //     frame, which can move or remove the element, so its parent is read after that.
        move_children(cx, &element, &new_element);
        if let Some(parent) = link(cx, &element, TreeLink::Parent) {
            dom_bindings::replace_child(cx, parent.cell(), new_element.cell(), element.cell());
        }
        if link(cx, &new_element, TreeLink::Parent).is_none() {
            move_children(cx, &new_element, &element);
            return None;
        }
        Some(new_element)
    })
}

/// Sets the attributes, in place of the one that is named `replaced` if there is one.
pub(crate) fn set_attributes(
    id: i64,
    attributes: Vec<(Utf16FlyString, Utf16String)>,
    mut replaced: Option<Utf16FlyString>,
) -> Option<i64> {
    edit_element(id, |cx, element| {
        for (name, value) in attributes {
            replaced = replaced.filter(|replaced| {
                !Utf16View::of_fly_string(replaced).equals_ignoring_ascii_case(Utf16View::of_fly_string(&name))
            });
            // NB: Invalid attributes are ignored for now, but we may want to tell the user that this failed.
            element_set_attribute_value(cx, element.cell(), &name, value);
        }
        if let Some(replaced) = replaced {
            element_remove_attribute(cx, element.cell(), &replaced);
        }
        Some(element)
    })
}

/// Appends a new div element to the node.
pub(crate) fn create_child(id: i64) -> Option<i64> {
    edit(id, |cx, node| {
        let document = node_of(dom_bindings::node_document(cx, node.cell()));
        insert(
            cx,
            &node,
            create_an_html_element(document, &ak::fly_string!("div")),
            None,
        )
    })
}

/// Moves the node into the one whose unique ID is `parent`, before its child whose unique ID is `sibling`, or to its
/// end if there is none.
pub(crate) fn move_node(id: i64, parent: i64, sibling: Option<i64>) -> Option<i64> {
    edit(id, |cx, node| {
        let sibling = match sibling {
            None => None,
            Some(id) => Some(node_with_id(cx, id)?),
        };
        insert(cx, &node_with_id(cx, parent)?, node, sibling)
    })
}

/// Inserts a copy of the node and its descendants after it.
pub(crate) fn duplicate(id: i64) -> Option<i64> {
    edit(id, |cx, node| {
        let parent = link(cx, &node, TreeLink::Parent)?;
        let copy = dom_bindings::clone_node(cx, node.cell(), true, &mut HookException::None).ok()?;
        insert(cx, &parent, node_of(copy), link(cx, &node, TreeLink::NextSibling))
    })
}

/// Removes the node, and answers with the one before it, or else with its parent.
pub(crate) fn remove(id: i64) -> Option<i64> {
    edit(id, |cx, node| {
        let previous = link(cx, &node, TreeLink::PreviousSibling).or_else(|| link(cx, &node, TreeLink::Parent))?;
        dom_bindings::remove_from_parent(cx, node.cell());
        Some(previous)
    })
}
