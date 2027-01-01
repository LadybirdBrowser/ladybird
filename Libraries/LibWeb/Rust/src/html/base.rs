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
//! NB: Only the frozen base URL of the first base element with an href attribute of a document is ever read, so the
//!     document keeps it.

use std::rc::Rc;

use liburl_rust::RustUrl;
use liburl_rust::Url;

use super::presentational_hints::attribute;
use super::presentational_hints::attribute_in_no_namespace;
use crate::dom::document::respond_to_base_url_changes;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::dom::node_ref::RawNodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::domurl;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    /// Whether running Is base allowed for Document? on `base` and `document` returns "Blocked".
    /// https://w3c.github.io/webappsec-csp/#allow-base-for-document
    fn web_dom_document_base_is_blocked(document: RawNodeRef, base: &RustUrl) -> bool;
}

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

/// Updates the first base elements of the node document of `element`, a base element that changed.
fn first_base_elements_may_have_changed(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    element_with_changed_href: Option<NodeRef>,
) {
    let (with_href, with_target) = first_base_elements(main_thread, document);
    let core = document.document_core();
    core.set_first_base_element_with_target(with_target);

    // https://html.spec.whatwg.org/multipage/semantics.html#frozen-base-url
    // The frozen base URL must be immediately set for an element whenever any of the following situations occur:
    // - The base element becomes the first base element in tree order with an href content attribute in its Document.
    // - The base element is the first base element in tree order with an href content attribute in its Document, and
    //   its href content attribute is changed.
    let becomes_the_first = with_href != core.first_base_element_with_href();
    core.set_first_base_element_with_href(with_href);
    match with_href {
        Some(with_href) if becomes_the_first || element_with_changed_href == Some(with_href) => {
            let old_base_url = document.document_object().base_url();
            set_the_frozen_base_url(main_thread, with_href, &old_base_url);
        }
        Some(_) => {}
        None => core.frozen_base_url.set(None),
    }

    // NB: The href of an expect link is resolved against the document base URL, which this may have changed.
    crate::html::link::process_internal_resource_links(main_thread, document);
}

/// https://html.spec.whatwg.org/multipage/semantics.html#set-the-frozen-base-url
fn set_the_frozen_base_url(main_thread: &mut MayRunScript<'_>, element: NodeRef, old_base_url: &Url) {
    // 1. Let document be element's node document.
    let document = element.document();
    let document_object = document.document_object();
    let frozen_base_url = &document.document_core().frozen_base_url;

    // 2. Let urlRecord be the result of parsing the value of element's href content attribute with document's fallback
    //    base URL, and document's character encoding. (Thus, the base element isn't affected by itself.)
    let fallback_base_url = document_object.fallback_base_url();
    let url_record = element
        .read(main_thread)
        .as_element()
        .and_then(|element| attribute_in_no_namespace(element, ak::fly_string_raw!("href")))
        .and_then(|href| {
            domurl::parse(
                href.units(),
                Some(fallback_base_url.as_url_ref()),
                Some(document_object.encoding_or_default()),
            )
        });

    // 3. If any of the following are true:
    //    - urlRecord is failure;
    //    - urlRecord's scheme is "data" or "javascript"; or
    //    - running Is base allowed for Document? on urlRecord and document returns "Blocked",
    //    then set element's frozen base URL to document's fallback base URL and return.
    let url_record = url_record.filter(|url_record| {
        !matches!(url_record.scheme(), "data" | "javascript")
            // SAFETY: The document is live, and the URL lives for the call.
            && !unsafe { web_dom_document_base_is_blocked(document, &RustUrl::from_url(url_record)) }
    });
    let Some(url_record) = url_record else {
        frozen_base_url.set(Some(Rc::new(fallback_base_url)));
        return;
    };

    // 4. Set element's frozen base URL to urlRecord.
    frozen_base_url.set(Some(Rc::new(url_record)));

    // 5. Respond to base URL changes given document.
    let url = document.document_core().url.get();
    respond_to_base_url_changes(main_thread, document, &url, old_base_url);
}

/// The insertion steps of a base element.
pub(crate) fn insertion_steps(main_thread: &mut MayRunScript<'_>, inserted_node: NodeRef) {
    if is_in_a_document_tree(inserted_node) {
        first_base_elements_may_have_changed(main_thread, inserted_node.document(), None);
    }
}

/// What the insertion steps of a base element come to in a loaded page, whose document has its frozen base URL already.
pub(crate) fn insertion_steps_in_loaded_page(main_thread: &mut MayRunScript<'_>, inserted_node: NodeRef) {
    if !is_in_a_document_tree(inserted_node) {
        return;
    }
    let document = inserted_node.document();
    let (with_href, with_target) = first_base_elements(main_thread, document);
    let core = document.document_core();
    core.set_first_base_element_with_href(with_href);
    core.set_first_base_element_with_target(with_target);
}

fn first_base_elements_left_or_moved(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    first_base_elements_may_have_changed(main_thread, document, None);
}

/// The removing steps of a base element.
pub(crate) fn removing_steps(
    tree: &mut TreeChange<'_, '_>,
    removed_node: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    old_root: NodeRef,
) {
    if old_root.node_type() == NodeType::DOCUMENT_NODE {
        tree.owe(first_base_elements_left_or_moved, removed_node.document());
    }
}

/// The moving steps of a base element.
pub(crate) fn moving_steps(
    tree: &mut TreeChange<'_, '_>,
    moved_node: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    old_ancestor: NodeRef,
) {
    if is_in_a_document_tree(moved_node) || is_in_a_document_tree(old_ancestor) {
        tree.owe(first_base_elements_left_or_moved, moved_node.document());
    }
}

/// The attribute change steps of a base element.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    let is_href = name.namespace().is_none() && name.local_name().raw_identity() == ak::fly_string_raw!("href");
    let is_target = name.as_string().raw_identity() == ak::fly_string_raw!("target");
    if (is_href || is_target) && is_in_a_document_tree(element) {
        first_base_elements_may_have_changed(main_thread, element.document(), is_href.then_some(element));
    }
}
