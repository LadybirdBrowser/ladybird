/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022-2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2025, Simon Farre <simon.farre.cx@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of upgrading an element, of constructing an autonomous custom element and of the HTML element
//! constructors that run no script, which the Rust bindings run around the steps that do, see
//! Bindings/Rust/src/html/custom_element_algorithms.rs and html_constructor.rs.

use super::custom_element_reactions::empty_custom_element_reaction_queue;
use super::custom_element_reactions::enqueue_a_custom_element_callback_reaction;
use super::custom_element_reactions::enqueue_a_custom_element_upgrade_reaction;
use super::custom_element_reactions::enqueue_an_attribute_changed_callback_reaction;
use super::custom_element_registry::CustomElementDefinition;
use super::custom_element_registry::CustomElementRegistry;
use super::custom_element_registry::LifecycleCallback;
use super::custom_element_registry::is_value;
use super::custom_element_registry::look_up_a_custom_element_definition;
use super::custom_element_registry::look_up_a_custom_element_registry;
use super::custom_element_registry::set_custom_element_definition;
use super::custom_element_registry::set_custom_element_registry;
use super::custom_element_registry::set_is_value;
use super::form_controls::update_face_disabled_state;
use super::form_owner::form_attribute_changed;
use super::form_owner::is_form_associated_custom_element;
use crate::dom::attributes::HTML_NAMESPACE;
use crate::dom::attributes::synchronize_attribute;
use crate::dom::element::CustomElementState;
use crate::dom::element::custom_element_state;
use crate::dom::element::set_custom_element_state;
use crate::dom::element::set_prefix;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::FlyStringField;
use crate::dom::strings::units_equal_ascii;
use crate::stage::MainThread;

/// https://html.spec.whatwg.org/multipage/custom-elements.html#concept-try-upgrade
///
/// Runs no script, and leaves the tree as it is.
pub(crate) fn try_to_upgrade(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // OPTIMIZATION: Only elements in the "undefined" custom element state can match a custom element definition.
    //               Standard built-in elements without an `is` value and non-HTML elements are "uncustomized".
    if custom_element_state(element) != CustomElementState::Undefined {
        return;
    }

    // 1. Let definition be the result of looking up a custom element definition given element's custom element
    //    registry, element's namespace, element's local name, and element's is value.
    let core = element.element_core().expect("only an element is upgraded");
    let definition = look_up_a_custom_element_definition(
        look_up_a_custom_element_registry(element),
        core.qualified_name().parts(),
        is_value(element).as_ref(),
    );

    // 2. If definition is not null, then enqueue a custom element upgrade reaction given element and definition.
    if let Some(definition) = definition {
        enqueue_a_custom_element_upgrade_reaction(main_thread, element, definition);
    }
}

/// Steps 1 to 5 of https://html.spec.whatwg.org/multipage/custom-elements.html#concept-upgrade-an-element
///
/// Returns false if step 1 returns.
pub(crate) fn begin_upgrading_an_element(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    definition: CustomElementDefinition,
) -> bool {
    // 1. If element's custom element state is not "undefined" or "uncustomized", then return.
    if !matches!(
        custom_element_state(element),
        CustomElementState::Undefined | CustomElementState::Uncustomized
    ) {
        return false;
    }

    // 2. Set element's custom element definition to definition.
    set_custom_element_definition(main_thread, element, Some(definition));

    // 3. Set element's custom element state to "failed".
    set_custom_element_state(main_thread, element, CustomElementState::Failed);

    // 4. For each attribute in element's attribute list, in order, enqueue a custom element callback reaction with
    //    element, callback name "attributeChangedCallback", and « attribute's local name, null, attribute's value,
    //    attribute's namespace ».
    synchronize_attribute(main_thread, element, || true);
    let core = element.element_core().expect("only an element is upgraded");
    // NB: Enqueuing a reaction runs no script, so the attribute list stays as it is.
    for attribute in core.attributes() {
        enqueue_an_attribute_changed_callback_reaction(
            main_thread,
            element,
            attribute.name().local_name().raw_identity(),
            attribute.name().namespace().map_or(0, FlyStringField::raw_identity),
            || (None, Some(attribute.value().to_utf16_string())),
        );
    }

    // 5. If element is connected, then enqueue a custom element callback reaction with element, callback name
    //    "connectedCallback", and « ».
    if element.is_connected() {
        enqueue_a_custom_element_callback_reaction(main_thread, element, LifecycleCallback::ConnectedCallback);
    }

    true
}

/// Step 9.2 of https://html.spec.whatwg.org/multipage/custom-elements.html#concept-upgrade-an-element
pub(crate) fn precustomize_an_element(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // 2. Set element's custom element state to "precustomized".
    set_custom_element_state(main_thread, element, CustomElementState::Precustomized);
}

