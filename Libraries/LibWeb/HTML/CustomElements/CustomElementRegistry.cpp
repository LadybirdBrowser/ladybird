/*
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/FunctionObject.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/HTML/CustomElements/CustomElementName.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Namespace.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/custom_element_registry.rs.
CustomElementRegistry* web_rust_custom_element_registry_create_global(JSVM*, DOM::Document*);
bool web_rust_custom_element_registry_is_scoped(CustomElementRegistry const*);
void web_rust_custom_element_registry_append_scoped_document(JSVM*, CustomElementRegistry*, DOM::Document*);
CustomElementDefinition* web_rust_custom_element_registry_definition_with_name_and_local_name(CustomElementRegistry const*, FlatPtr name, FlatPtr local_name);
CustomElementDefinition* web_rust_custom_element_registry_definition_with_constructor(CustomElementRegistry const*, JS::FunctionObject const*);
}

GC::Ref<CustomElementRegistry> CustomElementRegistry::create_global(DOM::Document& document)
{
    return *web_rust_custom_element_registry_create_global(JS::HostABI::vm_to_abi(JS::VM::the()), &document);
}

bool CustomElementRegistry::is_scoped() const
{
    return web_rust_custom_element_registry_is_scoped(this);
}

void CustomElementRegistry::append_scoped_document(GC::Ref<DOM::Document> document)
{
    web_rust_custom_element_registry_append_scoped_document(JS::HostABI::vm_to_abi(JS::VM::the()), this, document.ptr());
}

GC::Ptr<CustomElementDefinition> CustomElementRegistry::get_definition_with_name_and_local_name(Utf16FlyString const& name, Utf16FlyString const& local_name) const
{
    return web_rust_custom_element_registry_definition_with_name_and_local_name(this, name.raw_identity(), local_name.raw_identity());
}

GC::Ptr<CustomElementDefinition> CustomElementRegistry::get_definition_from_new_target(JS::FunctionObject const& new_target) const
{
    return web_rust_custom_element_registry_definition_with_constructor(this, &new_target);
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#look-up-a-custom-element-registry
GC::Ptr<CustomElementRegistry> look_up_a_custom_element_registry(DOM::Node const& node)
{
    // To look up a custom element registry, given a Node object node:
    // 1. If node is an Element object, then return node's custom element registry.
    if (auto* element = as_if<DOM::Element>(node))
        return element->custom_element_registry();

    // 2. If node is a ShadowRoot object, then return node's custom element registry.
    if (auto* shadow_root = as_if<DOM::ShadowRoot>(node))
        return shadow_root->custom_element_registry();

    // 3. If node is a Document object, then return node's custom element registry.
    if (auto* document = as_if<DOM::Document>(node))
        return document->custom_element_registry();

    // 4. Return null.
    return nullptr;
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#look-up-a-custom-element-definition
GC::Ptr<CustomElementDefinition> look_up_a_custom_element_definition(GC::Ptr<CustomElementRegistry> registry, Optional<Utf16FlyString> const& namespace_, Utf16FlyString const& local_name, Optional<Utf16FlyString> const& is)
{
    // 1. If registry is null, then return null.
    if (!registry)
        return nullptr;

    // 2. If namespace is not the HTML namespace, then return null.
    if (namespace_ != Namespace::HTML)
        return nullptr;

    // OPTIMIZATION: Without an `is` value, an ordinary built-in local name cannot match either kind of custom
    //               element definition. Avoid searching the registry for names that cannot be registered.
    if (!is.has_value() && !is_valid_custom_element_name(local_name))
        return nullptr;

    // 3. If registry's custom element definition set contains an item with name and local name both equal to
    //    localName, then return that item.
    if (auto maybe_definition = registry->get_definition_with_name_and_local_name(local_name, local_name))
        return maybe_definition;

    // 4. If registry's custom element definition set contains an item with name equal to is and local name equal to
    //    localName, then return that item.
    // 5. Return null.

    // NB: If `is` has no value, it can never match as custom element definitions always have a name and localName
    //     (i.e. not stored as Optional<String>)
    if (!is.has_value())
        return nullptr;

    return registry->get_definition_with_name_and_local_name(is.value(), local_name);
}

// https://dom.spec.whatwg.org/#is-a-global-custom-element-registry
bool is_a_global_custom_element_registry(GC::Ptr<CustomElementRegistry> registry)
{
    // Null or a CustomElementRegistry object registry is a global custom element registry if registry is non-null and
    // registry’s is scoped is false.
    return registry && !registry->is_scoped();
}

// The steps of the members of CustomElementRegistry that walk the elements of a tree, which the Rust bindings run
// in C++, see Bindings/Rust/src/html/custom_element_registry.rs.
enum class CustomElementRegistrySteps : u8 {
    Upgrade,
    Initialize,
};

static_assert(to_underlying(CustomElementRegistrySteps::Initialize) == 1);

// https://html.spec.whatwg.org/multipage/custom-elements.html#dom-customelementregistry-upgrade
static void upgrade(CustomElementRegistry& registry, DOM::Node& root)
{
    // 1. For each shadow-including inclusive descendant candidate of root, in shadow-including tree order:
    root.for_each_shadow_including_inclusive_descendant([&](DOM::Node& candidate) {
        // 1. If candidate is not an Element node, then continue.
        auto* element = as_if<DOM::Element>(candidate);
        if (!element)
            return TraversalDecision::Continue;

        // 2. If candidate's custom element registry is not this, then continue.
        if (element->custom_element_registry().ptr() != &registry)
            return TraversalDecision::Continue;

        // 3. Try to upgrade candidate.
        element->try_to_upgrade();
        return TraversalDecision::Continue;
    });
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#dom-customelementregistry-initialize
static bool initialize(CustomElementRegistry& registry, DOM::Node& root, bool is_scoped)
{
    // 1. If this's is scoped is false and either root is a Document node or root's node document's custom element
    //    registry is not this, then throw a "NotSupportedError" DOMException.
    if (!is_scoped && (root.is_document() || root.document().custom_element_registry().ptr() != &registry))
        return false;

    // 2. If root is a Document node whose custom element registry is null, then set root's custom element registry to
    //    this.
    if (auto* document = as_if<DOM::Document>(root); document && !document->custom_element_registry())
        document->set_custom_element_registry(&registry);

    // 3. Otherwise, if root is a ShadowRoot node whose custom element registry is null, then set root's custom element
    //    registry to this.
    else if (auto* shadow_root = as_if<DOM::ShadowRoot>(root); shadow_root && !shadow_root->custom_element_registry())
        shadow_root->set_custom_element_registry(&registry);

    // 4. For each inclusive descendant inclusiveDescendant of root, in tree order:
    root.for_each_in_inclusive_subtree([&](auto& inclusive_descendant) {
        // 1. If inclusiveDescendant is not an Element node, then continue.
        auto* element = as_if<DOM::Element>(inclusive_descendant);
        if (!element)
            return TraversalDecision::Continue;

        // 2. If inclusiveDescendant's custom element registry is null:
        if (!element->custom_element_registry()) {
            // 1. Set inclusiveDescendant's custom element registry to this.
            element->set_custom_element_registry(&registry);

            // 2. If this's is scoped is true, then append inclusiveDescendant's node document to this's scoped
            //    document set.
            if (is_scoped)
                registry.append_scoped_document(element->document());
        }

        // 3. If inclusiveDescendant's custom element registry is not this, then continue.
        if (element->custom_element_registry().ptr() != &registry)
            return TraversalDecision::Continue;

        // 4. Try to upgrade inclusiveDescendant.
        element->try_to_upgrade();

        return TraversalDecision::Continue;
    });

    return true;
}

extern "C" {

WEB_API JS::Realm* web_custom_element_registry_relevant_realm(DOM::Document&);
WEB_API bool web_custom_element_registry_is_unknown_html_element(FlatPtr name);
WEB_API bool web_custom_element_registry_steps(CustomElementRegistry&, DOM::Node&, CustomElementRegistrySteps, bool is_scoped);
WEB_API void web_custom_element_registry_upgrade_particular_elements(CustomElementRegistry&, DOM::Document&, CustomElementDefinition&, FlatPtr local_name, FlatPtr name);

JS::Realm* web_custom_element_registry_relevant_realm(DOM::Document& document)
{
    if (auto window = document.window())
        return &HTML::relevant_realm(*window);
    return nullptr;
}

bool web_custom_element_registry_is_unknown_html_element(FlatPtr name)
{
    return DOM::is_unknown_html_element(Utf16FlyString::from_raw(name));
}

// Returns false if initialize() throws a "NotSupportedError" DOMException.
bool web_custom_element_registry_steps(CustomElementRegistry& registry, DOM::Node& root, CustomElementRegistrySteps steps, bool is_scoped)
{
    if (steps == CustomElementRegistrySteps::Upgrade) {
        upgrade(registry, root);
        return true;
    }
    return initialize(registry, root, is_scoped);
}

void web_custom_element_registry_upgrade_particular_elements(CustomElementRegistry& registry, DOM::Document& document, CustomElementDefinition& definition, FlatPtr local_name, FlatPtr name)
{
    Optional<Utf16FlyString> maybe_name;
    if (name != 0)
        maybe_name = Utf16FlyString::from_raw(name);
    document.upgrade_particular_elements(registry, definition, Utf16FlyString::from_raw(local_name), move(maybe_name));
}
}

}
