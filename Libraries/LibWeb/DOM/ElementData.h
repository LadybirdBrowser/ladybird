/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/Span.h>
#include <AK/Utf16String.h>
#include <LibGC/Ptr.h>
#include <LibWeb/DOM/QualifiedName.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::DOM {

// What an element has from its attributes, as ElementCore holds it: a pointer to one allocation with the element's ID,
// its classes, the declarations of its style attribute and its attributes, in order, or null for an element that never
// had an attribute. Elements that a parser made with the same attributes share one allocation, which none of them
// writes: an element whose attributes or declarations change first takes a copy of its own. libweb_rust allocates,
// shares, changes and frees the data (see Rust/src/dom/element_core.rs), and defines its layout. C++ only reads it.
class ElementData {
    AK_MAKE_NONCOPYABLE(ElementData);
    AK_MAKE_NONMOVABLE(ElementData);

public:
    // An attribute, which only libweb_rust constructs, changes and destroys.
    struct Attribute {
        Attribute() = delete;
        ~Attribute() = delete;

        QualifiedName name;
        Utf16String value;
    };

    ElementData() = default;

    size_t size() const { return m_data ? m_data->size : 0; }
    bool is_empty() const { return size() == 0; }

    Attribute const& at(size_t index) const
    {
        VERIFY(index < size());
        return attributes()[index];
    }

    ReadonlySpan<Attribute> span() const
    {
        if (!m_data)
            return {};
        return { attributes(), m_data->size };
    }

    // The element's ID, which the list keeps with the attributes: an element that never had an attribute has none.
    // NB: A change of the element's attributes can move it, so a caller does not hold it across one.
    Optional<Utf16FlyString> const& id() const { return m_data ? m_data->id : s_no_id; }

private:
    struct Header {
        u32 size;
        u32 capacity;
        u32 reference_count;
        bool inline_declarations_are_shareable;
        bool inline_declarations_were_adopted;
        u8 padding[2];
        Optional<Utf16FlyString> id;
        // The classes, which C++ never reads.
        FlatPtr classes;
        // The declarations of the style attribute, which C++ never reads.
        void* inline_declarations;
    };

    // NB: libweb_rust defines this layout (see Rust/src/dom/element_core.rs), which it asserts too.
    static_assert(sizeof(Header) == 40 && alignof(Header) == 8);
    static_assert(offsetof(Header, size) == 0);
    static_assert(offsetof(Header, id) == 16);
    static_assert(sizeof(Attribute) == 16 && alignof(Attribute) == 8);
    static_assert(offsetof(Attribute, name) == 0);
    static_assert(offsetof(Attribute, value) == 8);

    // The ID of an element without a list.
    static constinit inline Optional<Utf16FlyString> const s_no_id {};

    // The attributes follow the list's header in its allocation.
    Attribute const* attributes() const { return reinterpret_cast<Attribute const*>(m_data + 1); }

    Header* m_data { nullptr };
};

static_assert(sizeof(ElementData) == 8 && alignof(ElementData) == 8);

}
