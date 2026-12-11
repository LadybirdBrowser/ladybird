/*
 * Copyright (c) 2025, blukai <init1@protonmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

namespace Gfx {

enum class FontHintingStyle {
    None,
    Slight,
    Normal,
    Full,
};

enum class FontSubpixelOrder {
    None,
    RGB,
    BGR,
    VerticalRGB,
    VerticalBGR,
};

enum class FontLcdFilter {
    None,
    Default,
    Light,
    Legacy,
};

struct FontRenderingOptions {
    FontHintingStyle hinting_style { FontHintingStyle::Normal };
    bool force_autohinting { false };
    bool allows_lcd_text { false };
};

}
