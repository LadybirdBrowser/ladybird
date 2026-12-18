/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2020-2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/NodeClassHeadersGenerated.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/HTML/CustomElements/CustomElementName.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/Namespace.h>

namespace Web::DOM {

// Whether the class T keeps the initialize_element() of DOM::Element, which does nothing. A class that overrides it, or
// one that derives from a class that does, has an initialize_element() of another type, and one that overrides it out of
// reach of this file is found to override it as well.
template<typename T>
static constexpr bool keeps_initialize_element_of_element = requires {
    requires IsSame<decltype(&T::initialize_element), void (Element::*)()>;
};

template<typename T>
static void construct_element_payload(Node& node, u8 custom_element_state)
{
    if constexpr (IsBaseOf<Element, T> && !__is_abstract(T)) {
        if constexpr (element_class_has_payload<T>) {
            // OPTIMIZATION: The constructor of DOM::Element gives the element the state that libweb_rust gave it again,
            //               so the state is not set once more after the payload is constructed.
            auto& element = GC::CellConstructionHook<T>::construct_payload_over(node, RustMadePrefix { .custom_element_state = custom_element_state });
            // OPTIMIZATION: Most classes with a payload keep it too, such as HTMLInputElement, so the call through the
            //               table of virtual functions, which would do nothing, is left out for them.
            if constexpr (!keeps_initialize_element_of_element<T>)
                static_cast<Element&>(element).initialize_element();
            return;
        }
    }
    VERIFY_NOT_REACHED();
}

// Constructs the payload of a new element, whose prefix libweb_rust made, see Rust/src/dom/element_objects.rs.
void RustFFI::web_dom_construct_element_payload(Node* node, NodeClassId class_id, u8 custom_element_state)
{
    switch (class_id) {
#define __CONSTRUCT_ELEMENT_PAYLOAD(T) \
    case NodeClassTraits<T>::id:       \
        return construct_element_payload<T>(*node, custom_element_state);
        ENUMERATE_NODE_CLASSES(__CONSTRUCT_ELEMENT_PAYLOAD)
#undef __CONSTRUCT_ELEMENT_PAYLOAD
    default:
        VERIFY_NOT_REACHED();
    }
}

// NB: libweb_rust has the lists, see Rust/src/dom/element_interface.rs.
ErrorOr<FixedArray<Utf16FlyString>> valid_local_names_for_given_html_element_interface(StringView html_element_interface_name)
{
    Vector<Utf16FlyString> names;
    RustFFI::rust_dom_valid_local_names_for_given_html_element_interface(html_element_interface_name.bytes(), &names, [](void* context, ReadonlyBytes name) {
        static_cast<Vector<Utf16FlyString>*>(context)->append(Utf16FlyString::from_ascii_without_validation(StringView { name }));
    });
    return FixedArray<Utf16FlyString>::create(names.span());
}

// https://html.spec.whatwg.org/multipage/dom.html#elements-in-the-dom%3Aelement-interface
bool is_unknown_html_element(Utf16FlyString const& tag_name)
{
    // NOTE: This is intentionally case-sensitive.

    // 1. If name is applet, bgsound, blink, isindex, keygen, multicol, nextid, or spacer, then return HTMLUnknownElement.
    if (tag_name.is_one_of(HTML::TagNames::applet, HTML::TagNames::bgsound, HTML::TagNames::blink, HTML::TagNames::isindex, HTML::TagNames::keygen, HTML::TagNames::multicol, HTML::TagNames::nextid, HTML::TagNames::spacer))
        return true;

    // 2. If name is acronym, basefont, big, center, nobr, noembed, noframes, plaintext, rb, rtc, strike, or tt, then return HTMLElement.
    // 3. If name is listing or xmp, then return HTMLPreElement.
    // 4. Otherwise, if this specification defines an interface appropriate for the element type corresponding to the local name name, then return that interface.
    // 5. If other applicable specifications define an appropriate interface for name, then return the interface they define.
    switch (tag_name.raw_identity()) {
#define __ENUMERATE_HTML_TAG(name, tag) case HTML::TagNames::name.raw_identity():
        ENUMERATE_HTML_TAGS
#undef __ENUMERATE_HTML_TAG
        return false;
    }

    // 6. If name is a valid custom element name, then return HTMLElement.
    if (HTML::is_valid_custom_element_name(tag_name))
        return false;

    // 7. Return HTMLUnknownElement.
    return true;
}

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
