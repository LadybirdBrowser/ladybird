/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The edits of the DOM that DevTools makes with HTML, and those that take them back.

use ak::Utf16String;
use libjs_rust::api::Utf16View;
use libweb_rust::dom::bindings::{self as dom_bindings, ElementNamePart, OnMainThread, TreeLink};
use libweb_rust::dom::devtools_requests::{RequestError, requested_node_member, string_member};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::dom::node_directory::unique_id_of;
use serde_json::Value;

use super::element::is_html_element_of_html_document;
use super::inspector_edits::link;
use super::node::node_of;
use crate::bindings::dom_node::{DomNode, check_validity};
use crate::bindings::interface::{realm_of_node_document, with_temporary_execution_context};
use crate::bindings::{Exception, WebIdlResult};
use crate::css::css_rule::on_main_thread;
use crate::html::html_insertion::{
    FragmentFastPath, FragmentParserMode, InsertionOptions, create_body_element, create_body_element_with_registry_of,
    fragment_parsing_algorithm_steps,
};

/// The elements that the parser makes children of the html element, whether or not the HTML has their tags.
const CHILDREN_OF_ROOT: [&str; 3] = ["head", "body", "frameset"];

fn child_of_root_named(name: &str) -> Option<&'static str> {
    CHILDREN_OF_ROOT
        .into_iter()
        .find(|child| child.eq_ignore_ascii_case(name))
}

/// The name of the first start tag in `html`.
fn first_tag_name(html: &str) -> Option<&str> {
    let mut rest = html;
    loop {
        rest = &rest[rest.find('<')? + 1..];
        if let Some(comment) = rest.strip_prefix("!--") {
            rest = &comment[comment.find("-->")? + 3..];
        } else if rest.starts_with(|character: char| character.is_ascii_alphabetic()) {
            break;
        }
    }
    rest.split(|character: char| character.is_ascii_whitespace() || matches!(character, '/' | '>'))
        .next()
}

fn children_of(node: &DomNode, cx: impl OnMainThread) -> impl Iterator<Item = DomNode> {
    core::iter::successors(link(cx, node, TreeLink::FirstChild), move |child| {
        link(cx, child, TreeLink::NextSibling)
    })
}

fn is_a(node: &DomNode, cx: impl OnMainThread, class: NodeClassId) -> bool {
    dom_bindings::node_is_a(cx, node.cell(), class)
}

fn child_of_root(node: &DomNode, cx: impl OnMainThread) -> Option<&'static str> {
    if !is_a(node, cx, NodeClassId::Element) {
        return None;
    }
    let name = dom_bindings::element_name_part(cx, node.cell(), ElementNamePart::LocalName)?;
    child_of_root_named(&Utf16View::of_fly_string(&name).to_utf8())
}

/// The nodes that `html` stands for as children of `parent`, in a DocumentFragment. `replaced` is the child whose place
/// they take, if any.
fn parse_children(
    parent: &DomNode,
    cx: impl OnMainThread,
    html: &Utf16String,
    replaced: Option<&DomNode>,
) -> WebIdlResult<DomNode> {
    let mut context = *parent;
    let mut wanted_child_of_root = None;
    if is_a(parent, cx, NodeClassId::ShadowRoot) {
        context = create_body_element_with_registry_of(parent, Some(parent));
    } else if !is_a(parent, cx, NodeClassId::Element) {
        return Err(Exception::dom(
            "NoModificationAllowedError",
            "Cannot parse HTML for a parent that is no element",
        ));
    } else if is_html_element_of_html_document(parent, cx) {
        wanted_child_of_root = first_tag_name(&Utf16View::of_string(html).to_utf8())
            .and_then(child_of_root_named)
            .or_else(|| child_of_root(replaced?, cx));
        // In the html element everything else would end up in a new body.
        if wanted_child_of_root.is_none() {
            context = create_body_element(parent);
        }
    }

    let fragment = fragment_parsing_algorithm_steps(
        &context,
        cx,
        html,
        InsertionOptions::legacy(None, false),
        FragmentParserMode::Legacy,
        FragmentFastPath::Allow,
    )?;

    // The parser makes a head for a body, and a body for a head, which would be the second ones of the document.
    if let Some(wanted_child_of_root) = wanted_child_of_root {
        let is_made_up = |child: &DomNode| {
            child_of_root(child, cx).is_some_and(|name| name != wanted_child_of_root)
                && !dom_bindings::has_attributes(cx, child.cell())
                && !dom_bindings::has_child_nodes(cx, child.cell())
        };
        let mut child = link(cx, &fragment, TreeLink::FirstChild);
        while let Some(current) = child {
            child = link(cx, &current, TreeLink::NextSibling);
            if is_made_up(&current) {
                dom_bindings::remove_from_parent(cx, current.cell());
            }
        }
    }
    Ok(fragment)
}

