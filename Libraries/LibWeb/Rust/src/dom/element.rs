/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Elements as Rust reaches them: nodes whose cells embed an element core, which Rust reads in place.

use core::ptr::NonNull;

use super::element_core::Attribute;
use super::element_core::ELEMENT_IS_CUSTOM;
use super::element_core::ElementCore;
use super::node::Node;
use super::node::NodeCell;
use super::node_ref::NodeRef;
use super::prefix::CUSTOM_ELEMENT_STATE_CUSTOM;
use super::prefix::CUSTOM_ELEMENT_STATE_FAILED;
use super::prefix::CUSTOM_ELEMENT_STATE_PRECUSTOMIZED;
use super::prefix::CUSTOM_ELEMENT_STATE_UNCUSTOMIZED;
use super::prefix::CUSTOM_ELEMENT_STATE_UNDEFINED;
use super::prefix::ElementPrefix;
use super::prefix::prefix_of;
use super::strings::FlyStringField;
use crate::css::style::pipeline::Record;
use crate::stage::MainThread;

/// An element of the DOM, borrowed on the main thread for `'a`, during which the DOM does not change. Made from a node
/// handle that is an element.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Element<'a> {
    node: Node<'a>,
}

impl<'a> Node<'a> {
    /// The node as an element, if it is one.
    #[inline(always)]
    pub fn as_element(self) -> Option<Element<'a>> {
        self.is_element().then_some(Element { node: self })
    }
}

impl<'a> Element<'a> {
    #[inline(always)]
    pub fn node(self) -> Node<'a> {
        self.node
    }

    #[inline(always)]
    pub fn core(self) -> &'a ElementCore {
        // SAFETY: Every element starts with an ElementPrefix, which Element.cpp asserts.
        &unsafe { prefix_of::<ElementPrefix, _>(self.node.cell()) }.core
    }

    /// https://dom.spec.whatwg.org/#concept-element-local-name
    #[inline(always)]
    pub fn local_name(self) -> &'a FlyStringField {
        self.core().qualified_name().local_name()
    }

    /// The namespace, or none for the null namespace.
    /// https://dom.spec.whatwg.org/#concept-element-namespace
    #[inline(always)]
    pub fn namespace(self) -> Option<&'a FlyStringField> {
        self.core().qualified_name().namespace()
    }
    /// https://dom.spec.whatwg.org/#concept-id
    #[inline(always)]
    pub fn id(self) -> Option<&'a FlyStringField> {
        self.core().id()
    }

    /// https://dom.spec.whatwg.org/#concept-class
    #[inline(always)]
    pub fn classes(self) -> &'a [FlyStringField] {
        self.core().classes()
    }

    /// https://dom.spec.whatwg.org/#concept-element-shadow-root
    #[inline(always)]
    pub fn shadow_root(self) -> Option<Node<'a>> {
        self.node.follow(self.core().shadow_root())
    }

    /// https://dom.spec.whatwg.org/#concept-element-attribute
    #[inline(always)]
    pub fn attributes(self) -> &'a [Attribute] {
        self.core().attributes()
    }

    /// The element's style inherits from the slot the element is assigned to, or else from its parent or the host of
    /// the shadow root it is a child of.
    pub(crate) fn element_to_inherit_style_from(self) -> Option<Element<'a>> {
        if let Some(slot) = self.node.follow(self.core().assigned_slot()) {
            return slot.as_element();
        }
        let parent = self.node.parent()?;
        if parent.is_shadow_root() {
            return parent.host()?.as_element();
        }
        parent.as_element()
    }

    /// The record of the style the element installed, or none while it holds no style.
    pub(crate) fn installed_style(self) -> Option<&'a Record> {
        // SAFETY: Every element starts with an ElementPrefix, which Element.cpp asserts, and C++ installs no style while
        //         the DOM does not change.
        unsafe { prefix_of::<ElementPrefix, _>(self.node.cell()).installed_style() }
    }

    /// The filter of the attribute local names and classes of the element and its descendants, see ElementCore.
    #[inline(always)]
    pub fn subtree_name_filter(self) -> u64 {
        self.core().subtree_name_filter()
    }
}

/// `element` as an element, to read its attributes, for as long as `main_thread` is borrowed.
pub(crate) fn as_element<'a>(main_thread: &'a MainThread<'_>, element: NodeRef) -> Element<'a> {
    element.read(main_thread).as_element().expect("the node is an element")
}

