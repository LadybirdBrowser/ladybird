/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/EmbeddingABIConversions.h>
#include <LibJS/Runtime/ArrayBuffer.h>
#include <LibJS/Runtime/Realm.h>
#include <LibJS/Runtime/VM.h>

namespace JS {

using namespace EmbeddingABI;

GC::Ptr<ArrayBuffer> ArrayBuffer::create_from_shared_store(Realm& realm, u64 shared_store_id)
{
    return cell_from_abi<ArrayBuffer>(js_array_buffer_create_from_shared_store(vm_to_abi(realm.vm()), cell_to_abi<JSRealm>(realm), shared_store_id));
}

u64 ArrayBuffer::shared_store_id() const
{
    return js_array_buffer_shared_store_id(cell_to_abi<JSObject>(const_cast<ArrayBuffer&>(*this)));
}

Bytes ArrayBuffer::bytes_from(size_t byte_index) const
{
    size_t byte_length = 0;
    auto* data = js_array_buffer_data(object_to_abi(*this), &byte_length);
    VERIFY(byte_index <= byte_length);
    if (!data)
        return {};
    return { data + byte_index, byte_length - byte_index };
}

}
