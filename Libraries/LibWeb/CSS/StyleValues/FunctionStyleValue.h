/*
 * Copyright (c) 2026, Callum Law <callumlaw1709@outlook.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibWeb/CSS/StyleValues/StyleValue.h>

namespace Web::CSS {

class FunctionStyleValue : public StyleValueWithDefaultOperators<FunctionStyleValue> {
public:
    Utf16FlyString name() const { return css_string_from_rust(&m_value->function._0->name); }
    ValueComparingNonnullRefPtr<StyleValue const> value() const { return wrap_rust_child(m_value->function._0->value); }

private:
    friend class StyleValue;

    explicit FunctionStyleValue(StyleValueFFI::StyleValueData const* data)
        : StyleValueWithDefaultOperators(Type::Function, data)
    {
    }

    virtual ~FunctionStyleValue() override = default;
};

}
