/*
 * Copyright (c) 2024, Sam Atkins <atkinssj@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibWeb/CSS/StyleValues/StyleValue.h>
#include <LibWeb/Export.h>

namespace Web::CSS {

struct CounterDefinition {
    Utf16FlyString name;
    bool is_reversed;
    ValueComparingRefPtr<StyleValue const> value;
};

/**
 * Holds a list of CounterDefinitions.
 * Shared between counter-increment, counter-reset, and counter-set properties that have (almost) identical grammar.
 */
class WEB_API CounterDefinitionsStyleValue : public StyleValueWithDefaultOperators<CounterDefinitionsStyleValue> {
public:
    virtual ~CounterDefinitionsStyleValue() override = default;

    Vector<CounterDefinition> counter_definitions() const;

private:
    friend class StyleValue;

    explicit CounterDefinitionsStyleValue(StyleValueFFI::StyleValueData const*);
};

}
