/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/CustomElements/CustomElementDefinition.h>
#include <LibWeb/HTML/CustomElements/CustomElementReactionNames.h>
#include <LibWeb/WebIDL/CallbackType.h>

namespace Web::HTML {

enum class DefinitionName : u8 {
    Name,
    LocalName,
};

enum class DefinitionFlag : u8 {
    FormAssociated,
    DisableInternals,
    DisableShadow,
};

enum class ConstructionStackOperation : u8 {
    Push,
    Pop,
    Last,
    ReplaceLastWithAlreadyConstructedMarker,
};

// NB: custom_element_registry.rs numbers the lifecycle callbacks in this order, after the constructor.
static_assert(to_underlying(CustomElementDefinition::LifecycleCallback::ConnectedCallback) == 0);
static_assert(to_underlying(CustomElementDefinition::LifecycleCallback::AttributeChangedCallback) == 4);
static_assert(to_underlying(CustomElementDefinition::LifecycleCallback::FormStateRestoreCallback) == 8);
static_assert(to_underlying(DefinitionName::LocalName) == 1);
static_assert(to_underlying(DefinitionFlag::DisableShadow) == 2);
static_assert(to_underlying(ConstructionStackOperation::ReplaceLastWithAlreadyConstructedMarker) == 3);

extern "C" {
// Defined in Bindings/Rust/src/html/custom_element_registry.rs.
FlatPtr web_rust_custom_element_definition_name(CustomElementDefinition const*, DefinitionName);
WebIDL::CallbackType* web_rust_custom_element_definition_callback(CustomElementDefinition const*, u8 which);
bool web_rust_custom_element_definition_flag(CustomElementDefinition const*, DefinitionFlag);
bool web_rust_custom_element_definition_observes_attribute(CustomElementDefinition const*, FlatPtr attribute_name);
FlatPtr web_rust_custom_element_definition_construction_stack(JSVM*, CustomElementDefinition const*, ConstructionStackOperation, DOM::Element*);
}

CustomElementDefinition::LifecycleCallback CustomElementDefinition::lifecycle_callback_with_name(Utf16FlyString const& callback_name)
{
    if (callback_name == CustomElementReactionNames::connectedCallback)
        return LifecycleCallback::ConnectedCallback;
    if (callback_name == CustomElementReactionNames::disconnectedCallback)
        return LifecycleCallback::DisconnectedCallback;
    if (callback_name == CustomElementReactionNames::connectedMoveCallback)
        return LifecycleCallback::ConnectedMoveCallback;
    if (callback_name == CustomElementReactionNames::adoptedCallback)
        return LifecycleCallback::AdoptedCallback;
    if (callback_name == CustomElementReactionNames::attributeChangedCallback)
        return LifecycleCallback::AttributeChangedCallback;
    if (callback_name == CustomElementReactionNames::formAssociatedCallback)
        return LifecycleCallback::FormAssociatedCallback;
    if (callback_name == CustomElementReactionNames::formResetCallback)
        return LifecycleCallback::FormResetCallback;
    if (callback_name == CustomElementReactionNames::formDisabledCallback)
        return LifecycleCallback::FormDisabledCallback;
    VERIFY(callback_name == CustomElementReactionNames::formStateRestoreCallback);
    return LifecycleCallback::FormStateRestoreCallback;
}

Utf16FlyString CustomElementDefinition::name() const
{
    return Utf16FlyString::from_raw(web_rust_custom_element_definition_name(this, DefinitionName::Name));
}

Utf16FlyString CustomElementDefinition::local_name() const
{
    return Utf16FlyString::from_raw(web_rust_custom_element_definition_name(this, DefinitionName::LocalName));
}

WebIDL::CallbackType& CustomElementDefinition::constructor() const
{
    return *web_rust_custom_element_definition_callback(this, 0);
}

GC::Ptr<WebIDL::CallbackType> CustomElementDefinition::lifecycle_callback(LifecycleCallback callback) const
{
    return web_rust_custom_element_definition_callback(this, to_underlying(callback) + 1);
}

bool CustomElementDefinition::observes_attribute(Utf16FlyString const& attribute_name) const
{
    return web_rust_custom_element_definition_observes_attribute(this, attribute_name.raw_identity());
}

bool CustomElementDefinition::form_associated() const
{
    return web_rust_custom_element_definition_flag(this, DefinitionFlag::FormAssociated);
}

bool CustomElementDefinition::disable_internals() const
{
    return web_rust_custom_element_definition_flag(this, DefinitionFlag::DisableInternals);
}

bool CustomElementDefinition::disable_shadow() const
{
    return web_rust_custom_element_definition_flag(this, DefinitionFlag::DisableShadow);
}

void CustomElementDefinition::push_onto_construction_stack(DOM::Element& element)
{
    (void)web_rust_custom_element_definition_construction_stack(JS::HostABI::vm_to_abi(JS::VM::the()), this, ConstructionStackOperation::Push, &element);
}

void CustomElementDefinition::pop_construction_stack()
{
    (void)web_rust_custom_element_definition_construction_stack(JS::HostABI::vm_to_abi(JS::VM::the()), this, ConstructionStackOperation::Pop, nullptr);
}

CustomElementDefinition::ConstructionStackEntry CustomElementDefinition::last_entry_in_construction_stack() const
{
    auto last = web_rust_custom_element_definition_construction_stack(JS::HostABI::vm_to_abi(JS::VM::the()), this, ConstructionStackOperation::Last, nullptr);
    if (last == 0)
        return { .is_empty_stack = true, .element = nullptr };
    if (last == 1)
        return { .is_empty_stack = false, .element = nullptr };
    return { .is_empty_stack = false, .element = reinterpret_cast<DOM::Element*>(last) };
}

void CustomElementDefinition::replace_last_entry_in_construction_stack_with_already_constructed_marker()
{
    (void)web_rust_custom_element_definition_construction_stack(JS::HostABI::vm_to_abi(JS::VM::the()), this, ConstructionStackOperation::ReplaceLastWithAlreadyConstructedMarker, nullptr);
}

}
