/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What DevTools asks about the DOM of a page, and the answers as JSON.
//!
//! DevTools names a node by its unique ID, which is no secret: one of a node that its tree does not show, such as a node
//! of another page in this process, is answered as if there were no such node.

use std::collections::HashSet;

use ak::{Utf16String, Utf16StringUnits, Utf16View};
use serde_json::Value;

use super::bindings::may_run_script_and_node;
use super::devtools_tree::{
    InspectedChild, Json, NodeForm, for_each_inspected_child, inspected_parent, shown_node, update_layout_to_inspect,
    write_child, write_node,
};
use super::element::as_element;
use super::node::NodeCell;
use super::node_core::NodeType;
use super::node_directory::{node_from_unique_id, unique_id};
use super::node_ref::NodeRef;
use super::rooted_nodes::{RootedNodes, with_rooted_nodes};
use super::selector_query::{matches, query_selector, with_query_selector_all};
use super::tree::shadow_including_inclusive_descendants;
use crate::html::navigable_container::active_document_of_content_navigable;
use crate::stage::{MainThread, MayRunScript, OnMainThread};

/// Why a request of DevTools has no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestError {
    /// The request is none that this knows, or lacks a member.
    InvalidRequest,
    NoSuchNode,
    NoSuchRule,
    NoSuchObject,
    InvalidSelector,
}

impl RequestError {
    /// What the answer names the error.
    pub fn name(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalidRequest",
            Self::NoSuchNode => "noSuchNode",
            Self::NoSuchRule => "noSuchRule",
            Self::NoSuchObject => "noSuchObject",
            Self::InvalidSelector => "invalidSelector",
        }
    }
}

/// The member `name` of `request`, which is a string.
pub fn string_member(request: &Value, name: &str) -> Result<Utf16String, RequestError> {
    request
        .get(name)
        .and_then(Value::as_str)
        .map(Utf16String::from_utf8)
        .ok_or(RequestError::InvalidRequest)
}

fn index_member(request: &Value, name: &str) -> Option<usize> {
    usize::try_from(request.get(name)?.as_u64()?).ok()
}

/// The node with the unique ID `id`, or the one that stands for it, if it is in the tree that DevTools shows of
/// `document`.
fn inspected_node(main_thread: &mut MainThread<'_>, document: NodeRef, id: i64) -> Option<NodeRef> {
    let node = shown_node(node_from_unique_id(main_thread, id)?);
    core::iter::successors(Some(node), |&node| inspected_parent(node))
        .last()
        .filter(|&root| root == document)
        .map(|_| node)
}

/// The node that the member `name` of `request` names.
pub(crate) fn node_member(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    request: &Value,
    name: &str,
) -> Result<NodeRef, RequestError> {
    let id = request
        .get(name)
        .and_then(Value::as_i64)
        .ok_or(RequestError::InvalidRequest)?;
    inspected_node(main_thread, document, id).ok_or(RequestError::NoSuchNode)
}

/// The node that the member `name` of `request` names, of those that DevTools shows of `document`.
pub fn requested_node_member(
    cx: impl OnMainThread,
    document: &NodeCell,
    request: &Value,
    name: &str,
) -> Result<NodeRef, RequestError> {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    node_member(&mut main_thread, document, request, name)
}

/// The node that the member "node" of `request` names, of those that DevTools shows of `document`.
pub fn requested_node(cx: impl OnMainThread, document: &NodeCell, request: &Value) -> Result<NodeRef, RequestError> {
    requested_node_member(cx, document, request, "node")
}

