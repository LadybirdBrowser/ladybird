/*
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/custom_element_registry.rs.
CustomElementRegistry* web_rust_custom_element_registry_create_global(DOM::Document*);
}

GC::Ref<CustomElementRegistry> CustomElementRegistry::create_global(DOM::Document& document)
{
    return *web_rust_custom_element_registry_create_global(&document);
}

}
