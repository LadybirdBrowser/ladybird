/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Tobias Christiansen <tobyase@serenityos.org>
 * Copyright (c) 2021-2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2022-2023, MacDue <macdue@dueutil.tech>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/CSS/StyleValues/StyleValue.h>

namespace Web::CSS {

class StyleValueList final : public StyleValueWithDefaultOperators<StyleValueList> {
public:
    enum class Separator {
        Space,
        Comma,
    };

    StyleValueVector values() const
    {
        auto const& values = m_value->value_list.values;
        StyleValueVector result;
        result.ensure_capacity(values.length());
        for (size_t i = 0; i < values.length(); ++i) {
            auto* child_data = static_cast<StyleValueFFI::StyleValueData const*>(values.pointer[i].pointer);
            result.unchecked_append(StyleValue::adopt_rust_style_value_data(StyleValueFFI::rust_style_value_retain(child_data)));
        }
        return result;
    }

private:
    friend class StyleValue;

    explicit StyleValueList(StyleValueFFI::StyleValueData const* data)
        : StyleValueWithDefaultOperators(Type::ValueList, data)
    {
    }
};

}
