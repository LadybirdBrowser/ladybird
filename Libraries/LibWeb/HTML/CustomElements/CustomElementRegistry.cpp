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
}

GC::Ref<CustomElementRegistry> CustomElementRegistry::create_global(DOM::Document& document)
{
    return *web_rust_custom_element_registry_create_global(&document);
}

bool CustomElementRegistry::is_scoped() const
{
    return web_rust_custom_element_registry_is_scoped(this);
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

extern "C" {

WEB_API EnvironmentSettingsObject* web_custom_element_registry_relevant_settings_object(DOM::Document&);
WEB_API bool web_custom_element_registry_is_unknown_html_element(FlatPtr name);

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
}

}
