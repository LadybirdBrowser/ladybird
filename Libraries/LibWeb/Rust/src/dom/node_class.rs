/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The classes of DOM nodes, which DOM/NodeClasses.json lists, numbered in depth-first order of the class hierarchy:
//! the classes that descend from a class have the ids right after its own, so whether a node is of a class, or of a
//! class that descends from it, is whether its class id is in the class's range.
//!
//! C++ writes a node's class id into the node's cell as it constructs the node, see GC::CellConstructionHook in
//! DOM/Node.h, which also fails to compile for a class of nodes that DOM/NodeClasses.json does not list.
//! DOM/NodeObjects.cpp fails to compile where the file lists a class under a class it does not derive from. Every
//! event target keeps the id in its WrappablePrefix, and one that is no node has NodeClassId::NotANode.

use super::element_steps::CLASS_STEPS;
use super::prefix::WrappablePrefix;

super::trace::fields_without_cells!(NodeClassId);

/// The id of a class of DOM nodes, as C++'s DOM::NodeClassId names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct NodeClassId(u16);

pub trait NodeClass {
    const ID: NodeClassId;
}

pub trait NodeSubclass: NodeClass {
    type Parent: NodeClass;
}

include!(concat!(env!("OUT_DIR"), "/node_classes_generated.rs"));

#[allow(non_upper_case_globals, reason = "the ids are named as the C++ classes are")]
impl NodeClassId {
    /// The id of no class, which an event target that is no node has.
    pub const NotANode: Self = Self(0);

    /// Whether this is the id of `class`, or of a class that descends from it.
    #[inline(always)]
    pub const fn is_a(self, class: Self) -> bool {
        // NB: The subtraction wraps for an id below the class's, so that one comparison tells both bounds.
        self.0.wrapping_sub(class.0) <= LAST_DESCENDANT_IDS[class.0 as usize] - class.0
    }

    /// The id as an index into tables by class.
    #[inline(always)]
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// The id whose index into tables by class is `index`.
    pub const fn from_index(index: usize) -> Self {
        assert!(index < NODE_CLASS_ID_COUNT);
        Self(index as u16)
    }

    /// The id of the last class that descends from this one, or this one where none does.
    pub(super) const fn last_descendant(self) -> Self {
        Self(LAST_DESCENDANT_IDS[self.0 as usize])
    }

    /// The NODE_CLASS_HAS_* bits of the class, which say which steps it has.
    #[inline(always)]
    pub(super) fn steps(self) -> u16 {
        CLASS_STEPS[self.index()]
    }

    /// What C++ works out of the class for Rust, which defines its objects.
    #[inline(always)]
    pub fn facts(self) -> NodeClassFacts {
        ladybird_dom_node_class_facts[self.index()]
    }

    /// The class id of the event target whose cell starts at `cell`.
    ///
    /// # Safety
    ///
    /// `cell` must be the start of a live event target.
    #[inline(always)]
    pub(crate) unsafe fn of_cell<T>(cell: *const T) -> Self {
        // SAFETY: Every event target starts with a WrappablePrefix, which Node.h asserts.
        unsafe { (*cell.cast::<WrappablePrefix>()).class_id() }
    }
}

// The steps of a class of nodes, a bit each in the class's entry of CLASS_STEPS, which say whether the class has steps
// beyond those of every node and every element. A form-associated class has the steps of a form-associated element
// there, which html/html_element.rs runs. Where a step does nothing for a class without one, a single test of its bit
// tells.

/// Whether the class has insertion steps of its own, or is form-associated.
/// https://dom.spec.whatwg.org/#concept-node-insert-ext
pub(super) const NODE_CLASS_HAS_INSERTION_STEPS: u16 = 1 << 0;
/// Whether the class has removing steps of its own, or is form-associated.
/// https://dom.spec.whatwg.org/#concept-node-remove-ext
pub(super) const NODE_CLASS_HAS_REMOVING_STEPS: u16 = 1 << 1;
/// Whether the class has moving steps of its own, or is form-associated.
/// https://dom.spec.whatwg.org/#concept-node-move-ext
pub(super) const NODE_CLASS_HAS_MOVING_STEPS: u16 = 1 << 2;
/// Whether the class has post-connection steps.
/// https://dom.spec.whatwg.org/#concept-node-post-connection-ext
pub(super) const NODE_CLASS_HAS_POST_CONNECTION_STEPS: u16 = 1 << 3;
/// Whether the class has attribute change steps beyond those of every element and every HTML element, whose names
/// attributes.rs knows, or is form-associated.
/// https://dom.spec.whatwg.org/#concept-element-attributes-change-ext
pub(super) const NODE_CLASS_HAS_ATTRIBUTE_CHANGE_STEPS: u16 = 1 << 4;
/// Whether the elements of the class can have activation behavior.
/// https://dom.spec.whatwg.org/#eventtarget-activation-behavior
pub(super) const NODE_CLASS_HAS_ACTIVATION_BEHAVIOR: u16 = 1 << 5;
/// Whether the class has children changed steps beyond those of every element, which steps.rs knows.
/// https://dom.spec.whatwg.org/#concept-node-children-changed-ext
pub(super) const NODE_CLASS_HAS_CHILDREN_CHANGED_STEPS: u16 = 1 << 6;
/// Whether the class has adopting steps beyond those of every node.
/// https://dom.spec.whatwg.org/#concept-node-adopt-ext
pub(super) const NODE_CLASS_HAS_ADOPTING_STEPS: u16 = 1 << 7;

