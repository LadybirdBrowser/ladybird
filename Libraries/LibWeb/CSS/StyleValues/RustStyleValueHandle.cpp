/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16FlyString.h>
#include <LibGfx/Color.h>
#include <LibWeb/CSS/SerializationMode.h>
#include <LibWeb/CSS/StyleValues/RustStyleValueHandle.h>
#include <LibWeb/ComputedValuesRustFFI.h>

extern "C" void ladybird_utf16_fly_string_unref(size_t);

static_assert(sizeof(Web::CSS::ComputedValuesFFI::RetainedUtf16FlyString) == sizeof(Utf16FlyString));
static_assert(alignof(Web::CSS::ComputedValuesFFI::RetainedUtf16FlyString) == alignof(Utf16FlyString));
static_assert(offsetof(Web::CSS::ComputedValuesFFI::RetainedUtf16FlyString, raw) == 0);

namespace Web::CSS {

Utf16FlyString css_string_from_rust(StyleValueFFI::CssString const* string)
{
    auto view = StyleValueFFI::rust_css_string_view(string);
    return Utf16FlyString::from_utf16(Utf16View { reinterpret_cast<char16_t const*>(view.data), view.length });
}

StyleValueFFI::StyleValueData const* RustStyleValueHandle::retain(StyleValueFFI::StyleValueData const* value)
{
    return StyleValueFFI::rust_style_value_retain(value);
}

void RustStyleValueHandle::release(StyleValueFFI::StyleValueData const* value)
{
    StyleValueFFI::rust_style_value_release(value);
}

Utf16String RustStyleValueHandle::to_utf16_string(SerializationMode mode) const
{
    VERIFY(m_value);
    auto text = StyleValueFFI::rust_style_value_serialize(m_value, to_underlying(mode));
    VERIFY(text);
    return Utf16String::adopt_raw(text);
}

}

// Called when Rust-owned style value data drops a retained Utf16FlyString.
extern "C" void ladybird_utf16_fly_string_unref(size_t raw)
{
    Utf16FlyString::unref_raw(raw);
}
