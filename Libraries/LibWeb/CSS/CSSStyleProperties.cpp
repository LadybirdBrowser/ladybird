/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/DOM/Element.h>

namespace Web::CSS {

using Parser::ValueParserFFI::DeclarationBlock;

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/css/css_style_properties.rs.
extern "C" {
void* web_css_style_properties_create(void* element, DeclarationBlock*);
DeclarationBlock const* web_css_style_properties_declarations(void const* properties);
bool web_css_style_properties_is_updating(void const* properties);
void web_css_style_properties_set_property(void* properties, u16 property_id, size_t value);
void web_css_style_properties_set_properties(void* properties, DeclarationBlock const*);
void web_css_style_properties_set_declarations(void* properties, DeclarationBlock const*);
void web_css_style_properties_set_declarations_from_text(void* properties, size_t text);
}

GC::Ref<CSSStyleProperties> CSSStyleProperties::create(DOM::Element& element, RustDeclarationBlock declarations)
{
    return *static_cast<CSSStyleProperties*>(web_css_style_properties_create(static_cast<GC::Cell*>(&element), move(declarations).leak_handle()));
}

DeclarationBlock const* CSSStyleProperties::declarations() const
{
    return web_css_style_properties_declarations(this);
}

bool CSSStyleProperties::is_updating() const
{
    return web_css_style_properties_is_updating(this);
}

void CSSStyleProperties::set_property(PropertyID property_id, Utf16View value)
{
    web_css_style_properties_set_property(this, to_underlying(property_id), Utf16String::from_utf16(value).into_raw());
}

void CSSStyleProperties::set_properties(RustDeclarationBlock const& declarations)
{
    web_css_style_properties_set_properties(this, declarations.handle());
}

void CSSStyleProperties::set_declarations(DeclarationBlock const& declarations)
{
    web_css_style_properties_set_declarations(this, &declarations);
}

void CSSStyleProperties::set_declarations_from_text(Utf16View text)
{
    web_css_style_properties_set_declarations_from_text(this, Utf16String::from_utf16(text).into_raw());
}

}
