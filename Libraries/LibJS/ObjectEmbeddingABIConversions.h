/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/StringView.h>
#include <LibJS/EmbeddingABIConversions.h>
#include <LibJS/Runtime/FunctionObject.h>
#include <LibJS/Runtime/Object.h>
#include <LibJS/Runtime/Realm.h>

// Conversions of the object model between the facade and the Rust runtime's embedding ABI. Like
// EmbeddingABIConversions.h, which it builds on, only the facade's own .cpp files may include it.

namespace JS::EmbeddingABI {

inline JSObject* optional_object_to_abi(Object const* object)
{
    return object ? object_to_abi(*object) : nullptr;
}

struct PrefixForABI {
    explicit PrefixForABI(Optional<StringView> const& prefix)
    {
        if (prefix.has_value()) {
            // A present but empty prefix still has to be told apart from no prefix, which is null.
            characters = prefix->is_empty() ? "" : prefix->characters_without_null_termination();
            length = prefix->length();
        }
    }

    char const* characters { nullptr };
    size_t length { 0 };
};

// A raw native function returns a ThrowCompletionOr<Value> in the registers where the runtime expects its
// JSCompletion, so the runtime calls a NativeFunctionPointer as a JSNativeFunction.
inline JSNativeFunction native_function_to_abi(NativeFunctionPointer native_function)
{
    return bit_cast<JSNativeFunction>(native_function);
}

// A null realm stands for the current realm, as an absent one does for CreateBuiltinFunction.
inline JSRealm* builtin_function_realm_to_abi(Optional<GC::Ptr<Realm>> const& realm)
{
    if (!realm.has_value())
        return nullptr;
    VERIFY(*realm);
    return cell_to_abi<JSRealm>(**realm);
}

}
