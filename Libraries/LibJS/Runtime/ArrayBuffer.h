/*
 * Copyright (c) 2020-2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Span.h>
#include <LibGC/Ptr.h>
#include <LibJS/Export.h>
#include <LibJS/Runtime/Object.h>

namespace JS {

// An ArrayBuffer or a SharedArrayBuffer of the Rust runtime, whose data block the runtime keeps.
class JS_API ArrayBuffer final : public Object {
public:
    static bool is_engine_class_of(Object const& object) { return object.engine_class_id() == JS_LAYOUT_CLASS_ID_ARRAY_BUFFER; }

    // [[ArrayBufferData]]
    u8 const* data_at(size_t byte_index) const { return bytes_from(byte_index).data(); }

    // The id of the store that agents of this process share, or 0 if this buffer has none.
    u64 shared_store_id() const;

    // A new SharedArrayBuffer over the store that the id names, if this process has it.
    static GC::Ptr<ArrayBuffer> create_from_shared_store(Realm&, u64 shared_store_id);

private:
    // The bytes of the data block from `byte_index` on, with a null pointer for a block without bytes.
    Bytes bytes_from(size_t byte_index) const;
};

}
