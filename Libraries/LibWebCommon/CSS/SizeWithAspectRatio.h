/*
 * Copyright (c) 2024, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibWebCommon/PixelUnits.h>

namespace Web::CSS {

struct SizeWithAspectRatio {
    Optional<CSSPixels> width;
    Optional<CSSPixels> height;
    Optional<CSSPixelFraction> aspect_ratio;
    bool has_width() const { return width.has_value(); }
    bool has_height() const { return height.has_value(); }
    bool has_aspect_ratio() const { return aspect_ratio.has_value(); }

    bool operator==(SizeWithAspectRatio const& other) const
    {
        if (width != other.width || height != other.height || has_aspect_ratio() != other.has_aspect_ratio())
            return false;
        return !has_aspect_ratio()
            || (aspect_ratio->numerator() == other.aspect_ratio->numerator() && aspect_ratio->denominator() == other.aspect_ratio->denominator());
    }
};

}
