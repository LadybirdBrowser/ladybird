/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023-2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/CSSStyleDeclaration.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>

namespace Web::CSS {

#if ARCH(X86_64) && !defined(AK_OS_WINDOWS)
static_assert(sizeof(CSSStyleDeclaration) == 48);
#endif

GC_DEFINE_ALLOCATOR(CSSStyleDeclaration);

CSSStyleDeclaration::CSSStyleDeclaration(Computed computed)
    : m_computed(computed == Computed::Yes)
{
}

void CSSStyleDeclaration::set_owner(Bindings::InterfaceName interface_name, Bindings::RustInterfaceCell& owner)
{
    VERIFY(!m_rust_owner);
    m_rust_owner_interface_name = interface_name;
    m_rust_owner = owner;
}

Bindings::RustInterfaceCell& CSSStyleDeclaration::ensure_owner()
{
    if (!m_rust_owner)
        create_owner();
    return *m_rust_owner;
}

Bindings::RustInterfaceCell* CSSStyleDeclaration::rust_interface_owner(Bindings::InterfaceName& interface_name)
{
    auto& owner = ensure_owner();
    interface_name = m_rust_owner_interface_name;
    return &owner;
}

void CSSStyleDeclaration::prepare_to_update_style_attribute()
{
    VERIFY(!is_computed());
    if (!owner_node().has_value()) {
        if (auto rule = parent_rule())
            flush_deferred_style_change_events_for_rule(*rule);
        return;
    }

    // OPTIMIZATION: A geometry read can leave paint-only selector facts pending. An inline
    //               declaration is not a replayable fact, so consume the boundary while the old
    //               declaration block is still authoritative.
    owner_node()->element().document().flush_deferred_style_change_event();
    owner_node()->element().prepare_for_inline_style_change();
}

// https://drafts.csswg.org/cssom/#update-style-attribute-for
void CSSStyleDeclaration::update_style_attribute()
{
    // 1. Assert: declaration block’s computed flag is unset.
    VERIFY(!is_computed());

    // 2. Let owner node be declaration block’s owner node.
    // 3. If owner node is null, then return.
    if (!owner_node().has_value())
        return;

    auto& element = owner_node()->element();
    // OPTIMIZATION: Keep the parsed declaration block authoritative and serialize it only when
    //               something observes the textual attribute value.
    if (element.can_defer_inline_style_attribute_update()) {
        element.did_update_inline_style();
        return;
    }

    // 4. Set declaration block’s updating flag.
    set_is_updating(true);

    // 5. Set an attribute value for owner node using "style" and the result of serializing declaration block.
    element.set_attribute_value(HTML::AttributeNames::style, serialized());

    // 6. Unset declaration block’s updating flag.
    set_is_updating(false);
}

void CSSStyleDeclaration::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_parent_rule);
    visitor.visit(m_owner_element);
    visitor.visit(m_rust_owner);
}

GC::Ptr<DOM::Element> CSSStyleDeclaration::view_transition_tree_element() const
{
    return as_if<DOM::Element>(DOM::RustFFI::rust_dom_view_transition_tree_element(m_owner_element.ptr(), to_underlying(*m_owner_pseudo_element), owner_name_argument().raw_identity()));
}

void CSSStyleDeclaration::set_owner_node(Optional<DOM::AbstractElement> owner_node)
{
    if (!owner_node.has_value()) {
        m_owner_element = nullptr;
        m_owner_pseudo_element = {};
        return;
    }
    m_owner_element = owner_node->element();
    m_owner_pseudo_element = owner_node->pseudo_element();
}

// Declared on the Rust side in Libraries/LibWeb/Bindings/Rust/src/css/css_style_declaration.rs and css_rule.rs.
extern "C" {
void web_css_declaration_set_owner(void* declaration, u16 interface_name, void* owner);
void* web_css_declaration_owner(void* declaration);
FlatPtr web_css_style_properties_get_by_id(void* declaration, u16 property_id);
size_t web_css_declaration_length(void* declaration);
FlatPtr web_css_declaration_item(void* declaration, size_t index);
FlatPtr web_css_declaration_get_property_value(void* declaration, FlatPtr property);
void* web_css_declaration_parent_rule(void* declaration);
void web_css_declaration_prepare_change(void* declaration);
void web_css_declaration_changed(void* declaration);
void web_css_declaration_set_css_text(void* declaration, FlatPtr text);
}

static CSSStyleProperties& properties_from_cell(void* cell)
{
    return *static_cast<CSSStyleProperties*>(static_cast<GC::Cell*>(cell));
}

void web_css_declaration_set_owner(void* declaration, u16 interface_name, void* owner)
{
    properties_from_cell(declaration).set_owner(static_cast<Bindings::InterfaceName>(interface_name), *static_cast<Bindings::RustInterfaceCell*>(owner));
}

void* web_css_declaration_owner(void* declaration)
{
    return &properties_from_cell(declaration).ensure_owner();
}

FlatPtr web_css_style_properties_get_by_id(void* declaration, u16 property_id)
{
    return properties_from_cell(declaration).get_property_value(static_cast<PropertyID>(property_id)).into_raw();
}

size_t web_css_declaration_length(void* declaration)
{
    return properties_from_cell(declaration).length();
}

FlatPtr web_css_declaration_item(void* declaration, size_t index)
{
    return properties_from_cell(declaration).item(index).into_raw();
}

FlatPtr web_css_declaration_get_property_value(void* declaration, FlatPtr property)
{
    return properties_from_cell(declaration).get_property_value(Utf16FlyString { Utf16String::adopt_raw(property) }).into_raw();
}

void* web_css_declaration_parent_rule(void* declaration)
{
    return properties_from_cell(declaration).parent_rule().ptr();
}

void web_css_declaration_prepare_change(void* declaration)
{
    properties_from_cell(declaration).prepare_to_update_style_attribute();
}

void web_css_declaration_changed(void* declaration)
{
    properties_from_cell(declaration).declarations_changed();
}

void web_css_declaration_set_css_text(void* declaration, FlatPtr text)
{
    properties_from_cell(declaration).set_declarations_from_text(Utf16String::adopt_raw(text));
}

}
