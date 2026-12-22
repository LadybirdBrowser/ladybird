/*
 * Copyright (c) 2022-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibWeb/Platform/FontPlugin.h>
#include <LibWeb/StyleEngineRustFFI.h>

namespace Web::Platform {

void FontPlugin::install(bool is_layout_test_mode)
{
    if (!Gfx::FontDatabase::is_installed())
        Gfx::FontDatabase::install_fonts_of_this_process();
    CSS::StyleEngineFFI::font_plugin_install(is_layout_test_mode);
}

NonnullRefPtr<Gfx::Font const> FontPlugin::default_font(float point_size)
{
    return adopt_ref(*static_cast<Gfx::Font const*>(CSS::StyleEngineFFI::font_plugin_default_font(point_size)));
}

void FontPlugin::set_system_font_family(Utf16FlyString const& system_font_family)
{
    CSS::StyleEngineFFI::font_plugin_set_system_font_family(&system_font_family);
}

}
