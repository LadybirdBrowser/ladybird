/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/CSS/StyleValues/AbstractImageStyleValue.h>

namespace Web::CSS {

class ImageSetStyleValue final : public AbstractImageStyleValue {
public:
    virtual ~ImageSetStyleValue() override = default;

private:
    explicit ImageSetStyleValue(StyleValueFFI::StyleValueData const* data)
        : AbstractImageStyleValue(Type::ImageSet, data)
    {
    }

    friend class StyleValue;
};

}
