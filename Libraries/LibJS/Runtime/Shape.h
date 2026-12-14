/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/CompressedPointer.h>
#include <LibJS/Embedding/Layout.h>
#include <LibJS/Export.h>
#include <LibJS/Forward.h>
#include <LibJS/Heap/EngineCell.h>

namespace JS {

// The shape of an object, which LibJS's users only ask for the realm it belongs to, a field of the runtime's shape.
class JS_API Shape final : public EngineCell {
public:
    Realm& realm() const { return *reinterpret_cast<Realm*>(GC::decompress_nonnull(field_at<u32>(JS_LAYOUT_SHAPE_REALM_OFFSET))); }

private:
    static_assert(JS_LAYOUT_SHAPE_REALM_SIZE == sizeof(u32));

    template<typename Field>
    Field field_at(size_t offset) const
    {
        Field field;
        __builtin_memcpy(&field, reinterpret_cast<u8 const*>(this) + offset, sizeof(field));
        return field;
    }
};

}
