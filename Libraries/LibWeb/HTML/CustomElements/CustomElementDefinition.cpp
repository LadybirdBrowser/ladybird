/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/CustomElements/CustomElementDefinition.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/custom_element_registry.rs.
bool web_rust_custom_element_definition_observes_attribute(CustomElementDefinition const*, FlatPtr attribute_name);
}

bool CustomElementDefinition::observes_attribute(Utf16FlyString const& attribute_name) const
{
    return web_rust_custom_element_definition_observes_attribute(this, attribute_name.raw_identity());
}

}