/// Answers a request about the DOM below `document`, the top-level document of a page, or none if `kind` is no such
/// request. The answer is a JSON object.
pub fn answer(
    cx: impl OnMainThread,
    document: &NodeCell,
    kind: &str,
    request: &Value,
) -> Option<Result<String, RequestError>> {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    let main_thread = &mut main_thread;
    let answer = match kind {
        "root" | "node" => write_requested_node,
        "nodes" => write_requested_nodes,
        "children" => write_children,
        "childPlaces" => write_child_places,
        "previousSibling" | "nextSibling" => write_sibling,
        "querySelector" => write_first_match,
        "querySelectorAll" => write_all_matches,
        "search" => write_search_results,
        _ => return None,
    };
    // NB: An answer tells of the boxes of its nodes.
    update_layout_to_inspect(main_thread, document);
    let mut json = Json(String::from("{"));
    Some(answer(main_thread, document, request, &mut json).map(|()| {
        json.0.push('}');
        json.0
    }))
}

/// Writes `node`, and the nodes above it from its parent to the root, so that a tree that does not show it yet can.
fn write_node_and_ancestors(main_thread: &mut MainThread<'_>, json: &mut Json, node: NodeRef) {
    json.key("node");
    write_node(main_thread, json, node, NodeForm::Shallow);
    json.key("ancestors");
    json.0.push('[');
    for ancestor in core::iter::successors(inspected_parent(node), |&node| inspected_parent(node)) {
        json.next();
        write_node(main_thread, json, ancestor, NodeForm::Shallow);
    }
    json.0.push(']');
}

fn write_requested_node(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    request: &Value,
    json: &mut Json,
) -> Result<(), RequestError> {
    let asks_for_root = request.get("type").and_then(Value::as_str) == Some("root");
    let node = if asks_for_root {
        document
    } else {
        node_member(main_thread, document, request, "node")?
    };
    write_node_and_ancestors(main_thread, json, node);
    Ok(())
}

/// The unique IDs that the member `name` of `request` lists.
fn ids_member(request: &Value, name: &str) -> Result<Vec<i64>, RequestError> {
    let ids = request
        .get(name)
        .and_then(Value::as_array)
        .ok_or(RequestError::InvalidRequest)?;
    Ok(ids.iter().filter_map(Value::as_i64).collect())
}

/// Writes those of the nodes with the unique IDs "nodes" that DevTools shows.
fn write_requested_nodes(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    request: &Value,
    json: &mut Json,
) -> Result<(), RequestError> {
    let ids = ids_member(request, "nodes")?;
    json.key("nodes");
    json.0.push('[');
    for id in ids {
        if let Some(node) = inspected_node(main_thread, document, id) {
            json.next();
            write_node(main_thread, json, node, NodeForm::Shallow);
        }
    }
    json.0.push(']');
    Ok(())
}

/// The first of the children to write, of `count`, of which at most `maximum_count` are written: that at `start`, or one
/// that has the child at the index `around` in the middle, as far as there are children on both sides.
fn first_child_index(count: usize, maximum_count: usize, start: usize, around: Option<usize>) -> usize {
    match around {
        Some(around) => around
            .saturating_sub(maximum_count / 2)
            .min(count.saturating_sub(maximum_count)),
        None => start.min(count),
    }
}

/// Writes the children of a node. "maximumCount" limits how many, from that at the index "start" on, or with the child
/// that "around" names in their middle.
fn write_children(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    request: &Value,
    json: &mut Json,
) -> Result<(), RequestError> {
    let node = node_member(main_thread, document, request, "node")?;
    let center = match request.get("around") {
        None | Some(Value::Null) => None,
        Some(_) => Some(node_member(main_thread, document, request, "around")?),
    };

    let mut count = 0;
    let mut around = None;
    for_each_inspected_child(main_thread, node, NodeForm::Shallow, &mut |_, child| {
        if let InspectedChild::Node(child) = child
            && center == Some(child)
        {
            around = Some(count);
        }
        count += 1;
    });
    let maximum_count = index_member(request, "maximumCount").unwrap_or(count);
    let start = index_member(request, "start").unwrap_or(0);
    let first = first_child_index(count, maximum_count, start, around);

    json.member("count", count);
    json.member("start", first);
    json.key("nodes");
    json.0.push('[');
    let mut index = 0;
    for_each_inspected_child(main_thread, node, NodeForm::Shallow, &mut |main_thread, child| {
        if index >= first && index - first < maximum_count {
            write_child(main_thread, json, node, child, NodeForm::Shallow);
        }
        index += 1;
    });
    json.0.push(']');
    Ok(())
}

