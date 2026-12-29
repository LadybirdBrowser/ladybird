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
}

GC::Ref<CustomElementRegistry> CustomElementRegistry::create_global(DOM::Document& document)
{
    return *web_rust_custom_element_registry_create_global(&document);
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
