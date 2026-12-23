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
//! DOM/NodeClassSteps.cpp fails to compile where the file lists a class under a class it does not derive from. Every
//! event target keeps the id in its WrappablePrefix, and one that is no node has NodeClassId::NotANode.

use core::cell::UnsafeCell;

#[cfg(not(test))]
use super::element_kind_facts::HTML_ELEMENT_IS_FORM_ASSOCIATED;
#[cfg(not(test))]
use super::element_kind_facts::ladybird_html_element_categories;
use super::element_steps;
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
    pub(super) const fn from_index(index: usize) -> Self {
        assert!(index < NODE_CLASS_ID_COUNT);
        Self(index as u16)
    }

    /// The id of the last class that descends from this one, or this one where none does.
    pub(super) const fn last_descendant(self) -> Self {
        Self(LAST_DESCENDANT_IDS[self.0 as usize])
    }

    /// The NODE_CLASS_HAS_* bits of the class, which say which steps it has, in C++ or in Rust.
    #[inline(always)]
    pub fn steps(self) -> u16 {
        // SAFETY: Nothing writes the table after the first node exists, see ClassSteps.
        unsafe { (*CLASS_STEPS.0.get())[self.index()] }
    }

    /// The NODE_CLASS_HAS_* bits of the C++ class, which say which steps it has in C++.
    #[inline(always)]
    pub(super) fn cxx_steps(self) -> u16 {
        ladybird_dom_node_class_steps[self.index()]
    }

    /// The subtree name filter bits of the local names that the attribute change steps of the C++ class act on for an
    /// attribute without a namespace, beyond those of every element and every HTML element: all of them, but for a
    /// class that lists the names, see GC::CellConstructionHook in DOM/Node.h. A name whose bit is not set is surely
    /// none of those, while a name whose bit is set may be one.
    #[inline(always)]
    pub(super) fn cxx_attribute_change_name_mask(self) -> u64 {
        ladybird_dom_node_class_attribute_change_name_masks[self.index()]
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

// The steps of a class of nodes, a bit each in the class's entry of ladybird_dom_node_class_steps, which say whether
// the C++ class has steps beyond those of DOM::Node, DOM::Element and HTML::HTMLElement, which libweb_rust knows to do
// nothing for some nodes, or knows otherwise. DOM/NodeClassSteps.cpp works them out from the overrides of each class
// as it compiles.
//
// CLASS_STEPS holds the same bits for the steps a class has in C++ or in Rust, the latter from the steps Rust runs for
// the class, see element_steps.rs. A form-associated class has the steps of a form-associated element there, which
// HTML::HTMLElement runs. Where a step does nothing for a class without one, a single test of its bit there
// tells, whichever language would run the step.

/// Whether the class has insertion steps of its own, or is form-associated.
/// https://dom.spec.whatwg.org/#concept-node-insert-ext
pub const NODE_CLASS_HAS_INSERTION_STEPS: u16 = 1 << 0;
/// Whether the class has removing steps of its own, or is form-associated.
/// https://dom.spec.whatwg.org/#concept-node-remove-ext
pub const NODE_CLASS_HAS_REMOVING_STEPS: u16 = 1 << 1;
/// Whether the class has moving steps of its own, or is form-associated.
/// https://dom.spec.whatwg.org/#concept-node-move-ext
pub const NODE_CLASS_HAS_MOVING_STEPS: u16 = 1 << 2;
/// Whether the class has post-connection steps, which only a class that overrides post_connection() has.
/// https://dom.spec.whatwg.org/#concept-node-post-connection-ext
pub const NODE_CLASS_HAS_POST_CONNECTION_STEPS: u16 = 1 << 3;
/// Whether the class has attribute change steps beyond those of every element and every HTML element, whose names
/// attributes.rs knows, or is form-associated.
/// https://dom.spec.whatwg.org/#concept-element-attributes-change-ext
pub const NODE_CLASS_HAS_ATTRIBUTE_CHANGE_STEPS: u16 = 1 << 4;
/// Whether the class overrides has_activation_behavior(), which only then can answer true.
/// https://dom.spec.whatwg.org/#eventtarget-activation-behavior
pub const NODE_CLASS_HAS_ACTIVATION_BEHAVIOR: u16 = 1 << 5;
/// Whether the class has children changed steps beyond those of every element, which steps.rs knows.
/// https://dom.spec.whatwg.org/#concept-node-children-changed-ext
pub const NODE_CLASS_HAS_CHILDREN_CHANGED_STEPS: u16 = 1 << 6;
/// Whether the C++ class has presentational hints beyond those of every element, which C++ maps as it collects them,
/// see element_steps.rs.
/// https://html.spec.whatwg.org/multipage/rendering.html#presentational-hints
pub const NODE_CLASS_HAS_PRESENTATIONAL_HINTS: u16 = 1 << 7;
/// Whether the C++ class works out the box its elements ask for, which C++ does as layout asks for it, see
/// element_steps.rs.
pub const NODE_CLASS_HAS_BOX_KIND: u16 = 1 << 8;
/// Whether the class has adopting steps beyond those of every node, which only a class that overrides adopted_from()
/// has.
/// https://dom.spec.whatwg.org/#concept-node-adopt-ext
pub const NODE_CLASS_HAS_ADOPTING_STEPS: u16 = 1 << 9;
/// https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
pub const NODE_CLASS_HAS_FOCUSABILITY: u16 = 1 << 10;

/// Whether the class has attribute change steps of its own for id or class in no namespace.
/// The form-associated element steps act only on form and disabled.
pub(super) const NODE_CLASS_HAS_ID_OR_CLASS_CHANGE_STEPS: u16 = 1 << 11;

/// Whether any of the class's attribute change steps can do work on a newly created element
/// that has no parent yet.
pub(super) const NODE_CLASS_HAS_PARENTLESS_ATTRIBUTE_CHANGE_STEPS: u16 = 1 << 12;

pub const NODE_CLASS_HAS_FOCUS_CHANGE_STEPS: u16 = 1 << 13;
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-mutable
pub const NODE_CLASS_HAS_MUTABILITY: u16 = 1 << 14;

#[cfg(not(test))]
unsafe extern "C" {
    /// The NODE_CLASS_HAS_* bits of each class of nodes, by class id, which DOM/NodeClassSteps.cpp defines.
    safe static ladybird_dom_node_class_steps: [u16; NODE_CLASS_ID_COUNT];
}

/// The unit tests model the steps of an input element and the insertion steps of a select element.
#[cfg(test)]
#[allow(non_upper_case_globals, reason = "the table is named as in C++")]
static ladybird_dom_node_class_steps: [u16; NODE_CLASS_ID_COUNT] = {
    let mut steps = [0; NODE_CLASS_ID_COUNT];
    steps[NodeClassId::HTMLSelectElement.index()] = NODE_CLASS_HAS_INSERTION_STEPS;
    steps[NodeClassId::HTMLInputElement.index()] = NODE_CLASS_HAS_INSERTION_STEPS
        | NODE_CLASS_HAS_REMOVING_STEPS
        | NODE_CLASS_HAS_MOVING_STEPS
        | NODE_CLASS_HAS_ATTRIBUTE_CHANGE_STEPS
        | NODE_CLASS_HAS_ACTIVATION_BEHAVIOR;
    steps
};

#[cfg(not(test))]
unsafe extern "C" {
    /// The subtree name filter bits of the local names that the attribute change steps of each C++ class of nodes act
    /// on, by class id, which DOM/NodeClassSteps.cpp defines.
    safe static ladybird_dom_node_class_attribute_change_name_masks: [u64; NODE_CLASS_ID_COUNT];
}

/// The unit tests take the attribute change steps of every class to act on every name.
#[cfg(test)]
#[allow(non_upper_case_globals, reason = "the table is named as in C++")]
static ladybird_dom_node_class_attribute_change_name_masks: [u64; NODE_CLASS_ID_COUNT] =
    [u64::MAX; NODE_CLASS_ID_COUNT];

// A C++ class that lists the names it acts on cannot list id or class, see
// lists_neither_id_nor_class() in DOM/NodeClassSteps.cpp.
const fn cxx_class_steps(steps: u16, attribute_names: u64) -> u16 {
    if steps & NODE_CLASS_HAS_ATTRIBUTE_CHANGE_STEPS == 0 {
        return steps;
    }
    let steps = steps | NODE_CLASS_HAS_PARENTLESS_ATTRIBUTE_CHANGE_STEPS;
    if attribute_names == u64::MAX {
        steps | NODE_CLASS_HAS_ID_OR_CLASS_CHANGE_STEPS
    } else {
        steps
    }
}

/// The NODE_CLASS_HAS_* bits of each class of nodes, by class id, for the steps it has in C++ or in Rust: those of the
/// steps Rust runs for it, to which add_cxx_class_steps() adds those of its C++ class as C++ registers its hooks,
/// before any node exists, and which never change after that.
#[repr(transparent)]
struct ClassSteps(UnsafeCell<[u16; NODE_CLASS_ID_COUNT]>);

// SAFETY: The table is written once, before any node exists, and only the main thread, which made every node since,
//         reads it. The unit tests never write it.
unsafe impl Sync for ClassSteps {}

#[cfg(not(test))]
static CLASS_STEPS: ClassSteps = ClassSteps(UnsafeCell::new(element_steps::RUST_CLASS_STEPS));

#[cfg(test)]
static CLASS_STEPS: ClassSteps = ClassSteps(UnsafeCell::new({
    let mut steps = element_steps::RUST_CLASS_STEPS;
    let mut index = 0;
    while index < NODE_CLASS_ID_COUNT {
        steps[index] |= cxx_class_steps(
            ladybird_dom_node_class_steps[index],
            ladybird_dom_node_class_attribute_change_name_masks[index],
        );
        index += 1;
    }
    steps
}));

/// Adds the NODE_CLASS_HAS_* bits of each C++ class to CLASS_STEPS, and those of the steps of a form-associated element,
/// which HTML::HTMLElement runs, to those of each form-associated class.
///
/// # Safety
///
/// No node may exist yet, and the call must be made on the main thread, before any other thread starts.
#[cfg(not(test))]
pub(super) unsafe fn add_cxx_class_steps() {
    // SAFETY: Guaranteed by the caller.
    let steps = unsafe { &mut *CLASS_STEPS.0.get() };
    for (index, steps) in steps.iter_mut().enumerate() {
        *steps |= cxx_class_steps(
            ladybird_dom_node_class_steps[index],
            ladybird_dom_node_class_attribute_change_name_masks[index],
        );
        if ladybird_html_element_categories[index] & HTML_ELEMENT_IS_FORM_ASSOCIATED != 0 {
            *steps |= NODE_CLASS_HAS_INSERTION_STEPS
                | NODE_CLASS_HAS_REMOVING_STEPS
                | NODE_CLASS_HAS_MOVING_STEPS
                | NODE_CLASS_HAS_ATTRIBUTE_CHANGE_STEPS
                | NODE_CLASS_HAS_PARENTLESS_ATTRIBUTE_CHANGE_STEPS;
        }
    }
}

/// The unit tests' table holds the bits of their C++ classes from the start.
#[cfg(test)]
pub(super) unsafe fn add_cxx_class_steps() {}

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
