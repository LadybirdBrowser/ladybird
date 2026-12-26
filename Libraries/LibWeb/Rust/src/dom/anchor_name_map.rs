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

use core::cell::OnceCell;
use core::cell::RefCell;
use std::collections::HashMap;

use libgc_api::Trace;
use libgc_api::member::remember;

use super::element::as_element;
use super::entry_node::EntryNode;
use super::entry_node::LentNode;
use super::node_core::NodeMember;
use super::node_ref::NodeRef;
use super::queries::is_before;
use super::strings::FlyStringField;
use crate::css::style::scope_sheets::layout_node_arena_host;
use crate::css::style::tree::StyleNodeID;
use crate::layout::layout_changes::{AnchorChange, set_anchor_name_elements};
use crate::stage::MainThread;

/// The elements each anchor name is registered on, in tree order, where any was ever registered.
#[derive(Default)]
#[repr(transparent)]
pub struct AnchorNameMapField(OnceCell<Box<RefCell<AnchorNameMap>>>);

type AnchorNameMap = HashMap<ak::Utf16FlyString, Vec<NodeMember>>;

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
        for elements in unsafe { map.try_borrow_unguarded() }
            .into_iter()
            .flat_map(HashMap::values)
        {
            elements.iter().for_each(|element| element.trace(visitor));
        }
    }
}

/// The anchor names of the tree scope that `element` is in as an element of the tree whose root is `tree_root`.
/// FIXME: The tree root should be determined by the stylesheet origin, not the element's position in the tree.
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
    let append = {
        let mut names = anchor_names_of(&element, &tree_root).borrow_mut();
        let elements = names.entry(name.clone()).or_default();
        let pointer = element.pointer();
        let precedes = |existing: &NodeMember| {
            // SAFETY: The document or shadow root keeps the elements alive.
            let existing = unsafe { NodeRef::from_member(existing) };
            existing.is_some_and(|existing| is_before(existing, element))
        };
        let index = if elements.last().is_none_or(precedes) {
            elements.len()
        } else {
            let index = elements.partition_point(precedes);
            if elements
                .get(index)
                .is_some_and(|existing| existing.get() == Some(pointer))
            {
                return;
            }
            index
        };
        elements.insert(index, NodeMember::new(pointer));
        index + 1 == elements.len()
    };
    // SAFETY: The field is in a live cell of the heap of this thread.
    unsafe { remember(anchor_names_field_of(&element, &tree_root)) };
    publish(element, tree_root, &name, append.then_some(AnchorChange::Append));
}

fn unregister(element: NodeRef, tree_root: NodeRef, name: &ak::Utf16FlyString) {
    {
        let mut names = anchor_names_of(&element, &tree_root).borrow_mut();
        let Some(elements) = names.get_mut(name) else {
            return;
        };
        let pointer = element.pointer();
        if elements.first().is_some_and(|first| first.get() == Some(pointer)) {
            elements.remove(0);
        } else if elements.last().is_some_and(|last| last.get() == Some(pointer)) {
            elements.pop();
        } else if let Some(index) = elements.iter().position(|existing| existing.get() == Some(pointer)) {
            elements.remove(index);
        } else {
            return;
        }
        if elements.is_empty() {
            names.remove(name);
        }
    }
    publish(element, tree_root, name, Some(AnchorChange::Remove));
}

/// Publishes the elements that `name` is registered on to the layout node arena.
fn publish(
    element: NodeRef,
    tree_root: NodeRef,
    name: &ak::Utf16FlyString,
    edit: Option<fn(StyleNodeID) -> AnchorChange>,
) {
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
    let elements = names.get(name);
    // NB: Nothing was published to a document without an arena, so there is nothing to withdraw. A name to publish
    //     creates it: a document that registers a name is one that lays out.
    let Some(host) = layout_node_arena_host(element.document(), elements.is_some()) else {
        return;
    };
    if let Some(edit) = edit
        && let Some(id) = element.style_node_id()
    {
        set_anchor_name_elements(host, scope_host, name.raw_identity(), edit(id));
        return;
    }
    let style_nodes = elements
        .into_iter()
        .flatten()
        // SAFETY: The document or shadow root keeps the elements alive.
        .filter_map(|element| unsafe { NodeRef::from_member(element) })
        .filter_map(NodeRef::style_node_id);
    set_anchor_name_elements(
        host,
        scope_host,
        name.raw_identity(),
        AnchorChange::Replace(style_nodes.collect()),
    );
}

/// Registers the anchor names of `element` after a move, which withdrew them before the element left its old position.
pub(super) fn register_after_move(main_thread: &MainThread<'_>, element: NodeRef) {
    let Some(style) = as_element(main_thread, element).installed_style() else {
        return;
    };
    let names: Vec<_> = style
        .computed_values()
        .anchor()
        .anchor_names
        .raws()
        .iter()
        // SAFETY: The style of the element keeps its names alive.
        .map(|&name| unsafe { ak::Utf16FlyString::from_raw_borrowed(name) })
        .collect();
    if names.is_empty() {
        return;
    }
    let tree_root = element.root();
    for name in names {
        register(element, tree_root, name);
    }
}

/// Registers each of `names` on `element`, an element of the tree whose root is `tree_root`.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_register_anchor_names(
    element: EntryNode<'_>,
    tree_root: &LentNode,
    names: ak::Span<'_, FlyStringField>,
) {
    let (main_thread, element) = element.enter();
    let tree_root = tree_root.hold(&main_thread);
    for name in names.as_slice() {
        register(element, tree_root, name.to_fly_string());
    }
}

/// Unregisters each of `names` from `element`, an element of the tree whose root is or was `tree_root`.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_unregister_anchor_names(
    element: EntryNode<'_>,
    tree_root: &LentNode,
    names: ak::Span<'_, FlyStringField>,
) {
    let (main_thread, element) = element.enter();
    let tree_root = tree_root.hold(&main_thread);
    for name in names.as_slice() {
        unregister(element, tree_root, &name.to_fly_string());
    }
}
