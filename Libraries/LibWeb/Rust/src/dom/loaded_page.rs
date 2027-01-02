/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Putting the trees of a page together again that is loaded from a file, without anything happening to the page that
//! happened before it was saved.
//!
//! The loader makes each node on its own and gives an element its attributes with append_attributes(). It appends the
//! nodes to each other with append_child(), all but the children of the root of each tree, which insert_children() then
//! has join the root with their subtrees. Only that works out what follows from where the nodes are, such as IDs, names,
//! styles and boxes. Each of these answers false where no page can be like that, and the loader has to give up.

use ak::Utf16FlyString;
use ak::Utf16String;
use libsnapshot_rust::Snapshot;
use liburl_rust::Url;
use std::rc::Rc;

use super::attributes::ParserAttribute;
use super::attributes::append_an_attribute_to_new_element;
use super::attributes::append_initial_attributes;
use super::attributes::release_qualified_name;
use super::attributes::shared_element_data;
use super::bindings::may_run_script_and_node;
use super::bindings::node;
use super::document::body_element_may_have_changed;
use super::element::is_custom;
use super::element_core::ELEMENT_STATE_STYLE_ATTRIBUTE_AWAITS_CONTENT_SECURITY_POLICY_CHECK;
use super::element_steps::is_supported_in_loaded_page;
use super::event_handlers::is_event_handler_content_attribute;
use super::insert::insert_children_of_loaded_page;
use super::links;
use super::node::NodeCell;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use super::pre_insert::ChildrenToExclude;
use super::pre_insert::PreInsertValidity;
use super::pre_insert::ensure_pre_insert_validity_of;
use super::qualified_name;
use crate::html::body::body_element;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::OnMainThread;

#[derive(Clone, Debug, PartialEq, Eq, Snapshot)]
pub struct SavedAttribute {
    #[snapshot("namespace")]
    pub namespace: Option<Utf16FlyString>,
    #[snapshot("prefix")]
    pub prefix: Option<Utf16FlyString>,
    #[snapshot("local name")]
    pub local_name: Utf16FlyString,
    #[snapshot("value")]
    pub value: Utf16String,
}

impl SavedAttribute {
    /// NB: The steps of a body element take such an attribute for one in any namespace.
    fn is_named_as_event_handler_content_attribute(&self) -> bool {
        is_event_handler_content_attribute(&self.local_name)
    }

    fn with_interned_name(&self, main_thread: &mut MainThread<'_>) -> ParserAttribute {
        let raw = |string: &Option<Utf16FlyString>| string.as_ref().map_or(0, Utf16FlyString::raw_identity);
        // SAFETY: The strings are live for the call.
        let name = unsafe {
            qualified_name::ensure(
                main_thread,
                self.local_name.raw_identity(),
                raw(&self.prefix),
                raw(&self.namespace),
            )
        };
        ParserAttribute {
            name,
            value: self.value.clone(),
        }
    }
}

/// Whether a loaded page can have `element`, as far as the steps go that its class has for joining a tree. A page with an
/// element that it cannot have must not be saved.
pub fn can_have_element(cx: impl OnMainThread, element: &NodeCell) -> bool {
    can_have_node(node(cx, element))
}

fn can_have_node(node: NodeRef) -> bool {
    // FIXME: Support the shadow trees of pages. Joining one signals slot changes, which the page has seen already.
    // NB: The shadow tree of an element that the user agent made is made again as the element joins its tree.
    let has_shadow_tree_of_page = node
        .shadow_root()
        .is_some_and(|shadow_root| !shadow_root.is_user_agent_internal_shadow_root());
    !node.is_shadow_root() && !has_shadow_tree_of_page && is_supported_in_loaded_page(node.class_id())
}

