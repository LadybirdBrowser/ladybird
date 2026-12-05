/*
 * Copyright (c) 2021-2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2021-2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <LibGC/Ptr.h>
#include <LibGC/RootVector.h>
#include <LibJS/HostObjectABI.h>
#include <LibJS/Runtime/PrimitiveString.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::WebIDL {

// NB: The buffer source is an ArrayBuffer, a DataView or a typed array, which the Rust bindings lend.
WEB_API ErrorOr<ByteBuffer> get_buffer_source_copy(void* buffer_source);

// The conversions of the generated C++ bindings, which the Rust bindings run, in
// Libraries/LibWeb/Bindings/Rust/src/bindings/conversions.rs.
extern "C" {
// https://webidl.spec.whatwg.org/#abstract-opdef-converttoint, which writes the integer to out in the bits of a u64,
// sign-extended for a signed type.
JSCompletion web_webidl_convert_to_int(JSValue, u8 bit_length, bool is_signed, bool enforce_range, bool clamp, u64* out);
// Converts to a DOMString, or to a USVString if usv is true, and transfers its AK::Utf16String to out.
JSCompletion web_webidl_to_string(JSValue, bool usv, FlatPtr* out);
}

template<typename T>
GC::Ref<JS::PrimitiveString> primitive_string_from_string(JS::VM& vm, T&& value)
{
    using ValueType = RemoveCVReference<T>;
    if constexpr (IsSame<ValueType, String> || IsSame<ValueType, StringView> || IsSame<ValueType, ByteString>)
        return JS::PrimitiveString::create(vm, Utf16String::from_utf8(value));
    else
        return JS::PrimitiveString::create(vm, forward<T>(value));
}

// NB: The Rust bindings invoke callback functions, in Libraries/LibWeb/Bindings/Rust/src/bindings/callback.rs. An
//     empty this value invokes a callback function without a callback this value.
extern "C" {
// Invokes the callback function, whose return type is a promise type, with the arguments, and with callback this value
// set to the this value unless it is empty. Returns the promise that it returns, or one rejected with what it throws.
Promise* web_webidl_invoke_promise_callback(CallbackType&, JS::Value this_value, JS::Value const* arguments, size_t count);
// Invokes the callback function with the arguments and "report", and with callback this value set to the this value
// unless it is empty.
void web_webidl_invoke_callback_and_report(CallbackType&, JS::Value this_value, JS::Value const* arguments, size_t count);
// Invokes the callback function with the arguments, and reports what it throws to the console of the realm.
void web_webidl_invoke_callback_and_report_exception_in_realm(CallbackType&, JS::Value const* arguments, size_t count, JS::Realm&);
}

}
