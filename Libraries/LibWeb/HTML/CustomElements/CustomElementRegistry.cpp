/*
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/custom_element_registry.rs.
CustomElementRegistry* web_rust_custom_element_registry_create_global(DOM::Document*);
bool web_rust_custom_element_registry_is_scoped(CustomElementRegistry const*);
void web_rust_custom_element_registry_append_scoped_document(CustomElementRegistry*, DOM::Document*);
}

GC::Ref<CustomElementRegistry> CustomElementRegistry::create_global(DOM::Document& document)
{
    return *web_rust_custom_element_registry_create_global(&document);
}

bool CustomElementRegistry::is_scoped() const
{
    return web_rust_custom_element_registry_is_scoped(this);
}

void CustomElementRegistry::append_scoped_document(GC::Ref<DOM::Document> document)
{
    web_rust_custom_element_registry_append_scoped_document(this, document.ptr());
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#look-up-a-custom-element-registry
// NB: libweb_rust looks the registry up, see Rust/src/html/custom_element_registry.rs.
GC::Ptr<CustomElementRegistry> look_up_a_custom_element_registry(DOM::Node const& node)
{
    return DOM::RustFFI::rust_html_look_up_a_custom_element_registry(&node);
}

// https://html.spec.whatwg.org/multipage/custom-elements.html#look-up-a-custom-element-definition
// NB: libweb_rust looks the definition up, see Rust/src/html/custom_element_registry.rs.
GC::Ptr<CustomElementDefinition> look_up_a_custom_element_definition(DOM::Element const& element, Optional<Utf16FlyString> const& is)
{
    return DOM::RustFFI::rust_html_look_up_a_custom_element_definition(element.custom_element_registry().ptr(), element.qualified_name_identity(), is.has_value() ? is->raw_identity() : 0);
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

            // 2. Set inclusiveDescendant's keep custom element registry null to false.
            element->set_keep_custom_element_registry_null(false);

            // 3. If this's is scoped is true, then append inclusiveDescendant's node document to this's scoped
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

WEB_API EnvironmentSettingsObject* web_custom_element_registry_relevant_settings_object(DOM::Document&);
WEB_API bool web_custom_element_registry_is_unknown_html_element(FlatPtr name);
WEB_API bool web_custom_element_registry_steps(CustomElementRegistry&, DOM::Node&, CustomElementRegistrySteps, bool is_scoped);
WEB_API void web_custom_element_registry_upgrade_particular_elements(CustomElementRegistry&, DOM::Document&, CustomElementDefinition&, FlatPtr local_name, FlatPtr name);

EnvironmentSettingsObject* web_custom_element_registry_relevant_settings_object(DOM::Document& document)
{
    if (auto window = document.window())
        return &window->relevant_settings_object();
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