/// Writes those of the nodes with the unique IDs "ids" that are children of a node, in the order that DevTools shows them,
/// each with what names the child before it. So DevTools can put a few new children into a long list that it has.
fn write_child_places(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    request: &Value,
    json: &mut Json,
) -> Result<(), RequestError> {
    let node = node_member(main_thread, document, request, "node")?;
    let ids: HashSet<i64> = ids_member(request, "ids")?.into_iter().collect();
    json.key("places");
    json.0.push('[');
    let mut count = 0;
    let mut previous = None;
    for_each_inspected_child(main_thread, node, NodeForm::Shallow, &mut |main_thread, child| {
        if let InspectedChild::Node(child_node) = child
            && ids.contains(&unique_id(main_thread, child_node))
        {
            json.next();
            json.0.push('{');
            json.key("node");
            write_node(main_thread, json, child_node, NodeForm::Shallow);
            json.key("previous");
            match previous {
                Some(InspectedChild::Node(previous)) => {
                    json.0.push('{');
                    json.member("id", unique_id(main_thread, previous));
                    json.0.push('}');
                }
                Some(InspectedChild::PseudoElement(pseudo_element)) => {
                    json.0.push('{');
                    json.member("parent-id", unique_id(main_thread, node));
                    json.member("pseudo-element", pseudo_element);
                    json.0.push('}');
                }
                None => json.0.push_str("null"),
            }
            json.0.push('}');
        }
        previous = Some(child);
        count += 1;
    });
    json.0.push(']');
    json.member("count", count);
    Ok(())
}

fn write_sibling(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    request: &Value,
    json: &mut Json,
) -> Result<(), RequestError> {
    let node = node_member(main_thread, document, request, "node")?;
    let looks_back = request.get("type").and_then(Value::as_str) == Some("previousSibling");
    let Some(parent) = inspected_parent(node) else {
        json.member("node", ());
        return Ok(());
    };
    let mut previous = None;
    let mut is_past_node = false;
    let mut sibling = None;
    for_each_inspected_child(main_thread, parent, NodeForm::Shallow, &mut |_, child| {
        if matches!(child, InspectedChild::Node(child) if child == node) {
            is_past_node = true;
            if looks_back {
                sibling = previous;
            }
        } else if is_past_node && !looks_back && sibling.is_none() {
            sibling = Some(child);
        }
        previous = Some(child);
    });
    json.key("node");
    match sibling {
        Some(sibling) => write_child(main_thread, json, parent, sibling, NodeForm::Shallow),
        None => json.0.push_str("null"),
    }
    Ok(())
}

fn write_first_match(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    request: &Value,
    json: &mut Json,
) -> Result<(), RequestError> {
    let root = node_member(main_thread, document, request, "node")?;
    let selector = string_member(request, "selector")?;
    match query_selector(main_thread, root, &selector).map_err(|_| RequestError::InvalidSelector)? {
        Some(element) => write_node_and_ancestors(main_thread, json, element),
        None => json.member("node", ()),
    }
    Ok(())
}

/// Writes how many `nodes` there are, and the unique IDs of as many of them as `request` wants.
fn write_node_ids(main_thread: &mut MainThread<'_>, request: &Value, json: &mut Json, nodes: &[NodeRef]) {
    let maximum_count = index_member(request, "maximumCount").unwrap_or(nodes.len());
    json.member("count", nodes.len());
    let ids: Vec<i64> = nodes
        .iter()
        .take(maximum_count)
        .map(|&node| unique_id(main_thread, node))
        .collect();
    json.member("nodes", ids);
}

