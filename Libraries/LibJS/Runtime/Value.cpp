/*
 * Copyright (c) 2020-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2020-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2022, David Tuin <davidot@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibJS/EmbeddingABIConversions.h>
#include <LibJS/Runtime/Value.h>

namespace JS {

using namespace EmbeddingABI;

static_assert(to_underlying(GC::CellKind::Object) == JS_LAYOUT_CELL_KIND_OBJECT);
static_assert(to_underlying(GC::CellKind::PrimitiveString) == JS_LAYOUT_CELL_KIND_PRIMITIVE_STRING);
static_assert(to_underlying(GC::CellKind::Symbol) == JS_LAYOUT_CELL_KIND_SYMBOL);
static_assert(to_underlying(GC::CellKind::BigInt) == JS_LAYOUT_CELL_KIND_BIG_INT);
static_assert(to_underlying(GC::CellKind::Accessor) == JS_LAYOUT_CELL_KIND_ACCESSOR);

// 7.1.17 ToString ( argument ), https://tc39.es/ecma262/#sec-tostring
ThrowCompletionOr<Utf16String> Value::to_utf16_string(VM& vm) const
{
    JSOwnedUtf16String string {};
    TRY(completion_from_abi<void>(js_value_to_utf16_string(vm_to_abi(vm), value_to_abi(*this), &string)));
    return owned_utf16_string_from_abi(string);
}

// 7.1.6 ToInt32 ( argument ), https://tc39.es/ecma262/#sec-toint32
ThrowCompletionOr<i32> Value::to_i32(VM& vm) const
{
    if (is_int32())
        return as_i32();

#if __has_builtin(__builtin_arm_jcvt)
    if (is_double())
        return __builtin_arm_jcvt(m_value.as_double);
#endif

    i32 result = 0;
    TRY(completion_from_abi<void>(js_value_to_i32(vm_to_abi(vm), value_to_abi(*this), &result)));
    return result;
}

}
