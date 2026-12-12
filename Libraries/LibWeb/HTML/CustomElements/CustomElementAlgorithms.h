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

// NB: The export of the Rust bindings that upgrades an element, declared on the Rust side in
//     Libraries/LibWeb/Bindings/Rust/src/html/custom_element_algorithms.rs.
extern "C" {
bool web_html_upgrade_an_element_and_report(Web::DOM::Element*, Web::HTML::CustomElementDefinition*);
}

// What the [HTMLConstructor] steps of an interface need of it, which its generated bindings give the steps, declared on
// the Rust side in Libraries/LibWeb/Bindings/Rust/src/html/html_constructor.rs.
struct HTMLConstructorInterface {
    // The name of the interface, in ASCII.
    char const* name;
    size_t name_length;
    // The Web::Bindings::InterfaceName of the interface.
    u16 interface_name;
    // A new element of the interface in the document, whose namespace is the HTML namespace, whose namespace prefix is
    // null and whose local name is the raw AK::Utf16FlyString `local_name`.
    Web::DOM::Element* (*create_element)(Web::DOM::Document*, FlatPtr local_name);
    // Whether the raw AK::Utf16FlyString `local_name` is a local name of an element that uses the interface as its
    // element interface.
    bool (*is_valid_local_name)(FlatPtr local_name);
};
