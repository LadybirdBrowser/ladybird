/*
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGUnitTypes
enum class SVGUnitType : u16 {
    Unknown = 0,
    UserSpaceOnUse = 1,
    ObjectBoundingBox = 2,
};

}
