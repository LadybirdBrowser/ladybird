/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2020-2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/Namespace.h>

namespace Web::DOM {

// https://dom.spec.whatwg.org/#concept-create-element
// NB: libweb_rust creates the element, see Rust/src/dom/element_factory.rs.
WebIDL::ExceptionOr<GC::Ref<Element>> create_element(Document& document, Utf16FlyString local_name, Optional<Utf16FlyString> namespace_, Optional<Utf16FlyString> prefix, Optional<Utf16FlyString> is_value, bool synchronous_custom_elements_flag, Variant<GC::Ptr<HTML::CustomElementRegistry>, Default> registry)
{
    auto qualified_name = QualifiedName { move(local_name), move(prefix), move(namespace_) };
    auto const* registry_or_null = registry.get_pointer<GC::Ptr<HTML::CustomElementRegistry>>();
    auto* element = RustFFI::rust_dom_create_an_element(&document, qualified_name.identity(), is_value.has_value() ? is_value->raw_identity() : 0,
        synchronous_custom_elements_flag, !registry_or_null, registry_or_null ? registry_or_null->ptr() : nullptr);
    return GC::Ref { static_cast<Element&>(*element) };
}

// NB: The HTML elements that the Rust bindings create by their local name, see Bindings/Rust/src/bindings/dom_node.rs.
enum class HTMLElementLocalName : u8 {
    Audio,
    Body,
    Head,
    Html,
    Image,
    Option,
    Title,
};

extern "C" WEB_API Element* web_dom_create_an_html_element(Document&, HTMLElementLocalName);

// Creates an element given the document, the local name of the element, and the HTML namespace.
// NB: Without an is value and with the synchronous custom elements flag unset, creating an element whose local name is
//     not a valid custom element name cannot throw.
Element* web_dom_create_an_html_element(Document& document, HTMLElementLocalName element)
{
    auto local_name = [&] {
        switch (element) {
        case HTMLElementLocalName::Audio:
            return HTML::TagNames::audio;
        case HTMLElementLocalName::Body:
            return HTML::TagNames::body;
        case HTMLElementLocalName::Head:
            return HTML::TagNames::head;
        case HTMLElementLocalName::Html:
            return HTML::TagNames::html;
        case HTMLElementLocalName::Image:
            return HTML::TagNames::img;
        case HTMLElementLocalName::Option:
            return HTML::TagNames::option;
        case HTMLElementLocalName::Title:
            return HTML::TagNames::title;
        }
        VERIFY_NOT_REACHED();
    }();
    return MUST(create_element(document, local_name, Namespace::HTML)).ptr();
}

}
