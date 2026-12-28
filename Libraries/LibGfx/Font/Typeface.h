/*
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/RefPtr.h>
#include <AK/Utf16FlyString.h>
#include <LibGfx/Font/FontPalette.h>
#include <LibGfx/Font/FontVariationSettings.h>
#include <LibGfx/Forward.h>
#include <LibGfx/RasterizerData.h>
#include <LibGfx/RustFFI.h>

namespace Gfx {

class Font;
struct TypefaceRasterizerData;

// The small capitals that a font draws for the font that hands it its letters. Rust reads the value as the case mapping
// the font shapes text with.
enum class SmallCapsVariant : u8 {
    None,
    // The face's uppercase glyphs at the size of small capitals: the font shapes text as uppercase.
    Synthesized,
    // The face's own small capitals: the font shapes text as lowercase, with them turned on.
    Native,
};

// The language whose case mapping a small caps variant shapes text with, as Rust reads it.
enum class CaseLanguage : u8 {
    Default,
    Turkic,
    Lithuanian,
    Greek,
    Armenian,
};

// https://drafts.csswg.org/css-fonts-4/#font-synthesis-intro
// How a font is drawn bolder or slanted than its face, where the face lacks the weight or style asked for.
struct FontSynthesis {
    bool bold { false };
    // The angle of a synthetic oblique, in degrees; positive slants the glyphs' tops toward the end of the line.
    float oblique_angle { 0 };
    // The small capitals the font draws for another font, and the language whose case mapping it shapes text with.
    SmallCapsVariant small_caps { SmallCapsVariant::None };
    CaseLanguage case_language { CaseLanguage::Default };
    // Whether the font may synthesize small capitals that font-variant-caps asks for and its face lacks.
    bool allows_small_caps { true };

    bool operator==(FontSynthesis const&) const = default;
};

// A pointer to a typeface is the typeface of libgfx_rust itself, which counts its references and makes every one of them.
class Typeface {
    AK_MAKE_NONCOPYABLE(Typeface);
    AK_MAKE_NONMOVABLE(Typeface);

public:
    void ref() const;
    void unref() const;

    Typeface() = delete;
    ~Typeface() = delete;

    FFI::TypefaceFacts const& facts() const { return *reinterpret_cast<FFI::TypefaceFacts const*>(this); }

    // Addresses can be reused after destruction, so per-thread caches and other processes name a typeface by a
    // monotonic identity.
    u64 id() const { return facts().id; }

    Utf16FlyString const& family() const { return facts().family; }
    u16 weight() const { return facts().style.weight; }
    u16 width() const { return facts().style.width; }
    u8 slope() const { return facts().style.slope; }

    ReadonlyBytes font_data() const LIFETIME_BOUND { return facts().font_data; }
    // What FFI::font_data_rust_ref() keeps the font data alive with. Null for a typeface without font data of its own.
    void const* font_data_owner() const { return font_data().is_empty() ? nullptr : facts().source; }
    u32 collection_index() const { return facts().ttc_index; }

    // What a rasterizer keeps with this typeface. The first call makes it.
    template<typename Callback>
    TypefaceRasterizerData& rasterizer_data(Callback make) const { return ensure_rasterizer_data<TypefaceRasterizerData>(facts().rasterizer_data, make); }

#ifdef AK_OS_MACOS
    // The CTFontRef of a typeface that CoreText gives without font data, which the typeface keeps. Null for any other
    // typeface.
    void const* core_text_font() const { return font_data().is_empty() ? facts().source : nullptr; }
    // The CTFontRef that draws a typeface with font data, where Skia would not make the same one from the data. The
    // caller releases it. Null for any other typeface.
    void const* create_core_text_font() const;
#endif
};

}

template<>
inline constexpr bool AllocatedWithCustomAllocator<Gfx::Typeface> = true;