/// Inserts new children into the node that the member "parent" of `request` names: those of the HTML "html", or one with
/// the data "text" or "comment". They come before "sibling" or at the end, or take the place of "replaced". Gives their
/// unique IDs.
pub(crate) fn insert_nodes(document: &NodeCell, request: &Value) -> Result<Vec<i64>, RequestError> {
    let cx = on_main_thread();
    let node_named = |name: &str| match request.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(_) => requested_node_member(cx, document, request, name).map(|node| Some(node_of(node))),
    };
    let parent = node_named("parent")?.ok_or(RequestError::InvalidRequest)?;
    let (sibling, replaced) = (node_named("sibling")?, node_named("replaced")?);
    let is_child = |node: &DomNode| link(cx, node, TreeLink::Parent) == Some(parent);
    if !sibling.iter().chain(&replaced).all(is_child) {
        return Err(RequestError::NoSuchNode);
    }

    let (new_node, nodes) = if request.get("text").is_some() {
        let text = node_of(dom_bindings::create_text_node(
            cx,
            document,
            string_member(request, "text")?,
        ));
        (text, vec![unique_id_of(cx, text.cell())])
    } else if request.get("comment").is_some() {
        let comment = node_of(dom_bindings::create_comment(
            cx,
            document,
            string_member(request, "comment")?,
        ));
        (comment, vec![unique_id_of(cx, comment.cell())])
    } else {
        let html = string_member(request, "html")?;
        let fragment =
            parse_children(&parent, cx, &html, replaced.as_ref()).map_err(|_| RequestError::InvalidRequest)?;
        let nodes = children_of(&fragment, cx)
            .map(|child| unique_id_of(cx, child.cell()))
            .collect();
        (fragment, nodes)
    };
    // NB: As for the edits in inspector_edits.rs, no microtask runs while a node is being removed.
    let realm = realm_of_node_document(parent.cell());
    let validity = with_temporary_execution_context(realm, || match replaced {
        Some(replaced) => dom_bindings::replace_child(cx, parent.cell(), new_node.cell(), replaced.cell()),
        None => dom_bindings::pre_insert(
            cx,
            parent.cell(),
            new_node.cell(),
            sibling.as_ref().map(|sibling| sibling.cell()),
        ),
    });
    check_validity(validity).map_err(|_| RequestError::InvalidRequest)?;
    Ok(nodes)
}

/// Puts the nodes that the HTML stands for in the place of the element, as its outerHTML setter does but for what the
/// parser makes up. HTML that is not well-formed is an error in an XML document.
pub(super) fn replace_with_html(element: &DomNode, cx: impl OnMainThread, html: &Utf16String) -> WebIdlResult<()> {
    let Some(parent) = link(cx, element, TreeLink::Parent) else {
        return Ok(());
    };
    let fragment = parse_children(&parent, cx, html, Some(element))?;
    check_validity(dom_bindings::replace_child(
        cx,
        parent.cell(),
        fragment.cell(),
        element.cell(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_tag_names() {
        assert_eq!(first_tag_name("<body class=a>"), Some("body"));
        assert_eq!(first_tag_name(" <!-- c --><BODY>"), Some("BODY"));
        assert_eq!(first_tag_name("<!-- <head> --><body>"), Some("body"));
        assert_eq!(first_tag_name("<!-- <head>"), None);
        assert_eq!(first_tag_name("a < b <br/>"), Some("br"));
        assert_eq!(first_tag_name("</p>\u{e4}<"), None);
        assert_eq!(first_tag_name(""), None);
    }
}
