/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Utf16FlyString.h>
#include <LibGfx/Font/Typeface.h>
#include <LibGfx/Forward.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/File.h>
#include <LibIPC/Forward.h>

class FontClientEndpoint;

namespace Gfx {

// The installed fonts of this process, which libgfx_rust keeps. A process installs its fonts once, before anything asks
// for one. Any thread may ask.
namespace FontDatabase {

// Has the font service at the other end of the transport match and open the fonts.
ErrorOr<void> install_font_service(IPC::ChannelEnd<FontClientEndpoint> const&, IPC::File catalog, u64 catalog_size, u64 generation);
// Has this process load the fonts at a file:// or resource:// URI by itself, or without one, the fonts of the platform.
void install_fonts_of_this_process(Optional<StringView> uri = {});
bool is_installed();

RefPtr<Font> get(Utf16FlyString const& family, float point_size, u16 weight, u16 width, u8 slope);
RefPtr<Typeface> get_typeface_by_id(SystemFontIdentifier);
RefPtr<Typeface> get_typeface_by_local_name(Utf16FlyString const&);
// The installed family that the platform matches for a family name: for a generic family, such as 'sans-serif', or for
// a family that the platform substitutes another for, such as a metric-compatible family for 'Arial'.
Optional<Utf16FlyString> resolve_family(Utf16FlyString const& family_name, u16 weight, u8 slope);
bool has_typeface_with_family_name(Utf16FlyString const& family_name);
// The installed font that has a code point which text in the base font lacks.
RefPtr<Typeface> fallback_typeface(u32 code_point, Font const& base_font, FaceStyle, bool prefer_color_emoji);

// The system UI font of a design, which answers with the style that it was asked for. A style always gives the same
// typeface. Null where the platform has no such fonts. The process may not have installed fonts yet.
RefPtr<Typeface> system_ui_typeface(SystemUIFontStyle);

// How many code points and styles the fallback fonts are remembered for.
size_t fallback_typeface_count();

}

}
