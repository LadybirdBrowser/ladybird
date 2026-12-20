/*
 * Copyright (c) 2024, Andrew Kaster <andrew@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/Utf16FlyString.h>
#include <LibGfx/Font/FontCatalog.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibGfx/Font/Typeface.h>

namespace Gfx {

class PathFontProvider final : public SystemFontProvider {
    AK_MAKE_NONCOPYABLE(PathFontProvider);
    AK_MAKE_NONMOVABLE(PathFontProvider);

public:
    AK_ALLOC_WITH_KMALLOC;

    PathFontProvider();
    virtual ~PathFontProvider() override;

    void load_all_fonts_from_uri(StringView);
    static void for_each_typeface_in_uri(StringView, HashTable<ByteString>& loaded_paths, Function<void(ByteString const& path, u32 ttc_index, FontFileFormat, NonnullRefPtr<Typeface>)>);

    virtual RefPtr<Gfx::Font> get_font(Utf16FlyString const& family, float point_size, unsigned weight, unsigned width, unsigned slope, Optional<FontVariationSettings> const& font_variation_settings = {}, Optional<Gfx::ShapeFeatures> const& shape_features = {}) override;
    virtual void for_each_typeface_with_family_name(Utf16FlyString const& family_name, Function<void(Typeface const&)>) override;
    virtual void for_each_face_with_family_name(Utf16FlyString const& family_name, Function<void(SystemFontFace const&)>) override;
    virtual bool has_typeface_with_family_name(Utf16FlyString const& family_name) override;

private:
    HashMap<Utf16FlyString, Vector<NonnullRefPtr<Typeface>>, AK::ASCIICaseInsensitiveUtf16FlyStringTraits> m_typeface_by_family;

    // Tracks files we've already loaded, to avoid mmap'ing the same .ttf/.otf/.ttc
    // multiple times when overlapping font directories are walked (fontconfig commonly
    // returns nested entries like /usr/share/fonts and /usr/share/fonts/truetype).
    HashTable<ByteString> m_loaded_paths;
};

}
