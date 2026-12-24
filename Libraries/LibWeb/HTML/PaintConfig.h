/*
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibGfx/Rect.h>

namespace Web::HTML {

// Matching ForceDarkSettings::default() on the Rust side; tests vary them through internals to isolate one role from the
// others. A negative background threshold stands for the Oklab midpoint.
inline constexpr i32 default_force_dark_foreground_threshold = 150;
inline constexpr i32 default_force_dark_background_threshold = -1;

struct PaintConfig {
    bool paint_overlay { false };
    // Cuts what a recording keeps for the next one to copy from as finely as it goes. Tests of what a change records
    // again ask for it: their pages are too small to span the rows a recording is otherwise cut along.
    bool records_in_finest_runs { false };
    // Records everything the document paints and not just what shows in a window around the viewport. A screenshot,
    // which may be of more than the viewport, and a dump of the display list ask for it.
    bool records_whole_document { false };
    // Notes beside the records which box and phase recorded each and the text each glyph run draws, which only a
    // dump of the display list reads.
    bool notes_record_origins { false };
    bool should_show_line_box_borders { false };
    bool should_show_caret_hit_test_debug_overlay { false };
    bool force_dark_enabled { false };
    i32 force_dark_foreground_threshold { default_force_dark_foreground_threshold };
    i32 force_dark_background_threshold { default_force_dark_background_threshold };
    Optional<Gfx::IntRect> canvas_fill_rect {};

    bool operator==(PaintConfig const& other) const = default;
};

}
