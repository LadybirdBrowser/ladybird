/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Assertions.h>
#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibGfx/Font/FontTable.h>
#include <LibGfx/RustFFI.h>

#include <harfbuzz/hb.h>

namespace Gfx {

u16 FontDataReader::u16_at(size_t offset) const
{
    VERIFY(contains(offset, 2));
    return static_cast<u16>((m_bytes[offset] << 8) | m_bytes[offset + 1]);
}

struct TableLocation {
    size_t offset { 0 };
    size_t length { 0 };
};

static Optional<TableLocation> find_table(FontDataReader const& data, unsigned face_index, FourCC tag)
{
    TableLocation location;
    if (!FFI::sfnt_rust_find_table(data.bytes().data(), data.bytes().size(), face_index, tag.to_u32(), &location.offset, &location.length))
        return {};
    return location;
}

static FontDataReader face_data(hb_blob_t* blob)
{
    unsigned length = 0;
    auto const* data = hb_blob_get_data(blob, &length);
    if (!data || length == 0)
        return {};
    return FontDataReader { { reinterpret_cast<u8 const*>(data), length } };
}

bool face_has_table(hb_face_t* face, FourCC tag)
{
    auto* blob = hb_face_reference_blob(face);
    auto data = face_data(blob);
    bool has_table = false;
    if (!data.is_empty()) {
        has_table = find_table(data, hb_face_get_index(face) & 0xFFFF, tag).has_value();
    } else {
        // A face without data of its own lists its tables without copying them.
        unsigned tag_count = hb_face_get_table_tags(face, 0, nullptr, nullptr);
        Vector<hb_tag_t> tags;
        tags.resize(tag_count);
        hb_face_get_table_tags(face, 0, &tag_count, tags.data());
        has_table = tags.contains_slow(tag.to_u32());
    }
    hb_blob_destroy(blob);
    return has_table;
}

Optional<String> face_name(hb_face_t* face, u16 name_id)
{
    auto name = FFI::face_rust_name(face, name_id);
    if (name == 0)
        return {};
    return Utf16String::adopt_raw(name).to_utf8();
}

FontTable::FontTable(hb_face_t* face, FourCC tag)
{
    m_blob = hb_face_reference_blob(face);
    if (auto data = face_data(m_blob); !data.is_empty()) {
        // The upper 16 bits of the index select a named instance, not a face.
        if (auto location = find_table(data, hb_face_get_index(face) & 0xFFFF, tag); location.has_value())
            static_cast<FontDataReader&>(*this) = FontDataReader { data.bytes().slice(location->offset, location->length) };
        return;
    }

    // A face without data of its own, such as one that CoreText gives, has only its tables.
    hb_blob_destroy(m_blob);
    m_blob = hb_face_reference_table(face, tag.to_u32());
    unsigned length = 0;
    auto const* table_pointer = hb_blob_get_data(m_blob, &length);
    if (table_pointer && length > 0)
        static_cast<FontDataReader&>(*this) = FontDataReader { { reinterpret_cast<u8 const*>(table_pointer), length } };
}

FontTable::~FontTable()
{
    hb_blob_destroy(m_blob);
}

}
