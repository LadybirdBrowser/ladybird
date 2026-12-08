/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/StringView.h>
#include <AK/Utf16FlyString.h>
#include <AK/Weakable.h>
#include <LibJS/HostObjectABI.h>
#include <LibURL/Origin.h>
#include <LibWeb/Bindings/IntrinsicDefinitions.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::DOM::RustFFI {

struct HookException;

}

namespace Web::Bindings {

// A name that the internal methods of legacy platform objects lend to a special operation as the raw word of an
// AK::Utf16FlyString, which it reads for the duration of the call without taking a reference of its own.
class LentUtf16FlyString {
    AK_MAKE_NONCOPYABLE(LentUtf16FlyString);
    AK_MAKE_NONMOVABLE(LentUtf16FlyString);

public:
    explicit LentUtf16FlyString(FlatPtr raw)
        : m_string(Utf16FlyString::adopt_raw(raw))
    {
    }

    ~LentUtf16FlyString() { (void)move(m_string).into_raw(); }

    Utf16FlyString const& operator*() const { return m_string; }

private:
    Utf16FlyString m_string;
};

// The object that a special operation of an interface implemented in C++ hands up: a Wrappable, or null.
template<typename Value>
[[nodiscard]] Wrappable* legacy_platform_object_property_value(Value const& value)
{
    if constexpr (requires { value.ptr(); })
        return const_cast<Wrappable*>(static_cast<Wrappable const*>(value.ptr()));
    else
        return const_cast<Wrappable*>(static_cast<Wrappable const*>(value));
}

// https://webidl.spec.whatwg.org/#dfn-named-property-visibility
// The wrapper must be the wrapper of a Window, and the key one that the caller keeps alive.
extern "C" JSCompletion web_bindings_is_named_property_exposed_on_object(JSObject* wrapper, JSPropertyKey);

}
