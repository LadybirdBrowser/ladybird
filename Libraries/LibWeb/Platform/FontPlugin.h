/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/Utf16FlyString.h>
#include <LibGfx/Forward.h>
#include <LibWeb/Export.h>

namespace Web::Platform {

// The fonts that the platform draws text in where a page names none of its own, which
// Rust/src/platform/font_plugin.rs chooses.
class WEB_API FontPlugin {
public:
    // Without installed fonts, this process loads the fonts of the platform by itself.
    static void install(bool is_layout_test_mode);

    static NonnullRefPtr<Gfx::Font const> default_font(float point_size);
    static void set_system_font_family(Utf16FlyString const&);
};

}
