/*
 * Copyright (c) 2024, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWebCommon/CSS/SizeWithAspectRatio.h>
#include <LibWebCommon/PixelUnits.h>

namespace Web::CSS {

// https://drafts.csswg.org/css-images/#default-sizing
CSSPixelSize run_default_sizing_algorithm(
    Optional<CSSPixels> specified_width,
    Optional<CSSPixels> specified_height,
    SizeWithAspectRatio const& natural_size,
    CSSPixelSize default_size);

}
