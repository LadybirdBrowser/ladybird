/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Assertions.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/StdLibExtras.h>
#include <LibGfx/Forward.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/StyleValueRustFFI.h>

namespace Web::CSS {

WEB_API Utf16FlyString css_string_from_rust(StyleValueFFI::CssString const*);

// Shared handle to a Rust-allocated, immutable StyleValueData. The StyleValueData layout is
// exposed through cbindgen, so reading through the handle is an inline field access with no FFI
// call.
class WEB_API RustStyleValueHandle {
public:
    RustStyleValueHandle() = default;

    explicit RustStyleValueHandle(StyleValueFFI::StyleValueData const* value)
        : m_value(value)
    {
        VERIFY(m_value);
    }

    RustStyleValueHandle(RustStyleValueHandle const& other)
        : m_value(retain(other.m_value))
    {
    }

    RustStyleValueHandle& operator=(RustStyleValueHandle const& other)
    {
        RustStyleValueHandle copy(other);
        swap(m_value, copy.m_value);
        return *this;
    }

    RustStyleValueHandle(RustStyleValueHandle&& other)
        : m_value(exchange(other.m_value, nullptr))
    {
    }

    RustStyleValueHandle& operator=(RustStyleValueHandle&& other)
    {
        RustStyleValueHandle moved(move(other));
        swap(m_value, moved.m_value);
        return *this;
    }

    // A handle that shares ownership of a borrowed value: takes its own strong reference.
    static RustStyleValueHandle retained(StyleValueFFI::StyleValueData const* value)
    {
        return RustStyleValueHandle { retain(value) };
    }

    ~RustStyleValueHandle()
    {
        if (m_value)
            release(m_value);
    }

    StyleValueFFI::StyleValueData const& operator*() const { return *m_value; }
    StyleValueFFI::StyleValueData const* operator->() const { return m_value; }
    explicit operator bool() const { return m_value; }
    StyleValueFFI::StyleValueData const* data() const { return m_value; }

    // The color that the value names in the style, if it is one.
    Optional<Color> to_color(ColorResolutionStyle const&) const;

    Utf16String to_utf16_string(SerializationMode) const;

private:
    // NB: These are out of line, as code outside of LibWeb copies and destroys handles, and the library does not export
    //     Rust functions on Windows.
    static StyleValueFFI::StyleValueData const* retain(StyleValueFFI::StyleValueData const*);
    static void release(StyleValueFFI::StyleValueData const*);

    StyleValueFFI::StyleValueData const* m_value { nullptr };
};

}
