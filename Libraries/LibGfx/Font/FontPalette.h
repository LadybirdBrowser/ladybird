/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Vector.h>
#include <LibGfx/Color.h>

namespace Gfx {

// https://drafts.csswg.org/css-fonts-4/#override-color
struct FontPaletteOverride {
    u16 index { 0 };
    Color color;

    bool operator==(FontPaletteOverride const&) const = default;
};

// The palette of a color font that text is drawn with: one of the font's CPAL palettes, with some of its entries
// replaced.
// https://drafts.csswg.org/css-fonts-4/#font-palette-prop
struct FontPalette {
    u16 index { 0 };
    Vector<FontPaletteOverride> overrides;

    bool is_default() const { return index == 0 && overrides.is_empty(); }
    bool operator==(FontPalette const&) const = default;
};

}
