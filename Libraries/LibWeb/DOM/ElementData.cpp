/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ElementData.h>
#include <LibWeb/DOM/RustFFI.h>

namespace Web::DOM {

constinit Optional<Utf16FlyString> const ElementData::s_no_id {};
constinit ElementData::NoClasses const ElementData::s_no_classes {};

void ElementData::destroy_data()
{
    // NB: libweb_rust defines this layout (see Rust/src/dom/element_core.rs), which it asserts too.
    static_assert(sizeof(ElementData) == 8 && alignof(ElementData) == 8);
    static_assert(sizeof(Header) == 40 && alignof(Header) == 8);
    static_assert(offsetof(Header, size) == 0);
    static_assert(offsetof(Header, capacity) == 4);
    static_assert(offsetof(Header, reference_count) == 8);
    static_assert(offsetof(Header, inline_declarations_are_shareable) == 12);
    static_assert(offsetof(Header, inline_declarations_were_adopted) == 13);
    // Rust keeps its attribute name facts in these two bytes. C++ never reads them.
    static_assert(offsetof(Header, padding) == 14 && sizeof(Header::padding) == 2);
    static_assert(offsetof(Header, id) == 16);
    static_assert(offsetof(Header, classes) == 24);
    static_assert(offsetof(Header, inline_declarations) == 32);
    static_assert(sizeof(Attribute) == 16 && alignof(Attribute) == 8);
    static_assert(offsetof(Attribute, name) == 0);
    static_assert(offsetof(Attribute, value) == 8);
    static_assert(RustFFI::ELEMENT_DATA_PREFIX_SIZE == 8);

    RustFFI::rust_dom_element_data_destroy(this);
}

size_t ElementData::capacity() const
{
    return m_data ? (m_data->capacity & ~RustFFI::ELEMENT_DATA_HAS_ATTRIBUTE_MAP) : 0;
}

size_t ElementData::allocation_size() const
{
    if (!m_data)
        return 0;
    return (attribute_map_slot() ? RustFFI::ELEMENT_DATA_PREFIX_SIZE : 0) + sizeof(Header) + capacity() * sizeof(Attribute);
}

GC::Member<NamedNodeMap>* ElementData::attribute_map_slot() const
{
    if (!m_data || !(m_data->capacity & RustFFI::ELEMENT_DATA_HAS_ATTRIBUTE_MAP))
        return nullptr;
    // NB: The list keeps the field just before its header.
    return reinterpret_cast<GC::Member<NamedNodeMap>*>(reinterpret_cast<u8*>(m_data) - RustFFI::ELEMENT_DATA_PREFIX_SIZE);
}

}
