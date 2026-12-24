/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/CharacterTypes.h>
#include <LibJS/Runtime/ExternalMemory.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/PseudoClass.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/CharacterData.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/MutationType.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Page/PageState.h>
#include <LibWeb/Selection/Selection.h>

namespace Web::DOM {

CharacterData::CharacterData(VtableProbe probe)
    : Node(probe)
{
    // NB: libweb_rust reads a CharacterData node as the CharacterDataPrefix it starts with.
    static_assert(sizeof(CharacterData) == sizeof(RustFFI::CharacterDataPrefix));
    static_assert(offsetof(CharacterData, m_character_data_core) == offsetof(RustFFI::CharacterDataPrefix, core));

    // NB: The fields libweb_rust reads start after all of the base class, where every C++ ABI places them, and not in
    //     its tail padding, where only the Itanium ABI could.
    static_assert(offsetof(CharacterData, m_character_data_core) >= sizeof(Node));
}

size_t CharacterData::external_memory_size() const
{
    return Node::external_memory_size() + JS::utf16_string_external_memory_size(m_character_data_core.data);
}

// https://dom.spec.whatwg.org/#dom-characterdata-data
void CharacterData::set_data(Utf16View const& data)
{
    // [The data] setter must replace data with node this, offset 0, count this’s length, and data new value.
    // NOTE: Since the offset is 0, it can never be above data's length, so this can never throw.
    // NOTE: Setting the data to the same value as the current data still causes a mutation observer callback.
    // FIXME: Figure out a way to make this a no-op again if the passed in data is the same as the current data.
    MUST(replace_data(0, this->length_in_utf16_code_units(), data, nullptr));
}

void CharacterData::set_data(Utf16String const& data)
{
    // NB: As above, with the new value's string, which the node's data then shares.
    MUST(replace_data(0, this->length_in_utf16_code_units(), data.utf16_view(), &data));
}

// https://dom.spec.whatwg.org/#concept-cd-replace
WebIDL::ExceptionOr<void> CharacterData::replace_data(size_t offset, size_t count, Utf16View const& data)
{
    return replace_data(offset, count, data, nullptr);
}

WebIDL::ExceptionOr<void> CharacterData::replace_data(size_t offset, size_t count, Utf16View const& data, Utf16String const* data_string)
{
    // NB: libweb_rust runs the algorithm, see Rust/src/dom/character_data.rs.
    bool replaced = data.has_latin1_storage()
        ? RustFFI::rust_dom_replace_data(this, offset, count, data.latin1_span().data(), nullptr, data.length_in_code_units(), data_string ? data_string->raw_identity() : 0)
        : RustFFI::rust_dom_replace_data(this, offset, count, nullptr, reinterpret_cast<u16 const*>(data.utf16_span().data()), data.length_in_code_units(), data_string ? data_string->raw_identity() : 0);
    if (!replaced)
        return WebIDL::IndexSizeError::create("Replacement offset out of range."_utf16);
    return {};
}

// https://dom.spec.whatwg.org/#dom-characterdata-appenddata
WebIDL::ExceptionOr<void> CharacterData::append_data(Utf16View const& data)
{
    // The appendData(data) method steps are to replace data with node this, offset this’s length, count 0, and data data.
    return replace_data(this->length_in_utf16_code_units(), 0, data);
}

}
