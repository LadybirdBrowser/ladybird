/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16StringData.h>
#include <LibWeb/DOM/ClassNames.h>
#include <LibWeb/DOM/RustFFI.h>

namespace Web::DOM {

ClassNames::ClassNames(ClassNames&& other)
    : m_value(exchange(other.m_value, 0))
{
}

ClassNames& ClassNames::operator=(ClassNames&& other)
{
    if (this != &other) {
        clear();
        m_value = exchange(other.m_value, 0);
    }
    return *this;
}

ClassNames::~ClassNames()
{
    // NB: libweb_rust keeps the classes, with a mirror of this layout (see Rust/src/dom/element_core.rs).
    static_assert(sizeof(ClassNames) == 8 && alignof(ClassNames) == 8);
    static_assert(sizeof(Utf16FlyString) == sizeof(FlatPtr));
    static_assert(sizeof(OutlineList) == 8 && alignof(OutlineList) <= alignof(FlatPtr));
    static_assert(tag_mask == RustFFI::CLASS_NAMES_TAG_MASK);
    static_assert(outline_tag == RustFFI::CLASS_NAMES_OUTLINE_TAG);
    // NB: The raw word of a class never holds the tag: a short string has the short string flag set, and a long one is
    //     the address of its data.
    static_assert((outline_tag & AK::Detail::StringBase::SHORT_STRING_FLAG) == 0);
    static_assert(alignof(AK::Detail::Utf16StringData) > tag_mask);
    // NB: Classes that never held one hold no storage.
    if (m_value != 0)
        clear();
}

void ClassNames::append(Utf16FlyString class_name)
{
    RustFFI::rust_dom_class_names_append(this, move(class_name).into_raw());
}

void ClassNames::clear()
{
    RustFFI::rust_dom_class_names_clear(this);
}

}
