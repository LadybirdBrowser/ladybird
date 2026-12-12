/*
 * Copyright (c) 2018-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Tobias Christiansen <tobyase@serenityos.org>
 * Copyright (c) 2021-2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2022-2023, MacDue <macdue@dueutil.tech>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Diagnostics.h>
#include <LibGC/Weak.h>
#include <LibWeb/CSS/Fetch.h>
#include <LibWeb/CSS/StyleValues/ImageStyleValue.h>
#include <LibWeb/CSS/StyleValues/URLStyleValue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/PotentialCORSRequest.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/SharedResourceRequest.h>

namespace Web::CSS {

StyleValueFFI::StyleValueData const* ImageStyleValue::make_image_url_data(URL const& url, Optional<::URL::URL> const& style_resource_base_url)
{
    // Rust copies the borrowed URL text and takes ownership of each modifier string.
    auto modifiers = retain_url_modifiers_for_rust(url);
    Utf16View url_string = url.url();
    auto resource_base_url = style_resource_base_url.has_value() ? style_resource_base_url->to_string() : String {};
    auto resource_base_url_bytes = resource_base_url.bytes();
    return StyleValueFFI::rust_style_value_create_image(
        { url_string.has_latin1_storage() ? url_string.latin1_span().data() : nullptr,
            url_string.has_latin1_storage() ? nullptr : reinterpret_cast<u16 const*>(url_string.utf16_span().data()), url_string.length_in_code_units() },
        to_underlying(url.type()), modifiers.data(), modifiers.size(),
        { resource_base_url_bytes.data(), nullptr, resource_base_url_bytes.size() }, style_resource_base_url.has_value());
}

static HashMap<StyleValueFFI::StyleValueData const*, ImageStyleValue const*>& facades_by_rust_style_value_data()
{
    // NB: A facade is not thread safe, so each thread has its own. Two agents that see the same data get a facade each.
    using Facades = HashMap<StyleValueFFI::StyleValueData const*, ImageStyleValue const*>;
    // NB: Free what this thread kept when it exits.
#ifdef AK_COMPILER_CLANG
    AK_IGNORE_DIAGNOSTIC("-Wexit-time-destructors", static thread_local Facades facades)
#else
    static thread_local Facades facades;
#endif
    return facades;
}

ValueComparingNonnullRefPtr<ImageStyleValue const> ImageStyleValue::adopt_rust_style_value_data(StyleValueFFI::StyleValueData const* data)
{
    if (auto facade = facades_by_rust_style_value_data().get(data); facade.has_value()) {
        // The transferred reference duplicates the one the shared facade already holds.
        StyleValueFFI::rust_style_value_release(data);
        return **facade;
    }
    return adopt_ref(*new (nothrow) ImageStyleValue(data));
}

ValueComparingNonnullRefPtr<ImageStyleValue const> ImageStyleValue::create(URL const& url)
{
    return adopt_ref(*new (nothrow) ImageStyleValue(url));
}

ValueComparingNonnullRefPtr<ImageStyleValue const> ImageStyleValue::create(URL const& url, Optional<::URL::URL> style_resource_base_url)
{
    return adopt_ref(*new (nothrow) ImageStyleValue(url, move(style_resource_base_url)));
}

ValueComparingNonnullRefPtr<ImageStyleValue const> ImageStyleValue::create(::URL::URL const& url)
{
    return adopt_ref(*new (nothrow) ImageStyleValue(URL { url.to_string() }));
}

ImageStyleValue::ImageStyleValue(URL const& url, Optional<::URL::URL> style_resource_base_url)
    : AbstractImageStyleValue(Type::Image, make_image_url_data(url, style_resource_base_url))
{
    facades_by_rust_style_value_data().set(m_value.data(), this);
}

ImageStyleValue::ImageStyleValue(StyleValueFFI::StyleValueData const* data)
    : AbstractImageStyleValue(Type::Image, data)
{
    facades_by_rust_style_value_data().set(m_value.data(), this);
}

ImageStyleValue::~ImageStyleValue()
{
    auto& facades = facades_by_rust_style_value_data();
    if (auto it = facades.find(m_value.data()); it != facades.end() && it->value == this)
        facades.remove(it);
}

}
