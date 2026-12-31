/*
 * Copyright (c) 2026, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/CustomPropertyData.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/StyleValues/RustStyleValueHandle.h>
#include <LibWeb/ComputedValuesRustFFI.h>

// NB: The style engine's store, not the host, allocates an environment.
template<>
inline constexpr bool AllocatedWithCustomAllocator<Web::CSS::CustomPropertyData> = true;

namespace Web::CSS {

// NB: An environment is its store, so a reference to one is a pointer.
static_assert(sizeof(RefPtr<CustomPropertyData const>) == sizeof(void*));

NonnullRefPtr<CustomPropertyData const> CustomPropertyData::adopt(void const* rust_store)
{
    VERIFY(rust_store);
    return adopt_ref(*static_cast<CustomPropertyData const*>(rust_store));
}

void CustomPropertyData::ref() const
{
    ComputedValuesFFI::rust_custom_property_store_retain(rust_store());
}

void CustomPropertyData::unref() const
{
    ComputedValuesFFI::rust_custom_property_store_destroy(rust_store());
}

using StoreValueCallback = Function<void(Utf16FlyString const&, StyleProperty const&)>;

static void call_with_store_value(void* context, size_t name_raw, bool important, StyleValueFFI::StyleValueData const* data)
{
    StyleProperty property {
        .important = important ? Important::Yes : Important::No,
        .property_id = PropertyID::Custom,
        .value = RustStyleValueHandle::retained(data),
    };
    (*static_cast<StoreValueCallback const*>(context))(Utf16FlyString::from_raw(name_raw), property);
}

void CustomPropertyData::for_each_property(Function<void(Utf16FlyString const&, StyleProperty const&)> callback) const
{
    ComputedValuesFFI::rust_custom_property_store_for_each_entry(rust_store(), &callback, call_with_store_value);
}

}
