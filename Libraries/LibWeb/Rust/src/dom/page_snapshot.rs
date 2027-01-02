/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The DOM as the file of a saved page has it, see crate::snapshot of the bindings.

pub mod saved_document;
pub mod saved_link_element;
pub mod saved_listeners;
pub mod saved_node;
pub mod saved_script_element;
pub mod saved_style_element;

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libsnapshot_rust::field::AtRest;
use libsnapshot_rust::{SnapshotInParts, Writer};

use super::node_class::NodeClassId;
use super::node_core::{ElementMember, NodeMember, OptionalSharedField, ShadowRootMember};
use super::node_objects::node_objects;
use super::node_ref::NodeRef;
use super::prefix::{
    CharacterDataPrefix, DocumentFragmentPrefix, DocumentPrefix, ElementPrefix, HTMLElementPrefix, NodePrefix,
    prefix_of,
};
use super::slots::NodeListField;
use super::strings::{OptionalStringField, StringField};
use super::trace::{ForeignCellMember, InterfaceObjectMember, WrappableMember};
use super::weak_cells::WeakCoreListField;

/// The node that the cell is, if it is one. `foreign_type` is what its block says about the type of its cells.
///
/// # Safety
///
/// The cell must be live.
pub unsafe fn node_of_cell(cell: NonNull<c_void>, foreign_type: *const c_void) -> Option<NodeRef> {
    let is_node = node_objects().is_type_of_nodes(foreign_type);
    // SAFETY: The caller has a live cell, and only nodes have such a type.
    is_node.then(|| unsafe { NodeRef::from_cell_unchecked(cell.cast()) })
}

/// Whether the user agent made `node` for the shadow tree of an element, as it makes the bar of a meter element.
pub fn is_in_shadow_tree_of_user_agent(node: NodeRef) -> bool {
    node.root().is_user_agent_internal_shadow_root()
}

/// Refuses the page for what the fields of such a node say that no file has.
pub fn refuse_what_user_agent_does_not_make_again(node: NodeRef, writer: &mut Writer<'_>) {
    if !node.is_shadow_root() {
        refuse_what_files_lack_of_prefix(node, writer);
    }
}

/// Refuses the page for everything about the node that no file has. This is the only way to write a node, so that no part
/// of one is forgotten: each field of the prefix of its class says what becomes of it.
pub fn refuse_what_files_lack_of_node(node: NodeRef, writer: &mut Writer<'_>) {
    refuse_what_files_lack_of_prefix(node, writer);
    if node.is_element() {
        // SAFETY: Nodes are only written on the main thread.
        unsafe { saved_node::refuse_elements_that_files_lack(node, writer) };
    }
}

fn refuse_what_files_lack_of_prefix(node: NodeRef, writer: &mut Writer<'_>) {
    let class = node.class_id();
    // SAFETY: Each class of nodes starts with its prefix, and nothing changes the node meanwhile.
    unsafe {
        if node.is_document() {
            prefix_of::<DocumentPrefix, _>(node.cell()).refuse_what_files_lack(writer);
        } else if class.is_a(NodeClassId::HTMLElement) {
            prefix_of::<HTMLElementPrefix, _>(node.cell()).refuse_what_files_lack(writer);
        } else if class.is_a(NodeClassId::Element) {
            prefix_of::<ElementPrefix, _>(node.cell()).refuse_what_files_lack(writer);
        } else if class.is_a(NodeClassId::CharacterData) {
            prefix_of::<CharacterDataPrefix, _>(node.cell()).refuse_what_files_lack(writer);
        } else if class.is_a(NodeClassId::DocumentFragment) {
            prefix_of::<DocumentFragmentPrefix, _>(node.cell()).refuse_what_files_lack(writer);
        } else {
            prefix_of::<NodePrefix, _>(node.cell()).refuse_what_files_lack(writer);
        }
    }
}

/// Whether a cell that can only give away what it holds holds nothing.
pub(crate) fn is_none<T>(cell: &Cell<Option<T>>) -> bool {
    let value = cell.take();
    let is_none = value.is_none();
    cell.set(value);
    is_none
}

macro_rules! at_rest_without_value {
    ($($type:ty),* $(,)?) => {
        $(impl AtRest for $type {
            fn is_at_rest(&self) -> bool {
                self.get().is_none()
            }
        })*
    };
}

at_rest_without_value! {
    ElementMember,
    ForeignCellMember,
    InterfaceObjectMember,
    NodeMember,
    OptionalStringField,
    ShadowRootMember,
    WrappableMember,
}

impl<T> AtRest for OptionalSharedField<T> {
    fn is_at_rest(&self) -> bool {
        self.get().is_none()
    }
}

impl AtRest for StringField {
    fn is_at_rest(&self) -> bool {
        self.is_empty()
    }
}

impl AtRest for NodeListField {
    fn is_at_rest(&self) -> bool {
        self.is_empty()
    }
}

impl AtRest for WeakCoreListField {
    fn is_at_rest(&self) -> bool {
        self.is_empty()
    }
}
