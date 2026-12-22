/*
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/ByteString.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <AK/Utf16FlyString.h>
#include <AK/Variant.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/MappedFile.h>
#include <LibGfx/Font/FontPalette.h>
#include <LibGfx/Font/FontVariationSettings.h>
#include <LibGfx/Forward.h>
#include <LibGfx/RasterizerData.h>
#include <LibGfx/RustFFI.h>
#include <LibGfx/ShapeFeature.h>
#include <LibIPC/Forward.h>

#define POINTS_PER_INCH 72.0f
#define DEFAULT_DPI 96

struct hb_face_t;
struct hb_font_t;

namespace Gfx {

class Font;
struct TypefaceRasterizerData;

// The weight and the width use the scales of the OS/2 table. The slope is 0 for upright, 1 for italic and 2 for oblique.
struct FaceStyle {
    u16 weight { 400 };
    u16 width { 5 };
    u8 slope { 0 };

    bool operator==(FaceStyle const&) const = default;
};

struct SystemFontIdentifier {
    u64 generation { 0 };
    u64 face_id { 0 };

    bool operator==(SystemFontIdentifier const&) const = default;
};

// The designs of the system UI font that CSS can name.
enum class SystemUIFontKind : u8 {
    System,
    Serif,
    Monospace,
    Rounded,
};

struct SystemUIFontStyle {
    SystemUIFontKind kind;
    u16 weight;
    u16 width;
    u8 slope;
};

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

// https://drafts.csswg.org/css-fonts-4/#font-synthesis-weight
// https://drafts.csswg.org/css-fonts-4/#font-synthesis-style
// What a request for text at this weight and slope (0 normal, 1 italic, 2 oblique) asks to be synthesized of a font
// made of the typeface with these variations, where the request allows synthesis of weight and of style.
struct FontSynthesisRequest {
    int weight { 400 };
    int slope { 0 };
    // The angle of the oblique style the request asks for, in degrees.
    float oblique_angle { 14 };
    bool allows_weight { true };
    bool allows_style { true };
    bool allows_small_caps { true };
};

// https://drafts.csswg.org/css-fonts-4/#font-metrics-override-desc
// The ascent, descent and line gap that an @font-face rule gives its face, as fractions of the font's size.
struct FontMetricsOverrides {
    Optional<float> ascent;
    Optional<float> descent;
    Optional<float> line_gap;

    bool operator==(FontMetricsOverrides const&) const = default;
};

// A name of a face from its name table, in US English, or else in the first language that the face has it in.
Optional<String> face_name(hb_face_t*, u16 name_id);

// A pointer to a typeface is the typeface of libgfx_rust itself, which counts its references. Only the functions here that
// load a typeface make one.
class Typeface {
    AK_MAKE_NONCOPYABLE(Typeface);
    AK_MAKE_NONMOVABLE(Typeface);

public:
    // What a typeface was made from, which it keeps alive for as long as it uses the font data or the HarfBuzz face.
    struct Source : public AtomicRefCounted<Source> {
        virtual ~Source() = default;

        // Encodes what another process makes the same typeface from.
        virtual void encode_for_ipc(IPC::Encoder&, u32 ttc_index) const = 0;
    };

    struct FontDataBacking final : public Source {
        using Storage = Variant<Core::AnonymousBuffer, NonnullOwnPtr<Core::MappedFile>>;

        // Another process can open the font data by its file path, if it has one.
        explicit FontDataBacking(Storage storage, Optional<ByteString> file_path = {})
            : storage(move(storage))
            , file_path(move(file_path))
        {
        }

        ReadonlyBytes bytes() const;
        virtual void encode_for_ipc(IPC::Encoder&, u32 ttc_index) const override;

        Storage storage;
        Optional<ByteString> file_path;
    };

    // The face of font data that FreeType loads as an SFNT font and that HarfBuzz reads, so that both shaping and every
    // rasterizer have the face. The upper 16 bits of the index select a named instance of a variable face, from 1.
    static ErrorOr<NonnullRefPtr<Typeface>> try_load_from_font_data(NonnullRefPtr<FontDataBacking>, u32 ttc_index = 0, Optional<SystemFontIdentifier> = {});
    static ErrorOr<NonnullRefPtr<Typeface>> try_load_from_anonymous_buffer(Core::AnonymousBuffer, u32 ttc_index = 0, Optional<SystemFontIdentifier> = {});
    // The face of a font file, which may be a WOFF or a WOFF2 file.
    static ErrorOr<NonnullRefPtr<Typeface>> try_load_from_temporary_memory(ReadonlyBytes bytes, u32 ttc_index = 0, Optional<SystemFontIdentifier> = {});

    // The SFNT font that a WOFF or a WOFF2 file packages, or a copy of any other font file.
    static ErrorOr<Core::AnonymousBuffer> unpack_font_file(ReadonlyBytes);

    // The face of a HarfBuzz face that comes without its font data, whose reference this takes over. A typeface that the
    // platform picked for a style answers with that style, whatever its tables say.
    static NonnullRefPtr<Typeface> create_without_font_data(NonnullRefPtr<Source>, hb_face_t*, Optional<FaceStyle> fixed_style, Optional<SystemFontIdentifier>);

    void ref() const;
    void unref() const;

    Typeface() = delete;
    ~Typeface() = delete;

    FFI::TypefaceFacts const& facts() const { return *reinterpret_cast<FFI::TypefaceFacts const*>(this); }

    // Addresses can be reused after destruction, so per-thread caches and other processes name a typeface by a
    // monotonic identity.
    u64 id() const { return facts().id; }

    using DestructionObserver = void (*)(u64 typeface_id);
    static void set_destruction_observer(DestructionObserver);

    u32 glyph_count() const { return facts().glyph_count; }
    u16 units_per_em() const { return facts().units_per_em; }
    Utf16FlyString const& family() const { return facts().family; }
    u16 weight() const { return facts().style.weight; }
    u16 width() const { return facts().style.width; }
    u8 slope() const { return facts().style.slope; }

    ReadonlyBytes font_data() const LIFETIME_BOUND { return facts().font_data; }
    // What keeps the font data alive. Null for a typeface without font data of its own.
    RefPtr<FontDataBacking> font_data_backing() const;
    u32 collection_index() const { return facts().ttc_index; }

    [[nodiscard]] NonnullRefPtr<Font> font(float point_size, FontVariationSettings const& variations = {}, Gfx::ShapeFeatures const& shape_features = {}, FontSynthesis synthesis = {}, FontMetricsOverrides const& metrics_overrides = {}, FontPalette const& palette = {}) const;
    // A font that measures and shapes text like font() but draws nothing. Each call makes a new font.
    [[nodiscard]] NonnullRefPtr<Font> invisible_font(float point_size, FontVariationSettings const& variations = {}, Gfx::ShapeFeatures const& shape_features = {}, FontSynthesis synthesis = {}, FontMetricsOverrides const& metrics_overrides = {}, FontPalette const& palette = {}) const;

    // https://learn.microsoft.com/en-us/typography/opentype/spec/cpal
    // How many palettes the face's CPAL table has, and the first of them that is usable with a light or a dark
    // background, if any.
    u16 color_palette_count() const;
    enum class PaletteBackground : u8 {
        Light,
        Dark,
    };
    Optional<u16> color_palette_usable_with(PaletteBackground) const;

    Optional<SystemFontIdentifier> system_font_identifier() const;

    hb_face_t* harfbuzz_typeface() const { return static_cast<hb_face_t*>(facts().harfbuzz_face); }

    // Whether the face has a cmap subtable of the Windows symbol encoding, which marks a font of symbols rather than of
    // text, even where its other subtables map letters (to ornaments, e.g.).
    bool is_symbol_font() const { return facts().is_symbol_font; }
    // Whether the face has an axis that makes it italic or slanted.
    bool has_slope_axis() const { return facts().has_slope_axis; }

    // How a font of this typeface, with these variations, has to be synthesized to show the weight and the slope that
    // the request asks for.
    FontSynthesis synthesis_for(FontSynthesisRequest const&, FontVariationSettings const&) const;

    ErrorOr<Vector<String>> local_font_names() const;
    Optional<String> postscript_name() const;

    // What a rasterizer keeps with this typeface. The first call makes it.
    template<typename Callback>
    TypefaceRasterizerData& rasterizer_data(Callback make) const { return ensure_rasterizer_data<TypefaceRasterizerData>(facts().rasterizer_data, make); }

    // How a typeface is encoded for another process.
    enum class FontDataFormat : u8 {
        RawFontData,
        MappedFile,
        SystemUIFont,
        SystemFontId,
        PlatformFontName,
    };
};

}

template<>
inline constexpr bool AllocatedWithCustomAllocator<Gfx::Typeface> = true;

namespace IPC {

template<>
ErrorOr<void> encode(Encoder&, Gfx::Typeface const&);

template<>
ErrorOr<NonnullRefPtr<Gfx::Typeface const>> decode(Decoder&);

template<>
ErrorOr<void> encode(Encoder&, Gfx::SystemUIFontStyle const&);

template<>
ErrorOr<Gfx::SystemUIFontStyle> decode(Decoder&);

}
