/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The edits of the DOM that DevTools asks for.
//!
//! Each names nodes by their unique IDs, and answers with the unique ID of the node it leaves the user at, or 0 where
//! it does not apply, such as to a node that is gone by then.

use ak::{Span, Utf16String};
use libjs_rust::api::{Utf16View, Vm};
use libweb_rust::dom::attributes::{element_remove_attribute, element_set_attribute_value};
use libweb_rust::dom::bindings::{self as dom_bindings, HookException, OnMainThreadByContract, TreeLink};
use libweb_rust::dom::element_factory::element_like_with_local_name;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::dom::node_directory::{live_node_from_unique_id, unique_id_of};
use libweb_rust::dom::pre_insert::PreInsertValidity;

use crate::bindings::dom_node::{DomNode, create_an_html_element};
use crate::bindings::interface::{realm_of_node_document, with_temporary_execution_context};
use crate::bindings::lent_string::{LentUtf16FlyString, LentUtf16String};
use crate::bindings::world::on_main_thread;
use crate::dom::element::set_outer_html_to_compliant_input;
use crate::dom::node::node_of;
use crate::html::html_insertion::fragment_serializing_algorithm_steps;

fn node_with_id(cx: OnMainThreadByContract, id: i64) -> Option<DomNode> {
    live_node_from_unique_id(cx, id).map(node_of)
}

/// Runs the steps of an edit of the node whose unique ID is `id`, which give the node to answer with.
fn edit(id: i64, steps: impl FnOnce(OnMainThreadByContract, DomNode) -> Option<DomNode>) -> i64 {
    let cx = on_main_thread(Vm::of_this_thread());
    let Some(node) = node_with_id(cx, id) else {
        return 0;
    };
    // NB: Without an execution context around it, the removal of a document element that is in a view transition would
    //     perform a microtask checkpoint while it is under way.
    with_temporary_execution_context(realm_of_node_document(node.cell()), || steps(cx, node))
        .map_or(0, |node| unique_id_of(cx, node.cell()))
}

/// As edit(), for an edit that applies to elements alone.
fn edit_element(id: i64, steps: impl FnOnce(OnMainThreadByContract, DomNode) -> Option<DomNode>) -> i64 {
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
/// as the raw word of a string that the caller takes, or 0 if it is no such node.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_inspector_markup(id: i64, outer: bool) -> usize {
    let cx = on_main_thread(Vm::of_this_thread());
    let markup = node_with_id(cx, id).and_then(|node| match is_element(cx, &node) {
        true => fragment_serializing_algorithm_steps(&node, cx, false, outer).ok(),
        false => is_text_or_comment(cx, &node).then(|| dom_bindings::character_data_data(cx, node.cell())),
    });
    markup.map_or(0, Utf16String::into_raw)
}

/// Sets the outerHTML of the element, or the data of the text or comment.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_inspector_set_outer_html(id: i64, html: LentUtf16String<'_>) -> i64 {
    edit(id, |cx, node| {
        let html = html.to_utf16_string();
        match is_element(cx, &node) {
            true => set_outer_html_to_compliant_input(&node, cx, &html, None)
                .ok()
                .map(|()| node),
            false => set_data(cx, node, &html),
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn web_dom_inspector_set_text(id: i64, text: LentUtf16String<'_>) -> i64 {
    edit(id, |cx, node| set_data(cx, node, &text.to_utf16_string()))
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
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_inspector_set_tag(id: i64, name: LentUtf16FlyString<'_>) -> i64 {
    edit_element(id, |cx, element| {
        link(cx, &element, TreeLink::Parent)?;
        let new_element = node_of(element_like_with_local_name(
            cx,
            element.cell(),
            &name.to_utf16_fly_string(),
        ));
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

/// An attribute that DevTools asks for, as C++ lends it.
#[repr(C)]
pub struct LentAttribute<'a> {
    name: LentUtf16FlyString<'a>,
    value: LentUtf16String<'a>,
}

/// Sets the attributes, in place of the one that is named `replaced` if there is one.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_inspector_set_attributes(
    id: i64,
    attributes: Span<'_, LentAttribute<'_>>,
    replaced: Option<LentUtf16FlyString<'_>>,
) -> i64 {
    edit_element(id, |cx, element| {
        let mut replaced = replaced.map(|name| name.to_utf16_fly_string());
        for attribute in attributes.as_slice() {
            let name = attribute.name.to_utf16_fly_string();
            replaced = replaced.filter(|replaced| {
                !Utf16View::of_fly_string(replaced).equals_ignoring_ascii_case(Utf16View::of_fly_string(&name))
            });
            // NB: Invalid attributes are ignored for now, but we may want to tell the user that this failed.
            element_set_attribute_value(cx, element.cell(), &name, attribute.value.to_utf16_string());
        }
        if let Some(replaced) = replaced {
            element_remove_attribute(cx, element.cell(), &replaced);
        }
        Some(element)
    })
}

/// Appends a new div element to the node.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_inspector_create_child(id: i64) -> i64 {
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
/// end if that is 0.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_inspector_move(id: i64, parent: i64, sibling: i64) -> i64 {
    edit(id, |cx, node| {
        let sibling = match sibling {
            0 => None,
            id => Some(node_with_id(cx, id)?),
        };
        insert(cx, &node_with_id(cx, parent)?, node, sibling)
    })
}

/// Inserts a copy of the node and its descendants after it.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_inspector_duplicate(id: i64) -> i64 {
    edit(id, |cx, node| {
        let parent = link(cx, &node, TreeLink::Parent)?;
        // SAFETY: The node is live, and the slot holds no exception.
        let copy = unsafe { dom_bindings::clone_node(cx, node.cell(), true, &mut HookException::new()) }.ok()?;
        insert(cx, &parent, node_of(copy), link(cx, &node, TreeLink::NextSibling))
    })
}

/// Removes the node, and answers with the one before it, or else with its parent.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_inspector_remove(id: i64) -> i64 {
    edit(id, |cx, node| {
        let previous = link(cx, &node, TreeLink::PreviousSibling).or_else(|| link(cx, &node, TreeLink::Parent))?;
        dom_bindings::remove_from_parent(cx, node.cell());
        Some(previous)
    })
}
