/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/Canvas/PredefinedColorSpace.h>

namespace Web::HTML {

static_assert(to_underlying(Bindings::PredefinedColorSpace::Srgb) == 0);
static_assert(to_underlying(Bindings::PredefinedColorSpace::SrgbLinear) == 1);
static_assert(to_underlying(Bindings::PredefinedColorSpace::DisplayP3) == 2);
static_assert(to_underlying(Bindings::PredefinedColorSpace::DisplayP3Linear) == 3);

Bindings::PredefinedColorSpace predefined_color_space_from_underlying(u8 value)
{
    VERIFY(value <= to_underlying(Bindings::PredefinedColorSpace::DisplayP3Linear));
    return static_cast<Bindings::PredefinedColorSpace>(value);
}

}
