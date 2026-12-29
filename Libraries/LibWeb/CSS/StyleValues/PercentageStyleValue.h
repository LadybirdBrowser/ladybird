/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Tobias Christiansen <tobyase@serenityos.org>
 * Copyright (c) 2021-2024, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2022-2023, MacDue <macdue@dueutil.tech>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/CSS/Percentage.h>
#include <LibWeb/CSS/StyleValues/StyleValue.h>

namespace Web::CSS {

class PercentageStyleValue final : public StyleValue {
public:
    virtual ~PercentageStyleValue() override = default;

    Percentage percentage() const { return Percentage(m_value->percentage.value); }
    double raw_value() const { return m_value->percentage.value; }

private:
    friend class StyleValue;

    explicit PercentageStyleValue(StyleValueFFI::StyleValueData const* data)
        : StyleValue(Type::Percentage, data)
    {
    }
};

}