/// Gives `element`, which is new and not custom yet, its attributes. Those that are event handler content attributes set
/// no event handler: script can have set others since, so the file has the event handlers of the element.
#[must_use]
pub fn append_attributes(cx: impl OnMainThread, element: &NodeCell, attributes: &[SavedAttribute]) -> bool {
    let (mut main_thread, element) = may_run_script_and_node(cx, element);
    let main_thread = &mut main_thread;
    let Some(core) = element.element_core() else {
        return false;
    };
    let is_new = element.parent().is_none()
        && element.first_child().is_none()
        && element.style_node_id().is_none()
        && !is_custom(element)
        && core.attributes().is_empty();
    if !is_new || !can_have_node(element) {
        return false;
    }
    if attributes.is_empty() {
        return true;
    }

    let with_interned_names: Vec<_> = attributes
        .iter()
        .map(|attribute| attribute.with_interned_name(main_thread))
        .collect();
    // NB: Script of the page can have had the NamedNodeMap of the element, which the loader has made by now.
    let has_attribute_map = core.data().has_allocation();
    if has_attribute_map
        || attributes
            .iter()
            .any(SavedAttribute::is_named_as_event_handler_content_attribute)
    {
        for (saved, attribute) in attributes.iter().zip(&with_interned_names) {
            let skip_change_steps = saved.is_named_as_event_handler_content_attribute();
            append_an_attribute_to_new_element(main_thread, element, attribute, skip_change_steps);
        }
    } else {
        let shared = shared_element_data(element.document());
        // SAFETY: The element is new, as checked above, and the names are held for the call. The steps of a class whose
        //         elements a loaded page can have run no script for an element that is in no document.
        unsafe { append_initial_attributes(main_thread, element, &with_interned_names, &shared.lists, None) };
    }
    for attribute in with_interned_names {
        release_qualified_name(main_thread, attribute.name);
    }
    true
}

/// Says whether the style attribute of `element`, which has its attributes and is in no document yet, still awaits the
/// check by a Content Security Policy. It does not if the element was in the document before, for one.
pub fn set_style_attribute_awaits_check(cx: impl OnMainThread, element: &NodeCell, awaits_check: bool) {
    let element = node(cx, element);
    let core = element.element_core().expect("only an element has a style attribute");
    core.set_state_flag(
        ELEMENT_STATE_STYLE_ATTRIBUTE_AWAITS_CONTENT_SECURITY_POLICY_CHECK,
        awaits_check,
    );
}

/// Gives `document`, which has no nodes yet, the frozen base URL of its first base element with an href attribute. It
/// does not follow from the attribute, as the URL of the document can have changed since, and a policy can have blocked
/// the one that the attribute has. insert_children() answers false for a document that has one of the two alone.
/// https://html.spec.whatwg.org/multipage/semantics.html#frozen-base-url
#[must_use]
pub fn set_frozen_base_url(cx: impl OnMainThread, document: &NodeCell, url: Url) -> bool {
    let document = node(cx, document);
    let is_new = document.node_type() == NodeType::DOCUMENT_NODE && document.first_child().is_none();
    if is_new {
        document.document_core().frozen_base_url.set(Some(Rc::new(url)));
    }
    is_new
}

/// Appends `child`, which has no children yet, to `parent`, an element that is in no document yet.
#[must_use]
pub fn append_child(cx: impl OnMainThread, parent: &NodeCell, child: &NodeCell) -> bool {
    let (mut main_thread, parent) = may_run_script_and_node(cx, parent);
    link_new_child(&mut main_thread, parent, node(cx, child))
}

fn link_new_child(main_thread: &mut MayRunScript<'_>, parent: NodeRef, child: NodeRef) -> bool {
    let can_append = parent.is_element()
        && !parent.is_connected()
        && child.first_child().is_none()
        && can_join(main_thread, parent, child);
    if can_append {
        main_thread.change_tree(|tree| links::insert_child(tree, parent, child, None));
    }
    can_append
}

/// Inserts `children`, the roots of complete subtrees, into `root`, a node without a parent that has no children yet. The
/// caller roots all of these.
#[must_use]
pub fn insert_children(cx: impl OnMainThread, root: &NodeCell, children: &[NodeRef]) -> bool {
    let (mut main_thread, root) = may_run_script_and_node(cx, root);
    let main_thread = &mut main_thread;
    let can_insert = root.parent().is_none()
        && root.first_child().is_none()
        && can_have_node(root)
        && children
            .iter()
            .all(|&child| can_join(main_thread, root, child) && child.inclusive_descendants().all(can_have_node));
    if !can_insert || !insert_children_of_loaded_page(main_thread, root, children) {
        return false;
    }
    if root.node_type() != NodeType::DOCUMENT_NODE {
        return true;
    }
    // NB: The children changed steps of the html element do this in other pages.
    body_element_may_have_changed(main_thread, root, body_element(root).is_some());
    let core = root.document_core();
    core.first_base_element_with_href().is_some() == core.frozen_base_url.get().is_some()
}

fn can_join(main_thread: &MainThread<'_>, parent: NodeRef, child: NodeRef) -> bool {
    child.parent().is_none()
        && child.node_type() != NodeType::DOCUMENT_FRAGMENT_NODE
        && child.document() == parent.document()
        && ensure_pre_insert_validity_of(main_thread, child, parent, None, ChildrenToExclude::Nothing)
            == PreInsertValidity::Valid
}
