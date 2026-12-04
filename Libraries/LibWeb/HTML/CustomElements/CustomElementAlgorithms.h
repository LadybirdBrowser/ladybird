/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Forward.h>
#include <LibJS/Forward.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/Export.h>

namespace Web::DOM {

class Document;

}

namespace Web::HTML {

class CustomElementDefinition;
class CustomElementRegistry;

}

namespace JS {

class HostObject;

}

namespace Web::Bindings {

WEB_API void remember_custom_element_definition_prototype(HTML::CustomElementDefinition&, JS::Object&);
WEB_API void set_prototype_from_custom_element_definition_if_needed(DOM::Element&, JS::HostObject& wrapper);

}

// NB: The exports of the Rust bindings that upgrade an element and construct an autonomous custom element, declared on
//     the Rust side in Libraries/LibWeb/Bindings/Rust/src/html/custom_element_algorithms.rs.
extern "C" {
bool web_html_upgrade_an_element_and_report(Web::DOM::Element*, Web::HTML::CustomElementDefinition*);
Web::DOM::Element* web_html_construct_autonomous_custom_element_and_report(Web::DOM::Document*, FlatPtr local_name, FlatPtr prefix, Web::HTML::CustomElementRegistry*, Web::HTML::CustomElementDefinition*);
}
