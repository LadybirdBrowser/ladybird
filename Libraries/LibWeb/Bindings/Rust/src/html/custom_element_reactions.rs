/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The callback reactions of custom elements, https://html.spec.whatwg.org/multipage/custom-elements.html#callback-reaction,
//! as invoking the custom element reactions of an element queue runs them. libweb_rust has the queues and the reactions,
//! see Rust/src/html/custom_element_reactions.rs.

use libjs_rust::api::Vm;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_core::NodeMember;
use libweb_rust::dom::node_ref::NodeRef;
use libweb_rust::html::custom_element_reactions::CallbackReactionArguments;
use libweb_rust::html::custom_element_registry::CallbackType;

use crate::bindings::callback::CallbackFunction;
use crate::bindings::dom_node::DomNode;

/// Invokes the callback function of a callback reaction of the element with the arguments, converted for the world of
/// the callback, and "report", and callback this value set to the element.
pub(crate) fn invoke_callback_reaction(
    element: &NodeCell,
    callback: CallbackType,
    arguments: &CallbackReactionArguments,
) {
    let vm = Vm::of_this_thread();
    let callback = CallbackFunction::of_handle(callback);
    let element = DomNode::from(element);
    // SAFETY: The arguments are on the stack, which keeps the nodes they name alive.
    let node = |member: &NodeMember| unsafe { NodeRef::from_member(member) }.map(DomNode::from);
    match arguments {
        CallbackReactionArguments::None => callback.invoke_and_report(vm, element, ()),
        CallbackReactionArguments::Adopted {
            old_document,
            new_document,
        } => callback.invoke_and_report(vm, element, (node(old_document), node(new_document))),
        CallbackReactionArguments::AttributeChanged {
            attribute_name,
            old_value,
            new_value,
            namespace,
        } => callback.invoke_and_report(
            vm,
            element,
            (
                attribute_name.clone(),
                old_value.clone(),
                new_value.clone(),
                namespace.clone(),
            ),
        ),
        CallbackReactionArguments::FormAssociated { form } => callback.invoke_and_report(vm, element, (node(form),)),
        CallbackReactionArguments::FormDisabled { is_disabled } => {
            callback.invoke_and_report(vm, element, (*is_disabled,));
        }
    }
}