/// Whether the class has attribute change steps of its own for id or class in no namespace.
/// The form-associated element steps act only on form and disabled.
pub(super) const NODE_CLASS_HAS_ID_OR_CLASS_CHANGE_STEPS: u16 = 1 << 8;

/// Whether any of the class's attribute change steps can do work on a newly created element
/// that has no parent yet.
pub(super) const NODE_CLASS_HAS_PARENTLESS_ATTRIBUTE_CHANGE_STEPS: u16 = 1 << 9;

/// What Rust needs to know of a class of nodes, whose objects it defines, which C++ works out from the class as it
/// compiles, see DOM/NodeObjects.cpp. Rust lays out an object of the class as the object of its layout class, which
/// node_objects.rs and element_objects.rs define. A class that adds members to its layout class, or overrides what C++
/// runs as it traces, finalizes or measures a node, has a payload after that object: the members of the classes from
/// the layout class down, which C++ constructs in place over the prefix Rust made (see DOM::RustMadePrefix), and the
/// vtable pointers C++ writes as it does.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct NodeClassFacts {
    /// The size of the C++ class, which for a node with a payload is that of the node.
    pub cell_size: u32,
    /// The NODE_OBJECT_* bits of the class.
    pub flags: u32,
}

/// Whether a node of the class has a payload after the object of its layout class, which C++ constructs over the
/// prefix Rust made, and destroys.
pub const NODE_OBJECT_HAS_PAYLOAD: u32 = 1 << 0;
/// Whether the payload holds cells, which only the visit_edges() of the class visits.
pub const NODE_OBJECT_PAYLOAD_HAS_EDGES: u32 = 1 << 1;
/// Whether the payload holds memory outside the heap, which only the external_memory_size() of the class measures.
pub const NODE_OBJECT_PAYLOAD_HAS_EXTERNAL_MEMORY: u32 = 1 << 2;
/// Whether the class finalizes its payload, in a finalize() of its own.
pub const NODE_OBJECT_PAYLOAD_NEEDS_FINALIZE: u32 = 1 << 3;

#[cfg(not(test))]
unsafe extern "C" {
    /// The facts of each class of nodes, by class id, which DOM/NodeObjects.cpp defines.
    safe static ladybird_dom_node_class_facts: [NodeClassFacts; NODE_CLASS_ID_COUNT];
}

/// The unit tests make no objects of these classes.
#[cfg(test)]
#[allow(non_upper_case_globals, reason = "the table is named as in C++")]
static ladybird_dom_node_class_facts: [NodeClassFacts; NODE_CLASS_ID_COUNT] =
    [NodeClassFacts { cell_size: 0, flags: 0 }; NODE_CLASS_ID_COUNT];

const _: () = assert!(size_of::<NodeClassId>() == 2 && align_of::<NodeClassId>() == 2);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_class_is_a_class_it_descends_from() {
        assert!(NodeClassId::HTMLInputElement.is_a(NodeClassId::HTMLInputElement));
        assert!(NodeClassId::HTMLInputElement.is_a(NodeClassId::HTMLElement));
        assert!(NodeClassId::HTMLInputElement.is_a(NodeClassId::Element));
        assert!(NodeClassId::HTMLInputElement.is_a(NodeClassId::Node));
        assert!(NodeClassId::CDATASection.is_a(NodeClassId::Text));
        assert!(NodeClassId::ShadowRoot.is_a(NodeClassId::DocumentFragment));
    }

    #[test]
    fn a_class_is_no_class_it_does_not_descend_from() {
        assert!(!NodeClassId::HTMLElement.is_a(NodeClassId::HTMLInputElement));
        assert!(!NodeClassId::SVGElement.is_a(NodeClassId::HTMLElement));
        assert!(!NodeClassId::Text.is_a(NodeClassId::CDATASection));
        assert!(!NodeClassId::Document.is_a(NodeClassId::Element));
        assert!(!NodeClassId::NotANode.is_a(NodeClassId::Node));
        assert!(!NodeClassId::Node.is_a(NodeClassId::NotANode));
    }
}
