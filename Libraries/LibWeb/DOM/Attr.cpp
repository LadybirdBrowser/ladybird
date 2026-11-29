/*
 * Copyright (c) 2021, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2025, Miguel Sacristán Izcue <miguel_tete17@hotmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Attr.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>

namespace Web::DOM {

static_assert(is_shell_of_rust_object<Attr, RustFFI::AttrObject>);

GC::Ref<Attr> Attr::create(Document& document, Utf16FlyString local_name, Utf16String value, GC::Ptr<Element> owner_element)
{
    return create(document, QualifiedName(move(local_name), Optional<Utf16FlyString> {}, Optional<Utf16FlyString> {}), move(value), owner_element);
}

GC::Ref<Attr> Attr::create(Document& document, QualifiedName const& qualified_name, Utf16String value, GC::Ptr<Element> owner_element)
{
    return static_cast<Attr&>(*RustFFI::rust_dom_create_attr(&document, qualified_name.identity(), move(value).into_raw(), owner_element.ptr()));
}

Attr::Attr(VtableProbe probe)
    : Node(probe)
    , m_attr_core { .qualified_name = QualifiedName(probe), .value = {}, .owner_element = {} }
{
    // NB: libweb_rust reads an Attr node as the AttrPrefix it starts with.
    static_assert(sizeof(Attr) == sizeof(RustFFI::AttrPrefix));
    static_assert(offsetof(Attr, m_attr_core) == offsetof(RustFFI::AttrPrefix, core));

    // NB: The fields libweb_rust reads start after all of the base class, where every C++ ABI places them, and not in
    //     its tail padding, where only the Itanium ABI could.
    static_assert(offsetof(Attr, m_attr_core) >= sizeof(Node));
}

Element* Attr::owner_element()
{
    return m_attr_core.owner_element.ptr();
}

Element const* Attr::owner_element() const
{
    return m_attr_core.owner_element.ptr();
}

// https://dom.spec.whatwg.org/#concept-attribute-value
Utf16String Attr::value() const
{
    // NB: libweb_rust reads it from the element's attribute list while the Attr node has an element, see
    //     Rust/src/dom/attr.rs.
    return Utf16String::adopt_raw(RustFFI::rust_dom_attr_value(this));
}

// https://dom.spec.whatwg.org/#set-an-existing-attribute-value
WebIDL::ExceptionOr<void> Attr::set_value(Utf16String value)
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/attr.rs, and calls RustAttributeHooks for the Trusted Types
    //     steps, which can throw.
    RustFFI::HookException exception {};
    if (!RustFFI::rust_dom_set_an_existing_attribute_value(this, move(value).into_raw(), &exception))
        return take_hook_exception(exception);
    return {};
}

}
