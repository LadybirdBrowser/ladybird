/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The base element, https://html.spec.whatwg.org/multipage/semantics.html#the-base-element
//!
//! https://html.spec.whatwg.org/multipage/semantics.html#frozen-base-url
//! A base element that is the first base element with an href content attribute in a document tree has a frozen base
//! URL. The frozen base URL must be immediately set for an element whenever any of the following situations occur:
//! - The base element becomes the first base element in tree order with an href content attribute in its Document.
//! - The base element is the first base element in tree order with an href content attribute in its Document, and its
//!   href content attribute is changed.
//!
//! NB: Only the first base element with an href attribute of a document has a frozen base URL that anything reads,
//!     which C++ keeps on the document. The steps of base elements below tell the document which of its base elements
//!     are the first with an href attribute and the first with a target attribute, whenever either may have changed,
//!     and the document sets the frozen base URL as the situations above occur.

use super::presentational_hints::attribute;
use super::presentational_hints::attribute_in_no_namespace;
use crate::dom::hooks;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::stage::MainThread;

pub(crate) fn is_in_a_document_tree(node: NodeRef) -> bool {
    node.root().node_type() == NodeType::DOCUMENT_NODE
}

/// The first base element with an href attribute and the first base element with a target attribute, in tree order,
/// among the descendants of `document`.
// NB: The target attribute is found by its qualified name, as getting an element's target reads it.
fn first_base_elements(main_thread: &MainThread<'_>, document: NodeRef) -> (Option<NodeRef>, Option<NodeRef>) {
    let document = document.read(main_thread);
    let mut with_href = None;
    let mut with_target = None;
    let mut next = document.first_child();
    while let Some(node) = next {
        if node.class_id().is_a(NodeClassId::HTMLBaseElement) {
            let element = node.as_element().expect("a base element is an element");
            if with_href.is_none() && attribute_in_no_namespace(element, ak::fly_string_raw!("href")).is_some() {
                with_href = Some(node.into());
            }
            if with_target.is_none() && attribute(element, ak::fly_string_raw!("target")).is_some() {
                with_target = Some(node.into());
            }
            if with_href.is_some() && with_target.is_some() {
                break;
            }
        }
        next = node.next_in_subtree(document);
    }
    (with_href, with_target)
}

/// Tells the node document of `element`, a base element, which of its base elements are the first with an href
/// attribute and the first with a target attribute, which a change to `element` may have changed, as it may have
/// changed the href attribute of `element` where `href_changed` says so.
fn first_base_elements_may_have_changed(main_thread: &mut MainThread<'_>, element: NodeRef, href_changed: bool) {
    let document = element.document();
    let (with_href, with_target) = first_base_elements(main_thread, document);
    hooks::first_base_elements_changed(
        main_thread,
        document,
        with_href,
        with_target,
        href_changed && with_href == Some(element),
    );
    // NB: The href of an expect link is resolved against the document base URL, which this may have changed.
    crate::html::link::process_internal_resource_links(main_thread, document);
}

/// The insertion steps of a base element.
pub(crate) fn insertion_steps(main_thread: &mut MainThread<'_>, inserted_node: NodeRef) {
    if is_in_a_document_tree(inserted_node) {
        first_base_elements_may_have_changed(main_thread, inserted_node, false);
    }
}

/// The removing steps of a base element.
pub(crate) fn removing_steps(
    main_thread: &mut MainThread<'_>,
    removed_node: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    old_root: NodeRef,
) {
    if old_root.node_type() == NodeType::DOCUMENT_NODE {
        first_base_elements_may_have_changed(main_thread, removed_node, false);
    }
}

/// The moving steps of a base element.
pub(crate) fn moving_steps(
    main_thread: &mut MainThread<'_>,
    moved_node: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    old_ancestor: NodeRef,
) {
    if is_in_a_document_tree(moved_node) || is_in_a_document_tree(old_ancestor) {
        first_base_elements_may_have_changed(main_thread, moved_node, false);
    }
}

/// The attribute change steps of a base element.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    let is_href = name.namespace().is_none() && name.local_name().raw_identity() == ak::fly_string_raw!("href");
    let is_target = name.as_string().raw_identity() == ak::fly_string_raw!("target");
    if (is_href || is_target) && is_in_a_document_tree(element) {
        first_base_elements_may_have_changed(main_thread, element, is_href);
    }
}
