/*
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/ByteString.h>
#include <AK/HashMap.h>
#include <AK/Mutex.h>
#include <AK/Once.h>
#include <AK/Optional.h>
#include <AK/QuickSort.h>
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
#include <LibGfx/ShapeFeature.h>
#include <LibIPC/Forward.h>

#define POINTS_PER_INCH 72.0f
#define DEFAULT_DPI 96

struct hb_face_t;
struct hb_font_t;

namespace Gfx {

class Font;
struct TypefaceRasterizerData;

namespace FFI {

struct Face;
struct FfiFaceFacts;

}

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

struct FontCacheKey {
    float point_size;
    Vector<FontVariationAxis> axes;
    Gfx::ShapeFeatures shape_features;
    FontSynthesis synthesis;
    FontMetricsOverrides metrics_overrides;
    FontPalette palette;

    // Sizes and values compare by their bits, as the hash reads them, so that a key with NaN finds itself.
    bool operator==(FontCacheKey const& other) const
    {
        if (bit_cast<u32>(point_size) != bit_cast<u32>(other.point_size) || axes.size() != other.axes.size() || shape_features != other.shape_features
            || synthesis.bold != other.synthesis.bold || bit_cast<u32>(synthesis.oblique_angle) != bit_cast<u32>(other.synthesis.oblique_angle)
            || synthesis.small_caps != other.synthesis.small_caps || synthesis.case_language != other.synthesis.case_language
            || synthesis.allows_small_caps != other.synthesis.allows_small_caps || metrics_overrides != other.metrics_overrides || palette != other.palette)
            return false;
        for (size_t index = 0; index < axes.size(); ++index) {
            if (axes[index].tag != other.axes[index].tag || bit_cast<u32>(axes[index].value) != bit_cast<u32>(other.axes[index].value))
                return false;
        }
        return true;
    }

    unsigned hash() const
    {
        auto h = pair_int_hash(bit_cast<u32>(point_size), axes.size());
        for (auto const& axis : axes)
            h = pair_int_hash(h, pair_int_hash(axis.tag.to_u32(), bit_cast<u32>(axis.value)));
        h = pair_int_hash(h, Traits<Gfx::ShapeFeatures>::hash(shape_features));
        h = pair_int_hash(h, pair_int_hash(synthesis.bold | (to_underlying(synthesis.small_caps) << 1) | (synthesis.allows_small_caps << 3) | (to_underlying(synthesis.case_language) << 4), bit_cast<u32>(synthesis.oblique_angle)));
        for (auto override : { metrics_overrides.ascent, metrics_overrides.descent, metrics_overrides.line_gap })
            h = pair_int_hash(h, override.has_value() ? (*override == 0 ? 0u : bit_cast<u32>(*override)) : 0xffffffffu);
        h = pair_int_hash(h, palette.hash());
        return h;
    }
};

// A name of a face from its name table, in US English, or else in the first language that the face has it in.
Optional<String> face_name(hb_face_t*, u16 name_id);

class Typeface : public AtomicRefCounted<Typeface> {
public:
    struct FontDataBacking final : AtomicRefCounted<FontDataBacking> {
        using Storage = Variant<Core::AnonymousBuffer, NonnullOwnPtr<Core::MappedFile>>;

        explicit FontDataBacking(Storage storage)
            : storage(move(storage))
        {
        }

        ReadonlyBytes bytes() const;

        Storage storage;
    };

    // The face of font data that FreeType loads as an SFNT font and that HarfBuzz reads, so that both shaping and every
    // rasterizer have the face. The upper 16 bits of the index select a named instance of a variable face, from 1.
    static ErrorOr<NonnullRefPtr<Typeface>> try_load_from_font_data(NonnullRefPtr<FontDataBacking>, u32 ttc_index = 0);
    static ErrorOr<NonnullRefPtr<Typeface>> try_load_from_mapped_file(NonnullOwnPtr<Core::MappedFile>, u32 ttc_index = 0);
    static ErrorOr<NonnullRefPtr<Typeface>> try_load_from_anonymous_buffer(Core::AnonymousBuffer, u32 ttc_index = 0);
    static ErrorOr<NonnullRefPtr<Typeface>> try_load_from_temporary_memory(ReadonlyBytes bytes, u32 ttc_index = 0);

    virtual ~Typeface();

    u64 id() const { return m_id; }

    using DestructionObserver = void (*)(u64 typeface_id);
    static void set_destruction_observer(DestructionObserver);

    u32 glyph_count() const;
    u16 units_per_em() const;
    Utf16FlyString const& family() const;
    u16 weight() const;
    u16 width() const;
    u8 slope() const;

    ReadonlyBytes font_data() const LIFETIME_BOUND { return m_font_data ? m_font_data->bytes() : ReadonlyBytes {}; }
    // What keeps the font data alive. Null for a typeface without font data of its own.
    RefPtr<FontDataBacking> font_data_backing() const { return m_font_data; }
    u32 collection_index() const { return m_ttc_index; }

    [[nodiscard]] NonnullRefPtr<Font> font(float point_size, FontVariationSettings const& variations = {}, Gfx::ShapeFeatures const& shape_features = {}, FontSynthesis synthesis = {}, FontMetricsOverrides const& metrics_overrides = {}, FontPalette palette = {}) const;
    // A font that measures and shapes text like font() but draws nothing. Each call makes a new font.
    [[nodiscard]] NonnullRefPtr<Font> invisible_font(float point_size, FontVariationSettings const& variations = {}, Gfx::ShapeFeatures const& shape_features = {}, FontSynthesis synthesis = {}, FontMetricsOverrides const& metrics_overrides = {}, FontPalette palette = {}) const;

    // https://learn.microsoft.com/en-us/typography/opentype/spec/cpal
    // How many palettes the face's CPAL table has, and the first of them that is usable with a light or a dark
    // background, if any.
    u16 color_palette_count() const;
    enum class PaletteBackground : u8 {
        Light,
        Dark,
    };
    Optional<u16> color_palette_usable_with(PaletteBackground) const;

    void set_system_font_identifier(SystemFontIdentifier identifier) { m_system_font_identifier = identifier; }
    Optional<SystemFontIdentifier> system_font_identifier() const { return m_system_font_identifier; }

    void set_file_path(ByteString file_path) { m_file_path = move(file_path); }

    hb_face_t* harfbuzz_typeface() const;
    FFI::Face const& face() const;
    // What the tables of the face say about it.
    FFI::FfiFaceFacts const& face_facts() const;

    // Whether the face has a cmap subtable of the Windows symbol encoding, which marks a font of symbols rather than of
    // text, even where its other subtables map letters (to ornaments, e.g.).
    bool is_symbol_font() const;
    // Whether the face has an axis that makes it italic or slanted.
    bool has_slope_axis() const;

    // How a font of this typeface, with these variations, has to be synthesized to show the weight and the slope that
    // the request asks for.
    FontSynthesis synthesis_for(FontSynthesisRequest const&, FontVariationSettings const&) const;

    // The style of a font of this typeface with these variations.
    FaceStyle style_for_variations(ReadonlySpan<FontVariationAxis>) const;
    ErrorOr<Vector<String>> local_font_names() const;
    Optional<String> postscript_name() const;

    // What a rasterizer keeps with this typeface. The first call makes it.
    template<typename Callback>
    TypefaceRasterizerData& rasterizer_data(Callback make) const { return m_rasterizer_data.get(make); }

    // Union of all glyph bounding boxes as recorded in the `head` table, in font units with y pointing up.
    // is_empty() when the face has no usable `head` table (e.g. bitmap-only fonts).
    struct BoundingBoxInFontUnits {
        i16 x_min { 0 };
        i16 y_min { 0 };
        i16 x_max { 0 };
        i16 y_max { 0 };
        u16 units_per_em { 0 };

        bool is_empty() const { return x_min >= x_max || y_min >= y_max || units_per_em == 0; }
    };
    BoundingBoxInFontUnits bounding_box_in_font_units() const;

    template<typename T>
    bool fast_is() const = delete;

    virtual bool is_core_text() const { return false; }

protected:
    enum class FontDataFormat : u8 {
        RawFontData,
        MappedFile,
        SystemUIFont,
        SystemFontId,
        PlatformFontName,
    };

    // A typeface without font data of its own.
    Typeface();

    virtual void encode_font_data_for_ipc(IPC::Encoder&) const;
    virtual hb_face_t* create_harfbuzz_face() const;
    // A typeface that the platform picked for a style answers with that style, whatever its tables say.
    virtual Optional<FaceStyle> fixed_style() const { return {}; }

private:
    Typeface(NonnullRefPtr<FontDataBacking>, u32 ttc_index);

    friend class Font;

    template<typename T>
    friend ErrorOr<void> IPC::encode(IPC::Encoder&, T const&);

    template<typename T>
    friend ErrorOr<T> IPC::decode(IPC::Decoder&);

    RefPtr<FontDataBacking> m_font_data;
    u32 m_ttc_index { 0 };
    Optional<SystemFontIdentifier> m_system_font_identifier;
    Optional<ByteString> m_file_path;

    // A font that is being destroyed leaves the cache of its typeface.
    void forget_font(Font const&) const;

    // Addresses can be reused after destruction, so per-thread caches and other processes name a typeface by a
    // monotonic identity.
    u64 m_id { 0 };

    mutable Mutex m_fonts_mutex;
    // The fonts that are alive. A font does not keep itself here, so it holds its typeface without a reference cycle.
    mutable HashMap<FontCacheKey, Font*> m_fonts;
    mutable OnceFlag m_face_once;
    mutable FFI::Face* m_face { nullptr };
    RasterizerDataSlot<TypefaceRasterizerData> m_rasterizer_data;
};

}

template<>
struct AK::Traits<Gfx::FontCacheKey> : public AK::DefaultTraits<Gfx::FontCacheKey> {
    static unsigned hash(Gfx::FontCacheKey const& key)
    {
        return key.hash();
    }
};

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
