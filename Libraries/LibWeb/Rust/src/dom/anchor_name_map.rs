/*
 * Copyright (c) 2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The elements of a tree scope by the anchor names registered on them, which a document keeps for its document tree
//! and a shadow root for its shadow tree.
//! https://drafts.csswg.org/css-anchor-position-1/#typedef-anchor-name
//!
//! The elements a name is registered on are published to the layout node arena as they change, because an anchor query
//! happens during layout. The arena names a scope by the shadow host of its root, or by nothing for the document tree.
//!
//! An anchor name is in the tree scope of the style sheet that declares it, which need not be that of the element, see
//! [`super::tree_scoped_names`].

use core::cell::OnceCell;
use core::cell::RefCell;
use std::collections::HashMap;

use libgc_api::Trace;
use libgc_api::member::remember;

use super::element::as_element;
use super::node_core::NodeMember;
use super::node_ref::NodeRef;
use super::tree_scoped_names::{is_before_in_shadow_including_tree_order, root_of_declaring_tree};
use crate::css::computed_value_types::AnchorValues;
use crate::css::computed_value_views::ComputedValuesView;
use crate::css::property_metadata::property_id;
use crate::css::style::sheet_input::host_if_made;
use crate::css::style::tree::StyleNodeID;
use crate::layout::AnchorTreeScopes;
use crate::layout::layout_changes::{set_anchor_name_elements, set_anchor_tree_scopes};
use crate::render_state::BegunRead;
use crate::stage::MainThread;

/// The elements each anchor name is registered on, in tree order, where any was ever registered.
#[derive(Default)]
#[repr(transparent)]
pub struct AnchorNameMapField(OnceCell<Box<RefCell<AnchorNameMap>>>);

#[derive(Default)]
struct AnchorNameMap {
    elements_by_name: HashMap<ak::Utf16FlyString, Vec<NodeMember>>,
    /// The shadow roots of the tree scopes that elements are registered in, by the compressed addresses of the elements,
    /// which only the map of a document knows. An element that is not here is registered in the document's.
    shadow_roots_of_registered_elements: HashMap<u32, NodeMember>,
}

const _: () = assert!(size_of::<AnchorNameMapField>() == 8);

impl AnchorNameMapField {
    pub(super) const fn empty() -> Self {
        Self(OnceCell::new())
    }
}

// SAFETY: Visits the elements in place, in memory that the document or shadow root owns, which only this module
//         changes while it lives, never a finalizer or sweep callback.
unsafe impl Trace for AnchorNameMapField {
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        let Some(map) = self.0.get() else {
            return;
        };
        // SAFETY: Tracing runs while the main thread, which alone changes the map, is stopped.
        let Ok(map) = (unsafe { map.try_borrow_unguarded() }) else {
            return;
        };
        for elements in map.elements_by_name.values() {
            elements.iter().for_each(|element| element.trace(visitor));
        }
        for shadow_root in map.shadow_roots_of_registered_elements.values() {
            shadow_root.trace(visitor);
        }
    }
}

/// The anchor names of the tree scope of the tree whose root is `tree_root`, in the document of `element`.
fn anchor_names_field_of<'a>(element: &'a NodeRef, tree_root: &'a NodeRef) -> &'a AnchorNameMapField {
    match tree_root.shadow_root_core() {
        Some(shadow_root) => shadow_root.anchor_names(),
        None => element.document_core().anchor_names(),
    }
}

fn anchor_names_of<'a>(element: &'a NodeRef, tree_root: &'a NodeRef) -> &'a RefCell<AnchorNameMap> {
    anchor_names_field_of(element, tree_root)
        .0
        .get_or_init(Default::default)
}

fn register(element: NodeRef, tree_root: NodeRef, name: ak::Utf16FlyString) {
    {
        let mut names = anchor_names_of(&element, &tree_root).borrow_mut();
        let elements = names.elements_by_name.entry(name.clone()).or_default();
        let pointer = element.pointer();
        if elements.iter().any(|existing| existing.get() == Some(pointer)) {
            return;
        }
        // NB: Kept in tree order, so that the last element is always the last in tree order.
        let index = elements
            .iter()
            .position(|existing| {
                // SAFETY: The document or shadow root keeps the elements alive.
                let existing = unsafe { NodeRef::from_member(existing) };
                existing.is_some_and(|existing| is_before_in_shadow_including_tree_order(element, existing))
            })
            .unwrap_or(elements.len());
        elements.insert(index, NodeMember::new(pointer));
    }
    // SAFETY: The field is in a live cell of the heap of this thread.
    unsafe { remember(anchor_names_field_of(&element, &tree_root)) };
    publish(element, tree_root, &name);
}

/// Registers `names` on `element` in the tree scope of the tree whose root is `tree_root`.
fn register_in(element: NodeRef, tree_root: NodeRef, names: Vec<ak::Utf16FlyString>) {
    if tree_root.is_shadow_root() {
        let document = element.document();
        anchor_names_of(&element, &document)
            .borrow_mut()
            .shadow_roots_of_registered_elements
            .insert(element.pointer().compressed(), NodeMember::new(tree_root.pointer()));
        // SAFETY: The field is in a live cell of the heap of this thread.
        unsafe { remember(anchor_names_field_of(&element, &document)) };
    }
    for name in names {
        register(element, tree_root, name);
    }
}

/// Unregisters `names`, which are all those of `element`, from the tree scope that they are registered in.
pub(super) fn unregister(element: NodeRef, names: &[ak::Utf16FlyString]) {
    if names.is_empty() {
        return;
    }
    let document = element.document();
    let shadow_root = anchor_names_of(&element, &document)
        .borrow_mut()
        .shadow_roots_of_registered_elements
        .remove(&element.pointer().compressed());
    // SAFETY: The document kept the shadow root alive until now.
    let root = shadow_root
        .and_then(|shadow_root| unsafe { NodeRef::from_member(&shadow_root) })
        .unwrap_or(document);
    for name in names {
        {
            let mut names = anchor_names_of(&element, &root).borrow_mut();
            let Some(elements) = names.elements_by_name.get_mut(name) else {
                continue;
            };
            let count = elements.len();
            elements.retain(|existing| existing.get() != Some(element.pointer()));
            if elements.len() == count {
                continue;
            }
            if elements.is_empty() {
                names.elements_by_name.remove(name);
            }
        }
        publish(element, root, name);
    }
}

/// Registers the anchor names that the style of `element` has, and answers whether it has any.
pub(super) fn register_names_of(main_thread: &MainThread<'_>, read: Option<&BegunRead>, element: NodeRef) -> bool {
    let names = anchor_names_of_installed_style(main_thread, element);
    if names.is_empty() {
        return false;
    }
    let root = root_of_declaring_tree(main_thread, read, element, property_id::ANCHOR_NAME);
    register_in(element, root, names);
    true
}

/// Whether `values` declare or reference anchor names.
pub(crate) fn holds_anchor_names(values: &AnchorValues) -> bool {
    !values.anchor_names.as_slice().is_empty() || holds_anchor_scope(values) || references_anchor_by_name(values)
}

fn holds_anchor_scope(values: &AnchorValues) -> bool {
    values.anchor_scope_all || !values.anchor_scope_names.raws().is_empty()
}

fn references_anchor_by_name(values: &AnchorValues) -> bool {
    values.position_anchor_type == 3
}

/// Publishes the tree scopes that the anchor-scope and position-anchor of `element` were declared in to the layout node
/// arena, where they are not the one that the element is in.
pub(super) fn publish_tree_scopes(main_thread: &MainThread<'_>, read: Option<&BegunRead>, element: NodeRef) {
    let (Some(host), Some(style_node)) = (host_if_made(element.document()), element.style_node_id()) else {
        return;
    };
    let own_root = element.root();
    let scope_host_of = |property: u16| -> Option<Option<StyleNodeID>> {
        let root = root_of_declaring_tree(main_thread, read, element, property);
        (root != own_root).then(|| root.host().and_then(NodeRef::style_node_id))
    };
    let style = as_element(main_thread, element).installed_style();
    let values = style.as_ref().map(|style| style.computed_values().anchor());
    let scopes = AnchorTreeScopes {
        anchor_scope: values
            .filter(|values| holds_anchor_scope(values))
            .and_then(|_| scope_host_of(property_id::ANCHOR_SCOPE)),
        position_anchor: values
            .filter(|values| references_anchor_by_name(values))
            .and_then(|_| scope_host_of(property_id::POSITION_ANCHOR)),
    };
    set_anchor_tree_scopes(host, style_node, scopes);
}

/// Publishes the elements that `name` is registered on to the layout node arena.
fn publish(element: NodeRef, tree_root: NodeRef, name: &ak::Utf16FlyString) {
    let scope_host = if tree_root.is_shadow_root() {
        // NB: A shadow host whose identity is already retired has left the tree with its shadow root, and the arena
        //     forgot the scope with the identity. Naming it anyway would name the document tree.
        let Some(scope_host) = tree_root.host().and_then(NodeRef::style_node_id) else {
            return;
        };
        Some(scope_host)
    } else {
        None
    };

    let names = anchor_names_of(&element, &tree_root).borrow();
    let elements = names.elements_by_name.get(name);
    // NB: The names come from the style of elements, so nothing was published to a document without render state.
    let Some(host) = host_if_made(element.document()) else {
        return;
    };
    let style_nodes = elements
        .into_iter()
        .flatten()
        // SAFETY: The document or shadow root keeps the elements alive.
        .filter_map(|element| unsafe { NodeRef::from_member(element) })
        .filter_map(NodeRef::style_node_id);
    set_anchor_name_elements(host, scope_host, name.raw_identity(), style_nodes);
}

pub(super) fn anchor_names(style: ComputedValuesView<'_>) -> Vec<ak::Utf16FlyString> {
    style
        .anchor()
        .anchor_names
        .raws()
        .iter()
        // SAFETY: The style keeps its names alive.
        .map(|&name| unsafe { ak::Utf16FlyString::from_raw_borrowed(name) })
        .collect()
}

pub(super) fn anchor_names_of_installed_style(
    main_thread: &MainThread<'_>,
    element: NodeRef,
) -> Vec<ak::Utf16FlyString> {
    as_element(main_thread, element)
        .installed_style()
        .map_or_else(Vec::new, |style| anchor_names(style.computed_values()))
}

/// Answers whether the style of `element` has any anchor names.
pub(super) fn unregister_names_of(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    let names = anchor_names_of_installed_style(main_thread, element);
    unregister(element, &names);
    !names.is_empty()
}

/// The elements with a name are kept in tree order, which a move of `moved_root`, an inclusive ancestor of `element` that
/// was in the tree whose root is `old_root`, changes.
pub(super) fn register_again_after_move(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    moved_root: NodeRef,
    old_root: NodeRef,
) {
    let names = anchor_names_of_installed_style(main_thread, element);
    if names.is_empty() {
        return;
    }
    unregister(element, &names);
    let tree_root = element.root();
    let moved_into_another_tree = tree_root != old_root && tree_root == moved_root.root();
    if !moved_into_another_tree {
        register_names_of(main_thread, None, element);
        return;
    }
    // NB: The style of an element that comes into another tree scope is not up to date with the style sheets there. Until
    //     its names change, they are in the tree scope of the element.
    register_in(element, tree_root, names);
    if let (Some(host), Some(style_node)) = (host_if_made(element.document()), element.style_node_id()) {
        set_anchor_tree_scopes(host, style_node, AnchorTreeScopes::default());
    }
}
