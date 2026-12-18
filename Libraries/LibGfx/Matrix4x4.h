/*
 * Copyright (c) 2020, Stephan Unverwerth <s.unverwerth@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>

namespace Gfx {

class FloatMatrix4x4 {
public:
    [[nodiscard]] static constexpr FloatMatrix4x4 identity()
    {
        FloatMatrix4x4 result {};
        for (size_t i = 0; i < 4; ++i)
            result[i, i] = 1;
        return result;
    }

    constexpr float const& operator[](size_t row, size_t column) const { return m_elements[row][column]; }
    constexpr float& operator[](size_t row, size_t column) { return m_elements[row][column]; }

private:
    float m_elements[4][4];
};

}