unsafe extern "C" {
    /// Invalidates the style of `element`, which became defined or stopped being defined.
    fn web_dom_element_invalidate_style_after_custom_element_state_change(element: NonNull<NodeCell>);
}

/// https://dom.spec.whatwg.org/#concept-element-custom-element-state
/// An element’s custom element state is one of "undefined", "failed", "uncustomized", "precustomized", or "custom".
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CustomElementState {
    Undefined = CUSTOM_ELEMENT_STATE_UNDEFINED,
    Failed = CUSTOM_ELEMENT_STATE_FAILED,
    Uncustomized = CUSTOM_ELEMENT_STATE_UNCUSTOMIZED,
    Precustomized = CUSTOM_ELEMENT_STATE_PRECUSTOMIZED,
    Custom = CUSTOM_ELEMENT_STATE_CUSTOM,
}

impl CustomElementState {
    /// https://dom.spec.whatwg.org/#concept-element-defined
    pub(crate) fn is_defined(self) -> bool {
        // An element whose custom element state is "uncustomized" or "custom" is said to be defined.
        matches!(self, Self::Uncustomized | Self::Custom)
    }
}

fn element_prefix(element: &NodeRef) -> &ElementPrefix {
    element.element_prefix().expect("only an element has an element prefix")
}

/// The custom element state of `element`.
#[inline(always)]
pub(crate) fn custom_element_state(element: NodeRef) -> CustomElementState {
    match element_prefix(&element).custom_element_state.get() {
        CUSTOM_ELEMENT_STATE_UNDEFINED => CustomElementState::Undefined,
        CUSTOM_ELEMENT_STATE_FAILED => CustomElementState::Failed,
        CUSTOM_ELEMENT_STATE_UNCUSTOMIZED => CustomElementState::Uncustomized,
        CUSTOM_ELEMENT_STATE_PRECUSTOMIZED => CustomElementState::Precustomized,
        _ => CustomElementState::Custom,
    }
}

/// Whether `node` is an element that is custom.
/// https://dom.spec.whatwg.org/#concept-element-custom
#[inline(always)]
pub(crate) fn is_custom(node: NodeRef) -> bool {
    // An element whose custom element state is "custom" is said to be custom.
    // NB: The flag says so too, see set_custom_element_state().
    node.element_core()
        .is_some_and(|core| core.flags() & ELEMENT_IS_CUSTOM != 0)
}

/// Sets the custom element state of `element` to `state`.
///
/// Runs no script.
pub(crate) fn set_custom_element_state(_main_thread: &mut MainThread<'_>, element: NodeRef, state: CustomElementState) {
    let old_state = custom_element_state(element);
    if old_state == state {
        return;
    }
    // Several custom element states are `:defined` and several are not, so the state moving is not the same as
    // `:defined` moving. Saying it moved when it did not has the engine note a change from a value the element never
    // held.
    let prefix = element_prefix(&element);
    prefix.custom_element_state.set(state as u8);
    prefix
        .core
        .set_flag(ELEMENT_IS_CUSTOM, state == CustomElementState::Custom);
    if old_state.is_defined() == state.is_defined() {
        return;
    }

    // SAFETY: The element is live.
    unsafe { web_dom_element_invalidate_style_after_custom_element_state_change(NonNull::from(element.cell())) };
}

/// Sets the namespace prefix of `element` to `prefix`.
pub(crate) fn set_prefix(main_thread: &mut MainThread<'_>, element: NodeRef, prefix: Option<&ak::Utf16FlyString>) {
    // SAFETY: Nothing borrows the parts of the element's name across the call.
    unsafe {
        element_prefix(&element)
            .core
            .qualified_name()
            .set_prefix(main_thread, prefix);
    }
}

#[cfg(test)]
mod tests {
    use super::super::node_core::NodeType;
    use super::super::test_tree;
    use super::*;
    use crate::stage::MainThread;

    #[test]
    fn only_an_element_node_is_an_element() {
        let main_thread = MainThread::for_test();
        let element = test_tree::node(&main_thread, NodeType::ELEMENT_NODE);
        assert_eq!(element.as_element().map(Element::node), Some(element));
        for node_type in [
            NodeType::TEXT_NODE,
            NodeType::COMMENT_NODE,
            NodeType::DOCUMENT_NODE,
            NodeType::DOCUMENT_FRAGMENT_NODE,
        ] {
            assert_eq!(test_tree::node(&main_thread, node_type).as_element(), None);
        }
    }
}
