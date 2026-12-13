/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Tobias Christiansen <tobyase@serenityos.org>
 * Copyright (c) 2021-2024, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2022-2023, MacDue <macdue@dueutil.tech>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "ColorStyleValue.h"
#include <LibGfx/ColorConversion.h>
#include <LibWeb/CSS/Serialize.h>
#include <LibWeb/CSS/StyleComputeFFI.h>
#include <LibWeb/CSS/StyleValues/CalculatedStyleValue.h>
#include <LibWeb/CSS/StyleValues/KeywordStyleValue.h>
#include <LibWeb/CSS/StyleValues/PercentageStyleValue.h>

namespace Web::CSS {

StyleValueFFI::ColorBase const& ColorStyleValue::color_base() const
{
    switch (m_value->tag) {
    case StyleValueFFI::StyleValueData::Tag::ColorFunction:
        return m_value->color_function._0->color_base;
    case StyleValueFFI::StyleValueData::Tag::ColorMix:
        return m_value->color_mix._0->color_base;
    case StyleValueFFI::StyleValueData::Tag::LightDark:
        return m_value->light_dark._0->color_base;
    case StyleValueFFI::StyleValueData::Tag::ContrastColor:
        return m_value->contrast_color.color_base;
    default:
        VERIFY_NOT_REACHED();
    }
}

ValueComparingNonnullRefPtr<ColorStyleValue const> ColorStyleValue::create_from_color(Color color, ColorSyntax color_syntax, Optional<Utf16FlyString> name)
{
    return create_from_components(ColorType::RGB, { static_cast<double>(color.red()), static_cast<double>(color.green()), static_cast<double>(color.blue()), color.alpha() / 255.0 }, color_syntax, move(name));
}

ValueComparingNonnullRefPtr<ColorStyleValue const> ColorStyleValue::create_from_components(ColorType color_type, Array<double, 4> components, ColorSyntax color_syntax, Optional<Utf16FlyString> name)
{
    VERIFY(color_syntax == ColorSyntax::Modern || first_is_one_of(color_type, ColorType::RGB, ColorType::HSL));
    auto number = [&](size_t index) { return StyleValueFFI::rust_style_value_create_number(components[index]); };
    return adopt_ref(*new (nothrow) ColorStyleValue(StyleValueFFI::rust_style_value_create_color_function(
        true, static_cast<u8>(to_underlying(color_type)), to_underlying(color_syntax), number(0), number(1), number(2), number(3),
        name.has_value(), name.has_value() ? name->to_raw_leaked() : 0, nullptr)));
}

}
