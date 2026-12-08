/*
 * Copyright (c) 2025-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16View.h>
#include <LibGfx/Forward.h>

namespace Web::HTML {

bool serialization_of_the_bitmap_supports_coding_independent_code_points(Utf16View type);

// Whether a serialization of the bitmap as a file of the type can include a color profile that indicates the color
// space. A bitmap in any other color space is converted to sRGB.
bool serialization_of_the_bitmap_supports_color_space(Utf16View type, Gfx::ColorSpace const&);

}
