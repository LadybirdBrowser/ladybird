/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Utf16FlyString.h>
#include <AK/Variant.h>
#include <LibGfx/Font/Typeface.h>
#include <LibGfx/Forward.h>
#include <LibIPC/File.h>
#include <LibIPC/Forward.h>

namespace Gfx {

struct SystemFontFace {
    u16 weight { 0 };
    u16 width { 0 };
    u8 slope { 0 };
    Variant<NonnullRefPtr<Typeface>, SystemFontIdentifier> typeface;
};

// The installed fonts of this process, which libgfx_rust keeps. A process installs its fonts once, before anything asks
// for one. Any thread may ask.
namespace FontDatabase {

// Has the font service at the other end of the transport match and open the fonts.
ErrorOr<void> install_font_service(IPC::TransportHandle, IPC::File catalog, u64 catalog_size, u64 generation);
// Has this process load the fonts at a file:// or resource:// URI by itself, or without one, the fonts of the platform.
void install_fonts_of_this_process(Optional<StringView> uri = {});
bool is_installed();

RefPtr<Font> get(Utf16FlyString const& family, float point_size, u16 weight, u16 width, u8 slope, Optional<FontVariationSettings> const& = {}, Optional<ShapeFeatures> const& = {});
RefPtr<Typeface> get_typeface_by_id(SystemFontIdentifier);
RefPtr<Typeface> get_typeface_by_local_name(Utf16FlyString const&);
// The installed family that the platform matches for a family name: for a generic family, such as 'sans-serif', or for
// a family that the platform substitutes another for, such as a metric-compatible family for 'Arial'.
Optional<Utf16FlyString> resolve_family(Utf16FlyString const& family_name, u16 weight, u8 slope);
// NB: The callback must not ask for fonts.
void for_each_face_with_family_name(Utf16FlyString const& family_name, Function<void(SystemFontFace const&)>);
bool has_typeface_with_family_name(Utf16FlyString const& family_name);
RefPtr<Typeface> load_face(SystemFontFace const&);

// How many code points and styles the fallback fonts are remembered for.
size_t fallback_typeface_count();

}

}
