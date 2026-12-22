/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/Resource.h>
#include <LibGfx/Font/SystemFontMatcher.h>
#include <LibGfx/RustFFI.h>

// NB: libgfx_rust matches fonts with Fontconfig. It writes the result with ladybird_gfx_match_font_file() below.
namespace Gfx::SystemFontMatcher {

Optional<SystemFontMatch> match_family_style(StringView family, u16 weight, u16 width, u8 slope)
{
    FFI::FfiFaceStyle style { .weight = weight, .width = width, .slope = slope };
    Optional<SystemFontMatch> match;
    FFI::system_font_rust_match_family_style(family.bytes(), &style, &match);
    return match;
}

bool code_point_match_depends_on_base_family()
{
    return false;
}

Optional<SystemFontMatch> match_code_point(u32 code_point, StringView, u16 weight, u16 width, u8 slope, bool prefer_color_emoji)
{
    FFI::FfiFaceStyle style { .weight = weight, .width = width, .slope = slope };
    Optional<SystemFontMatch> match;
    FFI::system_font_rust_match_code_point(code_point, &style, prefer_color_emoji, &match);
    return match;
}

Optional<Utf16FlyString> resolve_family(StringView family, u16 weight, u8 slope)
{
    auto name = FFI::system_font_rust_resolve_family(family.bytes(), weight, slope);
    if (name == 0)
        return {};
    return Utf16FlyString::adopt_raw(name);
}

}

extern "C" {
bool ladybird_gfx_match_font_file(ReadonlyBytes path, u32 ttc_index, void* match);
void ladybird_gfx_bundled_emoji_font_path(void* context, void (*sink)(void*, ReadonlyBytes));
}

extern "C" bool ladybird_gfx_match_font_file(ReadonlyBytes path, u32 ttc_index, void* match)
{
    auto file = Gfx::SystemFontMatcher::loadable_file(StringView { path }, ttc_index);
    if (!file.has_value())
        return false;
    *static_cast<Optional<Gfx::SystemFontMatch>*>(match) = file.release_value();
    return true;
}

extern "C" void ladybird_gfx_bundled_emoji_font_path(void* context, void (*sink)(void*, ReadonlyBytes))
{
    auto resource = Core::Resource::load_from_uri("resource://ladybird/Noto-COLRv1.ttf"sv);
    if (resource.is_error())
        return;
    auto path = resource.value()->filesystem_path();
    sink(context, path.bytes());
}
