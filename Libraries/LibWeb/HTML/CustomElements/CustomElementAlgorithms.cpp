/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <AK/TypeCasts.h>
#include <AK/Vector.h>
#include <LibGC/WeakInlines.h>
#include <LibJS/Runtime/FunctionObject.h>
#include <LibWeb/DOM/Attr.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/NamedNodeMap.h>
#include <LibWeb/HTML/CustomElements/CustomElementAlgorithms.h>
#include <LibWeb/HTML/CustomElements/CustomElementDefinition.h>
#include <LibWeb/HTML/CustomElements/CustomElementReactionNames.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/Scripting/SimilarOriginWindowAgent.h>
#include <LibWeb/Namespace.h>

namespace Web::Bindings {

struct CustomElementDefinitionPrototypeCacheEntry {
    GC::Weak<HTML::CustomElementDefinition> definition;
    GC::Weak<JS::Object> prototype;
};

static Vector<CustomElementDefinitionPrototypeCacheEntry>& custom_element_definition_prototype_cache()
{
    static NeverDestroyed<Vector<CustomElementDefinitionPrototypeCacheEntry>> cache;
    return *cache;
}

static void prune_custom_element_definition_prototype_cache()
{
    custom_element_definition_prototype_cache().remove_all_matching([](auto const& entry) {
        return !entry.definition || !entry.prototype;
    });
}

void remember_custom_element_definition_prototype(HTML::CustomElementDefinition& definition, JS::Object& prototype)
{
    auto& cache = custom_element_definition_prototype_cache();
    prune_custom_element_definition_prototype_cache();

    for (auto& entry : cache) {
        if (entry.definition.ptr().ptr() == &definition && entry.prototype && &entry.prototype->shape().realm() == &prototype.shape().realm()) {
            entry.prototype = prototype;
            return;
        }
    }

    cache.append({ definition, prototype });
}

static GC::Ptr<JS::Object> custom_element_definition_prototype(HTML::CustomElementDefinition& definition, JS::Realm& realm)
{
    prune_custom_element_definition_prototype_cache();

    for (auto const& entry : custom_element_definition_prototype_cache()) {
        if (entry.definition.ptr().ptr() == &definition && entry.prototype && &entry.prototype->shape().realm() == &realm)
            return entry.prototype.ptr();
    }

    return nullptr;
}

void set_prototype_from_custom_element_definition_if_needed(DOM::Element& element, JS::HostObject& wrapper)
{
    if (!element.is_custom())
        return;

    auto definition = element.custom_element_definition();
    if (!definition)
        return;

    auto prototype = custom_element_definition_prototype(*definition, wrapper.shape().realm());
    if (!prototype)
        return;

    auto did_set_prototype = MUST(wrapper.internal_set_prototype_of(prototype.ptr()));
    VERIFY(did_set_prototype);
}

}

