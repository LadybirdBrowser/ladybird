/*
 * Copyright (c) 2018-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, networkException <networkexception@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/DOMTokenList.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/HTMLScriptElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/TrustedTypes/RequireTrustedTypesForDirective.h>
#include <LibWeb/TrustedTypes/TrustedTypePolicy.h>

namespace Web::HTML {

HTMLScriptElement::HTMLScriptElement(DOM::RustMadePrefix prefix)
    : HTMLElement(prefix)
{
}

HTMLScriptElement::~HTMLScriptElement() = default;

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#blocking-attribute
GC::Ref<DOM::DOMTokenList> HTMLScriptElement::blocking()
{
    if (!m_blocking)
        m_blocking = DOM::DOMTokenList::create(*this, AttributeNames::blocking);
    return *m_blocking;
}

void HTMLScriptElement::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_blocking);
    visit_script_element_edges(visitor);
}

void HTMLScriptElement::adopted_from(DOM::Document& old_document)
{
    Base::adopted_from(old_document);
    retarget_script_load_event_delayer(document());
}

void HTMLScriptElement::attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    Base::attribute_changed(name, old_value, value, namespace_);
    if (!namespace_.has_value() && name == AttributeNames::blocking && m_blocking)
        m_blocking->associated_attribute_changed(value);

    if (!namespace_.has_value() && name == HTML::AttributeNames::crossorigin) {
        m_crossorigin = cors_setting_attribute_from_keyword(value.map([](auto const& value) { return value.utf16_view(); }));
    } else if (!namespace_.has_value() && name == HTML::AttributeNames::referrerpolicy) {
        m_referrer_policy = ReferrerPolicy::from_string(value.has_value() ? value->utf16_view() : u""sv).value_or(ReferrerPolicy::ReferrerPolicy::EmptyString);
    } else if (name == HTML::AttributeNames::src) {
        // https://html.spec.whatwg.org/multipage/scripting.html#script-processing-model:concept-element-attributes-change-ext
        // 1. If namespace is not null, then return.
        if (namespace_.has_value())
            return;

        // 2. If localName is src, value is not null, and element is connected, then run the script HTML element
        //    post-connection steps, given element.
        if (value.has_value() && is_connected())
            post_connection();
    }

    script_element_attribute_changed(name);
}

void HTMLScriptElement::children_changed(ChildrenChangedMetadata const& metadata)
{
    Base::children_changed(metadata);
    script_element_children_changed(metadata);
}

void HTMLScriptElement::post_connection()
{
    script_element_post_connection();
}

// The setters of HTMLScriptElement that set the script text, as web_html_script_element_set_script_text() takes them.
enum class ScriptTextSetter : u8 {
    Text,
    TextContent,
    InnerText,
};

extern "C" {
// NB: The Rust bindings of HTMLScriptElement call this, see Bindings/Rust/src/html/html_script_element.rs, with the
//     value that getting the Trusted Type compliant string gave.
WEB_API void web_html_script_element_set_script_text(HTMLScriptElement*, ScriptTextSetter, FlatPtr value);
}

void web_html_script_element_set_script_text(HTMLScriptElement* element, ScriptTextSetter setter, FlatPtr raw_value)
{
    auto value = Utf16String::from_raw(raw_value);

    // NB: These are steps 2 and 3 of each setter, whose spec text the Rust bindings have.
    element->set_string_text(value);
    switch (setter) {
    case ScriptTextSetter::Text:
    case ScriptTextSetter::TextContent:
        element->string_replace_all(move(value));
        return;
    case ScriptTextSetter::InnerText:
        element->HTMLElement::set_inner_text(value);
        return;
    }
    VERIFY_NOT_REACHED();
}

WebIDL::ExceptionOr<void> HTMLScriptElement::cloned(Node& copy, bool subtree) const
{
    TRY(Base::cloned(copy, subtree));
    script_element_cloned(as<HTMLScriptElement>(copy));
    return {};
}

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#implicitly-potentially-render-blocking
bool HTMLScriptElement::is_implicitly_potentially_render_blocking() const
{
    // A script element el is implicitly potentially render-blocking if el's type is "classic", el is parser-inserted, and el does not have an async or defer attribute.
    return script_type() == ScriptType::Classic && is_parser_inserted() && !has_attribute(AttributeNames::async) && !has_attribute(AttributeNames::defer);
}

bool HTMLScriptElement::has_source_attribute() const
{
    return has_attribute_ns({}, AttributeNames::src);
}

Utf16String HTMLScriptElement::source_attribute_value()
{
    return get_attribute_ns({}, AttributeNames::src).value_or({});
}

Optional<Utf16String> HTMLScriptElement::language_attribute_value() const
{
    return attribute(AttributeNames::language);
}

Optional<Utf16String> HTMLScriptElement::charset_attribute_value() const
{
    return attribute(AttributeNames::charset);
}

Optional<Utf16String> HTMLScriptElement::event_attribute_value() const
{
    return attribute(AttributeNames::event);
}

Optional<Utf16String> HTMLScriptElement::for_attribute_value() const
{
    return attribute(AttributeNames::for_);
}

bool HTMLScriptElement::has_defer_attribute() const
{
    return has_attribute(AttributeNames::defer);
}

bool HTMLScriptElement::has_nomodule_attribute() const
{
    return has_attribute(AttributeNames::nomodule);
}

ScriptElementFetchAttributes HTMLScriptElement::fetch_attributes() const
{
    return {
        .crossorigin = m_crossorigin,
        .cryptographic_nonce = nonce(),
        .integrity = get_attribute_ns({}, AttributeNames::integrity),
        .referrer_policy = m_referrer_policy,
        .fetch_priority = Fetch::Infrastructure::request_priority_from_string(attribute(AttributeNames::fetchpriority).value_or({})).value_or(Fetch::Infrastructure::Request::Priority::Auto),
        .parser_inserted = is_parser_inserted(),
    };
}

}
