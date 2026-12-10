/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/Span.h>
#include <AK/Utf16FlyString.h>
#include <LibWeb/Export.h>

namespace Web::DOM {

// The classes of an element, in order, in one word: 0 where there is none, the raw word of the class where the class
// attribute value is one short class kept in place, and otherwise the tagged address of an outline list of them, which
// the elements with one class attribute value share. libweb_rust changes and frees them (see
// Rust/src/dom/element_core.rs), for C++ too, and mirrors this layout, which ClassNames.cpp asserts.
class WEB_API ClassNames {
    AK_MAKE_NONCOPYABLE(ClassNames);

public:
    ClassNames() = default;
    ClassNames(ClassNames&&);
    ClassNames& operator=(ClassNames&&);

    ~ClassNames()
    {
        // NB: Classes that never held one hold no storage, and neither do those of an element whose core libweb_rust
        //     released as it destroyed the element.
        if (m_value != 0)
            clear();
    }

    ReadonlySpan<Utf16FlyString> span() const
    {
        if ((m_value & tag_mask) == outline_tag) {
            auto const* list = reinterpret_cast<OutlineList const*>(m_value - outline_tag);
            return { reinterpret_cast<Utf16FlyString const*>(list + 1), list->size };
        }
        return { reinterpret_cast<Utf16FlyString const*>(&m_value), m_value != 0 ? 1u : 0u };
    }
    bool is_empty() const { return m_value == 0; }
    Utf16FlyString const& last() const { return span().last(); }

    void append(Utf16FlyString);
    void clear();

private:
    // NB: The low bits of the word that tell an outline list from one class, which ClassNames.cpp asserts are those of
    //     libweb_rust.
    static constexpr FlatPtr tag_mask = 3;
    static constexpr FlatPtr outline_tag = 2;

    // The start of an outline list, whose classes follow it.
    struct OutlineList {
        u32 size;
        u32 capacity;
        // NB: What libweb_rust keeps to share the list between the elements with one class attribute value.
        FlatPtr reference_count;
        u64 filter_bits;
        FlatPtr value;
    };

    FlatPtr m_value { 0 };
};

}
