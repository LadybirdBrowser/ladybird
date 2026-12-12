/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/CustomElements/CustomElementAlgorithms.h>
#include <LibWeb/HTML/CustomElements/CustomElementDefinition.h>

namespace Web::Bindings {

GC::Ptr<HTML::CustomElementDefinition> custom_element_definition_of_custom_element(DOM::Element const& element)
{
    if (!element.is_custom())
        return nullptr;
    return element.custom_element_definition();
}

}

// NB: What the steps of upgrading an element and of constructing an autonomous custom element ask of nodes, declared on
//     the Rust side in Libraries/LibWeb/Bindings/Rust/src/html/custom_element_algorithms.rs.
namespace Web::HTML {

extern "C" {

WEB_API EnvironmentSettingsObject* web_html_document_relevant_settings_object(DOM::Document*);
WEB_API DOM::Document* web_html_node_document(DOM::Node*);

EnvironmentSettingsObject* web_html_document_relevant_settings_object(DOM::Document* document)
{
    return &document->relevant_settings_object();
}

DOM::Document* web_html_node_document(DOM::Node* node)
{
    return &node->document();
}
}

}
