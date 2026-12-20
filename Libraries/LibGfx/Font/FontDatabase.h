/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Function.h>
#include <AK/HashFunctions.h>
#include <AK/OwnPtr.h>
#include <AK/RefPtr.h>
#include <AK/Utf16FlyString.h>
#include <AK/Variant.h>
#include <AK/kmalloc.h>
#include <LibGfx/Font/Typeface.h>
#include <LibGfx/Forward.h>

namespace Gfx {

struct SystemFontFace {
    u16 weight { 0 };
    u16 width { 0 };
    u8 slope { 0 };
    Variant<NonnullRefPtr<Typeface>, SystemFontIdentifier> typeface;
};

class SystemFontProvider {
public:
    virtual ~SystemFontProvider();

    virtual RefPtr<Gfx::Font> get_font(Utf16FlyString const& family, float point_size, unsigned weight, unsigned width, unsigned slope, Optional<FontVariationSettings> const& font_variation_settings = {}, Optional<Gfx::ShapeFeatures> const& shape_features = {}) = 0;
    virtual void for_each_typeface_with_family_name(Utf16FlyString const& family_name, Function<void(Typeface const&)>) = 0;
    virtual void for_each_face_with_family_name(Utf16FlyString const& family_name, Function<void(SystemFontFace const&)>) = 0;
    virtual bool has_typeface_with_family_name(Utf16FlyString const& family_name) = 0;
    virtual RefPtr<Typeface> get_typeface_by_id(u64 generation, u64 face_id);
    virtual RefPtr<Typeface> get_typeface_by_local_name(String const&);
    virtual RefPtr<Gfx::Font> get_font_for_code_point(u32 code_point, StringView base_family, float point_size, u16 weight, u16 width, u8 slope, bool prefer_color_emoji);
    virtual Optional<Utf16FlyString> resolve_family(StringView family_name, u16 weight, u8 slope);
};

class FontDatabase {
public:
    AK_ALLOC_WITH_KMALLOC;

    static FontDatabase& the();
    SystemFontProvider& install_system_font_provider(NonnullOwnPtr<SystemFontProvider>);

    RefPtr<Gfx::Font> get(Utf16FlyString const& family, float point_size, unsigned weight, unsigned width, unsigned slope, Optional<FontVariationSettings> const& font_variation_settings = {}, Optional<Gfx::ShapeFeatures> const& shape_features = {});
    RefPtr<Gfx::Font> get_font_for_code_point(u32 code_point, StringView base_family, float point_size, u16 weight, u16 width, u8 slope, bool prefer_color_emoji);
    RefPtr<Typeface> get_typeface_by_id(u64 generation, u64 face_id);
    RefPtr<Typeface> get_typeface_by_local_name(String const&);
    Optional<Utf16FlyString> resolve_family(StringView family_name, u16 weight, u8 slope);
    void for_each_typeface_with_family_name(Utf16FlyString const& family_name, Function<void(Typeface const&)>);
    void for_each_face_with_family_name(Utf16FlyString const& family_name, Function<void(SystemFontFace const&)>);
    bool has_typeface_with_family_name(Utf16FlyString const& family_name);
    RefPtr<Typeface> load_face(SystemFontFace const&);

    static Vector<ByteString> font_paths();

private:
    FontDatabase();
    ~FontDatabase() = default;

    OwnPtr<SystemFontProvider> m_system_font_provider;
};

}
