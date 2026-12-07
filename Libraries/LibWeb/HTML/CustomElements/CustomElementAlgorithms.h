/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Forward.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/Export.h>

namespace Web::DOM {

class Document;

}

namespace Web::HTML {

class CustomElementDefinition;
class CustomElementRegistry;

}

// NB: The exports of the Rust bindings that upgrade an element and construct an autonomous custom element, declared on
//     the Rust side in Libraries/LibWeb/Bindings/Rust/src/html/custom_element_algorithms.rs.
extern "C" {
bool web_html_upgrade_an_element_and_report(Web::DOM::Element*, Web::HTML::CustomElementDefinition*);
Web::DOM::Element* web_html_construct_autonomous_custom_element_and_report(Web::DOM::Document*, FlatPtr local_name, FlatPtr prefix, Web::HTML::CustomElementRegistry*, Web::HTML::CustomElementDefinition*);
}

// NB: The export of the Rust bindings that remembers the prototype that the constructor of a custom element definition
//     gave its element, for new wrappers of its elements in the realm of the prototype, declared on the Rust side in
//     Libraries/LibWeb/Bindings/Rust/src/bindings/custom_element_prototype.rs.
extern "C" void web_rust_remember_custom_element_definition_prototype(Web::HTML::CustomElementDefinition*, void* prototype);

// NB: The export of the Rust bindings that takes the registry of NewTarget, a function object, out of the active
//     custom element constructor map of the surrounding agent, declared on the Rust side in
//     Libraries/LibWeb/Bindings/Rust/src/html/custom_element_algorithms.rs.
extern "C" Web::HTML::CustomElementRegistry* web_rust_take_active_custom_element_constructor_registry(void* new_target);

// NB: The export of the Rust bindings that finds the definition in the custom element definition set of the registry
//     whose constructor is NewTarget, a function object, declared on the Rust side in
//     Libraries/LibWeb/Bindings/Rust/src/html/custom_element_registry.rs.
extern "C" Web::HTML::CustomElementDefinition* web_rust_custom_element_registry_definition_with_constructor(Web::HTML::CustomElementRegistry const*, void* new_target);
