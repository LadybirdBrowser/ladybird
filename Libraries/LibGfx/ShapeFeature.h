/*
 * Copyright (c) 2025, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Vector.h>

namespace Gfx {

struct ShapeFeature {
    char tag[4];
    u32 value;
    // Whether font-feature-settings set this feature, which keeps it in place over the optional ligatures that a
    // non-zero letter-spacing turns off: https://drafts.csswg.org/css-fonts-4/#feature-variation-precedence
    bool set_by_feature_settings { false };
    // Whether font-variant-caps asks for this feature, which font-feature-settings may also set: a request for small
    // capitals that a face lacks is synthesized. https://drafts.csswg.org/css-fonts-4/#font-variant-caps-prop
    bool requested_by_font_variant_caps { false };

    bool operator==(ShapeFeature const&) const = default;
    bool operator!=(ShapeFeature const&) const = default;
};

using ShapeFeatures = Vector<ShapeFeature, 4>;

}
