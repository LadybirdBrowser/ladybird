/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Utf16FlyString.h>
#include <AK/Variant.h>
#include <LibGfx/Font/FontCatalog.h>
#include <LibGfx/Font/Typeface.h>

namespace Gfx {

// A face of an installed font file.
struct SystemFontFile {
    ByteString path;
    u32 ttc_index { 0 };
    FontFileFormat format { FontFileFormat::OpenType };

    bool operator==(SystemFontFile const&) const = default;
};

// An installed font that the client opens by its PostScript name, for faces whose data the platform does not load back.
struct PlatformFontName {
    String postscript_name;
};

using SystemFontMatch = Variant<SystemFontFile, PlatformFontName>;

// Matches installed fonts by the rules of the platform. Each face that a match gives is one that Typeface loads.
namespace SystemFontMatcher {

// The face for a family and a style, if the family is installed.
Optional<SystemFontMatch> match_family_style(StringView family, u16 weight, u16 width, u8 slope);

// The face for a code point that the fonts of a page do not have. Where the platform keeps a list of fallback fonts per
// font, the list of the installed family base_family names is searched first.
Optional<SystemFontMatch> match_code_point(u32 code_point, StringView base_family, u16 weight, u16 width, u8 slope, bool prefer_color_emoji);

// Whether match_code_point() can answer differently for different base families.
bool code_point_match_depends_on_base_family();

// The installed family that the platform matches for a family name: for a generic family, such as 'sans-serif', or for
// a family that the platform substitutes another for, such as a metric-compatible family for 'Arial'.
Optional<Utf16FlyString> resolve_family(StringView family, u16 weight, u8 slope);

ErrorOr<NonnullRefPtr<Typeface>> load(SystemFontMatch const&);

// The face of an installed font file at its canonical path, if Typeface loads it.
Optional<SystemFontFile> loadable_file(StringView path, u32 ttc_index);

}

}
