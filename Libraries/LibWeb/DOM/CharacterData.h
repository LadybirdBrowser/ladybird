/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <AK/Utf16View.h>
#include <LibWeb/DOM/ChildNode.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/NonDocumentTypeChildNode.h>
#include <LibWeb/Export.h>

namespace Web::DOM {

// The callbacks libweb_rust makes as it replaces the data of a CharacterData node (see Rust/src/dom/character_data.rs).
struct RustCharacterDataHooks {
    static void character_data_replaced(Node*, size_t old_data, u8 steps);
};

// https://dom.spec.whatwg.org/#characterdata
class WEB_API AK_COMPACT_EMPTY_BASES CharacterData
    : public Node
    , public ChildNode<CharacterData>
    , public NonDocumentTypeChildNode<CharacterData> {
    WEB_WRAPPABLE(CharacterData, Node);

public:
    Utf16String const& data() const { return m_character_data_core.data; }
    void set_data(Utf16View const&);
    void set_data(Utf16String const&);

    unsigned length_in_utf16_code_units() const { return m_character_data_core.data.length_in_code_units(); }

    WebIDL::ExceptionOr<void> append_data(Utf16View const&);
    WebIDL::ExceptionOr<void> replace_data(size_t offset_in_utf16_code_units, size_t count_in_utf16_code_units, Utf16View const&);

protected:
    // NB: libweb_rust defines, allocates and destroys every CharacterData node, see Rust/src/dom/node_objects.rs.
    explicit CharacterData(VtableProbe);
    virtual ~CharacterData() override = default;

private:
    friend struct RustCharacterDataHooks;

    virtual size_t external_memory_size() const override;

    WebIDL::ExceptionOr<void> replace_data(size_t offset, size_t count, Utf16View const&, Utf16String const* data_string);
    void did_replace_data(Utf16String const& old_data);

    RustFFI::CharacterDataCore m_character_data_core;
};

}