/// The steps of upgrading an element where the steps that construct it threw an exception, but for rethrowing it.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#concept-upgrade-an-element
pub(crate) fn fail_to_upgrade_an_element(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // 1. Set element's custom element definition to null.
    set_custom_element_definition(main_thread, element, None);

    // 2. Empty element's custom element reaction queue.
    empty_custom_element_reaction_queue(element);
}

/// Steps 10 and 11 of https://html.spec.whatwg.org/multipage/custom-elements.html#concept-upgrade-an-element
pub(crate) fn finish_upgrading_an_element(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // 10. If element is a form-associated custom element, then:
    if is_form_associated_custom_element(element) {
        // 1. Reset the form owner of element.
        // FIXME: If element is associated with a form element, then enqueue a custom element callback reaction with
        //        element, callback name "formAssociatedCallback", and « the associated form ».
        // AD-HOC: We don't do the second part of this step here, because it's inside reset_form_owner.
        // NB: The element was not form-associated yet when its form attribute was set, so it is not among the elements
        //     with a form attribute, whose form owners change with the IDs of the document's elements. This keeps it
        //     there as it resets its form owner.
        form_attribute_changed(main_thread, element, true);

        // 2. If element is disabled, then enqueue a custom element callback reaction with element, callback name
        //    "formDisabledCallback", and « true ».
        update_face_disabled_state(main_thread, element);
    }

    // 11. Set element's custom element state to "custom".
    set_custom_element_state(main_thread, element, CustomElementState::Custom);
}

/// What finishing the construction of an autonomous custom element throws a "NotSupportedError" DOMException for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutonomousCustomElementError {
    HasAttributes,
    HasChildren,
    HasParent,
    InOtherDocument,
    HasOtherLocalName,
}

/// Steps 5.1.3.3 to 5.1.3.11 of https://dom.spec.whatwg.org/#concept-create-element
///
/// `result` is an HTML element.
pub(crate) fn finish_constructing_an_autonomous_custom_element(
    main_thread: &mut MainThread<'_>,
    result: NodeRef,
    document: NodeRef,
    local_name: &ak::Utf16FlyString,
    prefix: Option<&ak::Utf16FlyString>,
    registry: Option<CustomElementRegistry>,
) -> Result<(), AutonomousCustomElementError> {
    let core = result.element_core().expect("result is an element");
    let name = core.qualified_name();

    // 3. Assert: result’s namespace is the HTML namespace.
    // NB: IDL enforces that result is an HTMLElement object, which all use the HTML namespace.
    assert!(
        name.namespace()
            .is_some_and(|namespace| units_equal_ascii(namespace.units(), HTML_NAMESPACE))
    );

    // 4. If result’s attribute list is not empty, then throw a "NotSupportedError" DOMException.
    synchronize_attribute(main_thread, result, || true);
    if !core.attributes().is_empty() {
        return Err(AutonomousCustomElementError::HasAttributes);
    }

    // 5. If result has children, then throw a "NotSupportedError" DOMException.
    if result.first_child().is_some() {
        return Err(AutonomousCustomElementError::HasChildren);
    }

    // 6. If result’s parent is not null, then throw a "NotSupportedError" DOMException.
    if result.parent().is_some() {
        return Err(AutonomousCustomElementError::HasParent);
    }

    // 7. If result’s node document is not document, then throw a "NotSupportedError" DOMException.
    if result.document() != document {
        return Err(AutonomousCustomElementError::InOtherDocument);
    }

    // 8. If result’s local name is not equal to localName, then throw a "NotSupportedError" DOMException.
    if name.local_name().raw_identity() != local_name.raw_identity() {
        return Err(AutonomousCustomElementError::HasOtherLocalName);
    }

    // 9. Set result’s namespace prefix to prefix.
    set_prefix(main_thread, result, prefix);

    // 10. Set result’s is value to null.
    set_is_value(main_thread, result, None);

    // 11. Set result’s custom element registry to registry.
    set_custom_element_registry(main_thread, result, registry);

    Ok(())
}

/// Steps 9.6 to 9.9 of https://html.spec.whatwg.org/multipage/dom.html#html-element-constructors
pub(crate) fn finish_html_element_constructor(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    registry: Option<CustomElementRegistry>,
    definition: CustomElementDefinition,
    is_value: Option<&ak::Utf16FlyString>,
) {
    // 6. Set element's custom element registry to registry.
    set_custom_element_registry(main_thread, element, registry);

    // 7. Set element's custom element state to "custom".
    set_custom_element_state(main_thread, element, CustomElementState::Custom);

    // 8. Set element's custom element definition to definition.
    set_custom_element_definition(main_thread, element, Some(definition));

    // 9. Set element's is value to isValue.
    set_is_value(main_thread, element, is_value);
}
