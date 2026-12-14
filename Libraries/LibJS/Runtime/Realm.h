/*
 * Copyright (c) 2021-2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/NonnullOwnPtr.h>
#include <LibGC/Ptr.h>
#include <LibJS/Embedding/Layout.h>
#include <LibJS/Export.h>
#include <LibJS/Forward.h>
#include <LibJS/Heap/EngineCell.h>
#include <LibJS/Runtime/Completion.h>

namespace JS {

// 9.3 Realms, https://tc39.es/ecma262/#realm-record
// The runtime keeps a realm alive only while something references it, and an execution context references its realm
// only while it is on the execution context stack, so the embedder keeps the realms it creates alive itself, as the
// settings objects of HTML do.
class JS_API Realm final : public EngineCell {
public:
    static ThrowCompletionOr<NonnullOwnPtr<ExecutionContext>> initialize_host_defined_realm(VM&, Function<GC::Ref<Object>(Realm&)> create_global_object, Function<GC::Ref<Object>(Realm&)> create_global_this_value);

    [[nodiscard]] Object& global_object() const
    {
        auto* global_object = field_at<Object*>(JS_LAYOUT_REALM_GLOBAL_OBJECT_OFFSET);
        VERIFY(global_object);
        return *global_object;
    }

private:
    static_assert(JS_LAYOUT_REALM_GLOBAL_OBJECT_SIZE == sizeof(void*));

    template<typename Field>
    Field field_at(size_t offset) const
    {
        static_assert(sizeof(Field) == sizeof(void*));
        Field field;
        __builtin_memcpy(&field, reinterpret_cast<u8 const*>(this) + offset, sizeof(field));
        return field;
    }
};

}