fn write_all_matches(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    request: &Value,
    json: &mut Json,
) -> Result<(), RequestError> {
    let root = node_member(main_thread, document, request, "node")?;
    let selector = string_member(request, "selector")?;
    with_rooted_nodes(main_thread, |main_thread, nodes| {
        with_query_selector_all(main_thread, root, &selector, |elements| {
            for &element in elements.as_slice() {
                nodes.push(element);
            }
        })
        .map_err(|_| RequestError::InvalidSelector)?;
        write_node_ids(main_thread, request, json, nodes.as_slice());
        Ok(())
    })
}

/// What a search of the DOM looks for: the elements that a selector matches, and the nodes with a text in what the tree
/// shows of them.
struct Search {
    /// The text as the user wrote it.
    selector: Utf16String,
    /// The text in ASCII lowercase.
    text: Utf16String,
}

impl Search {
    fn finds_text_in(&self, units: Utf16StringUnits<'_>) -> bool {
        let text = Utf16View::from(self.text.as_units());
        let units = Utf16View::from(units);
        if units.contains_ascii_uppercase() {
            let lowercase = Utf16String::from(units).to_ascii_lowercase();
            Utf16View::from(lowercase.as_units()).find(text).is_some()
        } else {
            units.find(text).is_some()
        }
    }

    fn finds(&self, main_thread: &mut MayRunScript<'_>, node: NodeRef) -> bool {
        match node.node_type() {
            NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE | NodeType::COMMENT_NODE => {
                self.finds_text_in(node.read(main_thread).data().units())
            }
            NodeType::ELEMENT_NODE => {
                let element = as_element(main_thread, node);
                self.finds_text_in(element.local_name().units())
                    || element.core().attributes().iter().any(|attribute| {
                        self.finds_text_in(attribute.name().as_string().units())
                            || self.finds_text_in(attribute.value().units())
                    })
                    // NB: Most of what one searches for is no selector, and then matches nothing as one.
                    || matches!(matches(main_thread, node, &self.selector), Ok(true))
            }
            _ => false,
        }
    }
}

/// Appends the nodes of the tree of `root` and of the trees inside it, in the order that DevTools shows them.
fn append_inspected_nodes(root: NodeRef, nodes: &mut RootedNodes<'_>) {
    for node in shadow_including_inclusive_descendants(root) {
        nodes.push(node);
        if let Some(content_document) = active_document_of_content_navigable(node) {
            append_inspected_nodes(content_document, nodes);
        }
    }
}

/// Whether `node` is below a container that shows a document in place of its children.
fn is_fallback_content(node: NodeRef) -> bool {
    node.ancestors()
        .any(|ancestor| active_document_of_content_navigable(ancestor).is_some())
}

fn write_search_results(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    request: &Value,
    json: &mut Json,
) -> Result<(), RequestError> {
    let text = request.get("text").and_then(Value::as_str);
    let text = Utf16String::from_utf8(text.ok_or(RequestError::InvalidRequest)?.trim());
    with_rooted_nodes(main_thread, |main_thread, found| {
        if !text.is_empty() {
            let search = Search {
                text: text.to_ascii_lowercase(),
                selector: text,
            };
            with_rooted_nodes(main_thread, |main_thread, nodes| {
                append_inspected_nodes(document, nodes);
                for index in 0..nodes.len() {
                    let node = nodes.get(index);
                    if search.finds(main_thread, node) && !is_fallback_content(node) && shown_node(node) == node {
                        found.push(node);
                    }
                }
            });
        }
        write_node_ids(main_thread, request, json, found.as_slice());
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_children_around_one_stay_within_the_list() {
        assert_eq!(first_child_index(10, 4, 0, Some(5)), 3);
        assert_eq!(first_child_index(10, 4, 0, Some(0)), 0);
        assert_eq!(first_child_index(10, 4, 0, Some(9)), 6);
        assert_eq!(first_child_index(3, 4, 0, Some(2)), 0);
        assert_eq!(first_child_index(10, 4, 8, None), 8);
        assert_eq!(first_child_index(10, 4, 12, None), 10);
    }
}
