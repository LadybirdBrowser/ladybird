/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/CSSStyleProperties.h>

namespace Web::CSS {

using Parser::ValueParserFFI::DeclarationBlock;

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/css/css_style_properties.rs.
extern "C" {
DeclarationBlock const* web_css_style_properties_declarations(void const* properties);
void web_css_style_properties_set_property(void* properties, u16 property_id, size_t value);
void web_css_style_properties_set_properties(void* properties, DeclarationBlock const*);
}

DeclarationBlock const* CSSStyleProperties::declarations() const
{
    return web_css_style_properties_declarations(this);
}

void CSSStyleProperties::set_property(PropertyID property_id, Utf16View value)
{
    web_css_style_properties_set_property(this, to_underlying(property_id), Utf16String::from_utf16(value).into_raw());
}

void CSSStyleProperties::set_properties(RustDeclarationBlock const& declarations)
{
    web_css_style_properties_set_properties(this, declarations.handle());
}

}
