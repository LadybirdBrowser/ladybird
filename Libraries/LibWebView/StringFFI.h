/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/String.h>
#include <AK/StringView.h>
#include <RustFFI.h>

namespace WebView {

inline FFI::FfiBytes ffi_bytes(StringView string)
{
    return { string.bytes().data(), string.length() };
}

inline StringView string_view(FFI::FfiBytes bytes)
{
    return ReadonlyBytes { bytes.data, bytes.length };
}

// Callbacks for Rust code that hands over one string. The context is the string to set.
inline void set_byte_string(void* context, FFI::FfiBytes bytes)
{
    *static_cast<ByteString*>(context) = string_view(bytes);
}

inline void set_string(void* context, FFI::FfiBytes bytes)
{
    *static_cast<String*>(context) = MUST(String::from_utf8(string_view(bytes)));
}

}
