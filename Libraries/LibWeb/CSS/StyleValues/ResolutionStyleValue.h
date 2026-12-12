/*
 * Copyright (c) 2022-2024, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/CSS/Resolution.h>
#include <LibWeb/CSS/StyleValues/StyleValue.h>

namespace Web::CSS {

class ResolutionStyleValue : public StyleValue {
public:
    virtual ~ResolutionStyleValue() override = default;

    Resolution resolution() const { return Resolution(m_value->resolution.value, static_cast<ResolutionUnit>(m_value->resolution.unit)); }

private:
    friend class StyleValue;

    explicit ResolutionStyleValue(StyleValueFFI::StyleValueData const* data)
        : StyleValue(Type::Resolution, data)
    {
    }
};

}