// NB: The exports for the steps of upgrading an element and of constructing an autonomous custom element that only
//     change the state of the elements, declared on the Rust side in
//     Libraries/LibWeb/Bindings/Rust/src/html/custom_element_algorithms.rs.
namespace Web::HTML {

enum class AutonomousCustomElementCheck : u8 {
    Passed,
    HasAttributes,
    HasChildren,
    HasParent,
    InOtherDocument,
    HasOtherLocalName,
};

// NB: custom_element_algorithms.rs numbers the checks in this order.
static_assert(to_underlying(AutonomousCustomElementCheck::HasOtherLocalName) == 5);

extern "C" {

WEB_API bool web_html_custom_element_upgrade_begin(DOM::Element*, CustomElementDefinition*);
WEB_API CustomElementRegistry* web_html_element_custom_element_registry(DOM::Element*);
WEB_API SimilarOriginWindowAgent* web_html_set_active_custom_element_constructor(DOM::Node*, JS::FunctionObject* constructor, CustomElementRegistry*);
WEB_API void web_html_remove_active_custom_element_constructor(SimilarOriginWindowAgent*, JS::FunctionObject* constructor);
WEB_API void web_html_set_custom_element_state_precustomized(DOM::Element*);
WEB_API void* web_html_document_relevant_realm(DOM::Document*);
WEB_API DOM::Document* web_html_node_document(DOM::Node*);
WEB_API void web_html_custom_element_upgrade_failed(DOM::Element*);
WEB_API void web_html_custom_element_upgrade_finish(DOM::Element*);
WEB_API AutonomousCustomElementCheck web_html_finish_constructing_autonomous_custom_element(DOM::Element*, DOM::Document*, FlatPtr local_name, FlatPtr prefix, CustomElementRegistry*);

// Steps 1 to 5 of https://html.spec.whatwg.org/multipage/custom-elements.html#concept-upgrade-an-element
bool web_html_custom_element_upgrade_begin(DOM::Element* element, CustomElementDefinition* custom_element_definition)
{
    // 1. If element's custom element state is not "undefined" or "uncustomized", then return.
    if (!element->can_upgrade_custom_element())
        return false;

    // 2. Set element's custom element definition to definition.
    element->set_custom_element_definition(custom_element_definition);

    // 3. Set element's custom element state to "failed".
    element->set_custom_element_state(DOM::CustomElementState::Failed);

    // 4. For each attribute in element's attribute list, in order, enqueue a custom element callback reaction with
    //    element, callback name "attributeChangedCallback", and « attribute's local name, null, attribute's value,
    //    attribute's namespace ».
    if (auto attributes = element->attributes()) {
        for (size_t attribute_index = 0; attribute_index < attributes->length(); ++attribute_index) {
            auto attribute = attributes->item(attribute_index);
            VERIFY(attribute);

            element->enqueue_an_attribute_changed_callback_reaction(attribute->local_name(), {}, attribute->value(), attribute->namespace_uri());
        }
    }

    // 5. If element is connected, then enqueue a custom element callback reaction with element, callback name
    //    "connectedCallback", and « ».
    if (element->is_connected())
        element->enqueue_a_custom_element_callback_reaction(CustomElementReactionNames::connectedCallback);

    return true;
}

CustomElementRegistry* web_html_element_custom_element_registry(DOM::Element* element)
{
    return element->custom_element_registry().ptr();
}

SimilarOriginWindowAgent* web_html_set_active_custom_element_constructor(DOM::Node* node, JS::FunctionObject* constructor, CustomElementRegistry* registry)
{
    auto& surrounding_agent = relevant_similar_origin_window_agent(*node);
    surrounding_agent.active_custom_element_constructor_map.set(*constructor, registry);
    return &surrounding_agent;
}

void web_html_remove_active_custom_element_constructor(SimilarOriginWindowAgent* surrounding_agent, JS::FunctionObject* constructor)
{
    surrounding_agent->active_custom_element_constructor_map.remove(*constructor);
}

void web_html_set_custom_element_state_precustomized(DOM::Element* element)
{
    element->set_custom_element_state(DOM::CustomElementState::Precustomized);
}

void* web_html_document_relevant_realm(DOM::Document* document)
{
    return &document->relevant_settings_object().realm();
}

DOM::Document* web_html_node_document(DOM::Node* node)
{
    return &node->document();
}

void web_html_custom_element_upgrade_failed(DOM::Element* element)
{
    // 1. Set element's custom element definition to null.
    element->set_custom_element_definition(nullptr);

    // 2. Empty element's custom element reaction queue.
    element->clear_custom_element_reaction_queue();
}

// Steps 10 and 11 of https://html.spec.whatwg.org/multipage/custom-elements.html#concept-upgrade-an-element
void web_html_custom_element_upgrade_finish(DOM::Element* element)
{
    // 10. If element is a form-associated custom element, then:
    if (auto* html_element = as_if<HTMLElement>(element); html_element && html_element->is_form_associated_custom_element()) {
        // 1. Reset the form owner of element.
        // FIXME: If element is associated with a form element, then enqueue a custom element callback reaction with element, callback name "formAssociatedCallback", and « the associated form ».
        // AD-HOC: We don't do the second part of this step here, because it's inside reset_form_owner.
        DOM::RustFFI::rust_html_reset_form_owner(html_element);

        // 2. If element is disabled, then enqueue a custom element callback reaction with element, callback name "formDisabledCallback", and « true ».
        DOM::RustFFI::rust_html_update_face_disabled_state(html_element);
    }

    // 11. Set element's custom element state to "custom".
    element->set_custom_element_state(DOM::CustomElementState::Custom);
}

// Steps 5.1.3.3 to 5.1.3.11 of https://dom.spec.whatwg.org/#concept-create-element
AutonomousCustomElementCheck web_html_finish_constructing_autonomous_custom_element(DOM::Element* element, DOM::Document* document, FlatPtr local_name, FlatPtr prefix, CustomElementRegistry* registry)
{
    auto& result = as<HTMLElement>(*element);

    // 3. Assert: result’s namespace is the HTML namespace.
    // NB: IDL enforces that result is an HTMLElement object, which all use the HTML namespace.
    VERIFY(result.namespace_uri() == Namespace::HTML);

    // 4. If result’s attribute list is not empty, then throw a "NotSupportedError" DOMException.
    if (result.has_attributes())
        return AutonomousCustomElementCheck::HasAttributes;

    // 5. If result has children, then throw a "NotSupportedError" DOMException.
    if (result.has_children())
        return AutonomousCustomElementCheck::HasChildren;

    // 6. If result’s parent is not null, then throw a "NotSupportedError" DOMException.
    if (result.parent())
        return AutonomousCustomElementCheck::HasParent;

    // 7. If result’s node document is not document, then throw a "NotSupportedError" DOMException.
    if (&result.document() != document)
        return AutonomousCustomElementCheck::InOtherDocument;

    // 8. If result’s local name is not equal to localName, then throw a "NotSupportedError" DOMException.
    if (result.local_name().raw_identity() != local_name)
        return AutonomousCustomElementCheck::HasOtherLocalName;

    // 9. Set result’s namespace prefix to prefix.
    result.set_prefix(prefix ? Optional<Utf16FlyString> { Utf16FlyString::from_raw(prefix) } : Optional<Utf16FlyString> {});

    // 10. Set result’s is value to null.
    result.set_is_value(Optional<Utf16FlyString> {});

    // 11. Set result’s custom element registry to registry.
    result.set_custom_element_registry(registry);

    return AutonomousCustomElementCheck::Passed;
}
}

}
