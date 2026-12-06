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
#include <LibWeb/DOM/ClassNames.h>
#include <LibWeb/DOM/QualifiedName.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::CSS::Parser::ValueParserFFI {

struct DeclarationBlock;

}

namespace Web::DOM {

// What an element has from its attributes, as ElementCore holds it: a pointer to one allocation with the element's ID,
// its classes, the declarations of its style attribute and its attributes, in order, or null for an element that never
// had an attribute. Elements that a parser made with the same attributes share one allocation, which none of them
// writes: an element whose attributes or declarations change first takes a copy of its own. libweb_rust allocates,
// shares, changes and frees the data (see Rust/src/dom/element_core.rs), and defines its layout, which ElementData.cpp
// asserts. C++ only reads it, and has Rust let go of it as it destroys the element.
class WEB_API ElementData {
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

    ~ElementData()
    {
        // NB: The list is null for an element that never had an attribute, and for one whose list libweb_rust freed as
        //     it destroyed the element.
        if (m_data)
            destroy_data();
    }

    size_t size() const { return m_data ? m_data->size : 0; }
    bool is_empty() const { return size() == 0; }
    size_t capacity() const;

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

    // The element's ID and classes, which the list keeps with the attributes: an element that never had an attribute
    // has neither.
    // NB: A change of the element's attributes can move both, so a caller does not hold them across one.
    Optional<Utf16FlyString> const& id() const { return m_data ? m_data->id : s_no_id; }
    ClassNames const& classes() const { return m_data ? m_data->classes : s_no_classes.classes; }

    // The declarations of the element's style attribute, which the data owns until the CSSOM object of the element's
    // inline style takes them over, or null. Only the main thread reads them.
    // NB: A change of the element's attributes or declarations can replace them, so a caller does not hold them across
    //     one.
    CSS::Parser::ValueParserFFI::DeclarationBlock* inline_declarations() const { return m_data ? m_data->inline_declarations : nullptr; }

    // Whether the declarations are the block that every element of the document whose style attribute has the value
    // the data holds gets from it, which an element that adopts the data takes as its own.
    bool inline_declarations_are_shareable() const { return m_data && m_data->inline_declarations_are_shareable; }

    // The number of elements, and of parsers' kept lists, that hold the list.
    size_t holder_count() const { return m_data ? m_data->reference_count : 1; }

    void const* memory() const { return m_data; }
    size_t allocation_size() const;

    // The field of the element's NamedNodeMap, which the list has once script asked for the map, or null.
    GC::Member<NamedNodeMap>* attribute_map_slot() const;

private:
    void destroy_data();

    struct Header {
        u32 size;
        u32 capacity;
        u32 reference_count;
        bool inline_declarations_are_shareable;
        bool inline_declarations_were_adopted;
        u8 padding[2];
        Optional<Utf16FlyString> id;
        ClassNames classes;
        CSS::Parser::ValueParserFFI::DeclarationBlock* inline_declarations;
    };

    // The ID and the classes of an element without a list.
    // NB: The classes are in a union so that they are never destroyed, as a static object with a destructor that runs at
    //     exit is not allowed.
    union NoClasses {
        constexpr NoClasses()
            : classes()
        {
        }
        constexpr ~NoClasses() { }
        ClassNames classes;
    };
    static Optional<Utf16FlyString> const s_no_id;
    static NoClasses const s_no_classes;

    // The attributes follow the list's header in its allocation.
    Attribute const* attributes() const { return reinterpret_cast<Attribute const*>(m_data + 1); }

    Header* m_data { nullptr };
};

}
