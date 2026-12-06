/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/FixedArray.h>
#include <AK/Utf16View.h>
#include <LibGC/Heap.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ElementLayout.h>
#include <LibWeb/Export.h>

namespace Web::DOM {

WEB_API ErrorOr<FixedArray<Utf16FlyString>> valid_local_names_for_given_html_element_interface(StringView html_element_interface_name);
bool is_unknown_html_element(Utf16FlyString const& tag_name);

// What making an HTML element with a given local name takes: its name and the class of its element interface.
struct HTMLElementInterface {
    QualifiedName qualified_name;
    NodeClassId class_id;
};

// The element interface for `local_name` in the HTML namespace.
// NB: A caller that makes many elements with the same name finds this once, and then makes each element from it.
WEB_API HTMLElementInterface html_element_interface_for(Utf16FlyString const& local_name);

// A new element of the class T with the node document `document` and the name `qualified_name`, as T's constructor
// makes it. libweb_rust allocates every element (see Rust/src/dom/element_objects.rs), and makes it whole, or makes its
// prefix, over which C++ then constructs the payload of T.
template<typename T>
GC::Ref<T> allocate_element(Document& document, QualifiedName const& qualified_name)
{
    auto& element = *RustFFI::rust_dom_create_element(&document, NodeClassTraits<T>::id, qualified_name.identity(), 0, to_underlying(CustomElementState::Undefined));
    if constexpr (element_class_has_payload<T>)
        return GC::CellConstructionHook<T>::construct_payload(element);
    else
        return static_cast<T&>(element);
}

// The custom element registry that creating an element gives a new element of a document, and whether that is the
// document's registry and a global one, which the element then has a flag for in place of keeping the registry.
struct NewElementRegistry {
    GC::Ptr<HTML::CustomElementRegistry> registry;
    bool is_global_registry_of_document { false };
};

// NB: A caller that makes many elements with the same registry finds this once, and then makes each element with it.
WEB_API NewElementRegistry new_element_registry(Document const&, GC::Ptr<HTML::CustomElementRegistry>);

// https://dom.spec.whatwg.org/#concept-create-element
// NB: This is "create an element" for an element in the HTML namespace without a prefix or an is value, whose local
//     name is not a valid custom element name, so that no custom element definition applies to it.
WEB_API GC::Ref<Element> create_uncustomized_html_element(Document&, HTMLElementInterface const&, NewElementRegistry const&);

struct Default { };

WEB_API WebIDL::ExceptionOr<GC::Ref<Element>> create_element(Document&, Utf16FlyString local_name, Optional<Utf16FlyString> namespace_, Optional<Utf16FlyString> prefix = {}, Optional<Utf16FlyString> is = Optional<Utf16FlyString> {}, bool synchronous_custom_elements_flag = false, Variant<GC::Ptr<HTML::CustomElementRegistry>, Default> registry = Default {});

}
