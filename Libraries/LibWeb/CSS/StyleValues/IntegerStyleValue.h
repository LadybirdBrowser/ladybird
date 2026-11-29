/*
 * Copyright (c) 2023-2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/CSS/StyleValues/StyleValue.h>
#include <LibWeb/Export.h>

namespace Web::CSS {

class WEB_API IntegerStyleValue final : public StyleValue {
public:
    i32 integer() const { return m_value->integer.value; }

private:
    friend class StyleValue;

    explicit IntegerStyleValue(StyleValueFFI::StyleValueData const* data)
        : StyleValue(Type::Integer, data)
    {
    }
};

}
