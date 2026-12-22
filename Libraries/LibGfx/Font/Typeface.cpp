/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <harfbuzz/hb-ot.h>
#include <harfbuzz/hb.h>

#include <AK/Array.h>
#include <AK/Atomic.h>
#include <AK/Diagnostics.h>
#include <AK/NeverDestroyed.h>
#include <AK/Utf16String.h>
#include <LibCore/File.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibGfx/Font/FontVariationSettings.h>
#include <LibGfx/Font/Typeface.h>
#include <LibGfx/RustFFI.h>
#ifdef AK_OS_MACOS
#    include <LibGfx/Font/TypefaceCoreText.h>
#endif
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>

namespace Gfx {

Optional<String> face_name(hb_face_t* face, u16 name_id)
{
    auto name = FFI::face_rust_name(face, name_id);
    if (name == 0)
        return {};
    return Utf16String::adopt_raw(name).to_utf8();
}

ErrorOr<Vector<String>> Typeface::local_font_names() const
{
    // https://drafts.csswg.org/css-fonts-4/#local-font-fallback
    // NB: local() identifies a face by its full name or PostScript name, never by its family.
    Vector<String> names;
    for (auto name_id : { HB_OT_NAME_ID_FULL_NAME, HB_OT_NAME_ID_POSTSCRIPT_NAME }) {
        if (auto name = face_name(harfbuzz_typeface(), name_id); name.has_value())
            TRY(names.try_append(name.release_value()));
    }
    return names;
}

Optional<String> Typeface::postscript_name() const
{
    return face_name(harfbuzz_typeface(), HB_OT_NAME_ID_POSTSCRIPT_NAME);
}

Utf16FlyString const& Typeface::family() const
{
    // NB: The face lends the word of its family name, which it keeps for as long as it lives.
    static_assert(sizeof(Utf16FlyString) == sizeof(FFI::FfiFaceFacts::family));
    return reinterpret_cast<Utf16FlyString const&>(face_facts().family);
}

u16 Typeface::weight() const
{
    return style_for_variations({}).weight;
}

u16 Typeface::width() const
{
    return style_for_variations({}).width;
}

u8 Typeface::slope() const
{
    return style_for_variations({}).slope;
}

ReadonlyBytes Typeface::FontDataBacking::bytes() const
{
    return storage.visit(
        [](Core::AnonymousBuffer const& anonymous_buffer) { return anonymous_buffer.bytes(); },
        [](NonnullOwnPtr<Core::MappedFile> const& mapped_file) { return mapped_file->bytes(); });
}

// Font data must have a face that FreeType loads as an SFNT font and that HarfBuzz reads.
static ErrorOr<void> validate_face(ReadonlyBytes bytes, u32 ttc_index)
{
    size_t error_length = 0;
    if (auto const* error = FFI::face_rust_validate(bytes.data(), bytes.size(), ttc_index, &error_length))
        return Error::from_string_view(StringView { error, error_length });
    return {};
}

ErrorOr<NonnullRefPtr<Typeface>> Typeface::try_load_from_font_data(NonnullRefPtr<FontDataBacking> font_data, u32 ttc_index)
{
    TRY(validate_face(font_data->bytes(), ttc_index));
    return adopt_ref(*new Typeface(move(font_data), ttc_index));
}

ErrorOr<NonnullRefPtr<Typeface>> Typeface::try_load_from_mapped_file(NonnullOwnPtr<Core::MappedFile> mapped_file, u32 ttc_index)
{
    return try_load_from_font_data(make_ref_counted<FontDataBacking>(move(mapped_file)), ttc_index);
}

ErrorOr<NonnullRefPtr<Typeface>> Typeface::try_load_from_anonymous_buffer(Core::AnonymousBuffer anonymous_buffer, u32 ttc_index)
{
    return try_load_from_font_data(make_ref_counted<FontDataBacking>(move(anonymous_buffer)), ttc_index);
}

ErrorOr<NonnullRefPtr<Typeface>> Typeface::try_load_from_temporary_memory(ReadonlyBytes bytes, u32 ttc_index)
{
    auto anonymous_buffer = TRY(Core::AnonymousBuffer::create_with_size(bytes.size()));
    if (!bytes.is_empty())
        memcpy(anonymous_buffer.data<void>(), bytes.data(), bytes.size());
    return try_load_from_anonymous_buffer(move(anonymous_buffer), ttc_index);
}

static Atomic<u64> s_next_typeface_id { 1 };
static Atomic<Typeface::DestructionObserver> s_destruction_observer { nullptr };

void Typeface::set_destruction_observer(DestructionObserver observer)
{
    s_destruction_observer.store(observer, AK::MemoryOrder::memory_order_release);
}

Typeface::Typeface()
    : m_id(s_next_typeface_id.fetch_add(1, AK::MemoryOrder::memory_order_relaxed))
{
    VERIFY(m_id != 0);
}

Typeface::Typeface(NonnullRefPtr<FontDataBacking> font_data, u32 ttc_index)
    : Typeface()
{
    m_font_data = move(font_data);
    m_ttc_index = ttc_index;
}

Typeface::~Typeface()
{
    if (auto observer = s_destruction_observer.load(AK::MemoryOrder::memory_order_acquire))
        observer(m_id);
    if (m_face)
        FFI::face_rust_destroy(m_face);
}

namespace {

// The fonts that were made last. Text asks for the same fonts again and again, so a font stays alive for a while after
// its last holder drops it, and keeps its id and the data of its rasterizer when it comes back.
struct RecentFonts {
    static constexpr size_t capacity = 256;

    Mutex mutex;
    Array<RefPtr<Font const>, capacity> fonts;
    size_t next_index { 0 };
};

void keep_recent_font(NonnullRefPtr<Font const> font)
{
    static NeverDestroyed<RecentFonts> recent_fonts;
    RefPtr<Font const> oldest_font;
    {
        MutexLocker locker { recent_fonts->mutex };
        oldest_font = exchange(recent_fonts->fonts[recent_fonts->next_index], move(font));
        recent_fonts->next_index = (recent_fonts->next_index + 1) % RecentFonts::capacity;
    }
    // NB: The oldest font is released after the lock, because releasing it can destroy the font and its typeface.
}

}

NonnullRefPtr<Font> Typeface::font(float point_size, FontVariationSettings const& variations, Gfx::ShapeFeatures const& shape_features, FontSynthesis synthesis, FontMetricsOverrides const& metrics_overrides, FontPalette palette) const
{
    RefPtr<Font> font;
    {
        MutexLocker locker { m_fonts_mutex };
        FontCacheKey key { point_size, variations.to_sorted_list(), shape_features, synthesis, metrics_overrides, palette };

        // A font that another thread is destroying cannot be referenced any more, and a new font replaces it.
        if (auto it = m_fonts.find(key); it != m_fonts.end() && it->value->try_ref())
            return adopt_ref(*it->value);

        font = adopt_ref(*new Font(*this, point_size, point_size, variations, shape_features, synthesis, metrics_overrides, move(palette)));
        m_fonts.set(move(key), font.ptr());
    }
    keep_recent_font(*font);
    return font.release_nonnull();
}

NonnullRefPtr<Font> Typeface::invisible_font(float point_size, FontVariationSettings const& variations, Gfx::ShapeFeatures const& shape_features, FontSynthesis synthesis, FontMetricsOverrides const& metrics_overrides, FontPalette palette) const
{
    auto font = adopt_ref(*new Font(*this, point_size, point_size, variations, shape_features, synthesis, metrics_overrides, move(palette)));
    font->m_is_invisible = true;
    return font;
}

void Typeface::forget_font(Font const& font) const
{
    MutexLocker locker { m_fonts_mutex };
    FontCacheKey key { font.point_size(), font.variation_settings().to_sorted_list(), font.features(), font.synthesis(), font.metrics_overrides(), font.palette() };
    // Invisible variants are not in the cache, and a newer font may have replaced this one.
    if (auto it = m_fonts.find(key); it != m_fonts.end() && it->value == &font)
        m_fonts.remove(it);
}

u16 Typeface::color_palette_count() const
{
    return hb_ot_color_palette_get_count(harfbuzz_typeface());
}

Optional<u16> Typeface::color_palette_usable_with(PaletteBackground background) const
{
    auto* face = harfbuzz_typeface();
    auto flag = background == PaletteBackground::Light ? HB_OT_COLOR_PALETTE_FLAG_USABLE_WITH_LIGHT_BACKGROUND : HB_OT_COLOR_PALETTE_FLAG_USABLE_WITH_DARK_BACKGROUND;
    auto count = hb_ot_color_palette_get_count(face);
    for (unsigned index = 0; index < count; ++index) {
        if (hb_ot_color_palette_get_flags(face, index) & flag)
            return static_cast<u16>(index);
    }
    return {};
}

// NB: Recording asks for this while the document thread may ask the same typeface for it, so call_once publishes it.
FFI::Face const& Typeface::face() const
{
    call_once(m_face_once, [&] {
        m_face = FFI::face_rust_create(create_harfbuzz_face());
    });
    return *m_face;
}

FFI::FfiFaceFacts const& Typeface::face_facts() const
{
    return *FFI::face_rust_facts(&face());
}

hb_face_t* Typeface::harfbuzz_typeface() const
{
    return static_cast<hb_face_t*>(face_facts().harfbuzz_face);
}

u32 Typeface::glyph_count() const
{
    return face_facts().glyph_count;
}

u16 Typeface::units_per_em() const
{
    return face_facts().units_per_em;
}

bool Typeface::is_symbol_font() const
{
    return face_facts().is_symbol_font;
}

bool Typeface::has_slope_axis() const
{
    return face_facts().has_slope_axis;
}

// NB: A slant of 90 degrees has an infinite skew, so a synthetic oblique stops just short of it.
static constexpr float max_synthetic_oblique_angle = 89;

FontSynthesis Typeface::synthesis_for(FontSynthesisRequest const& request, FontVariationSettings const& variations) const
{
    auto style = style_for_variations(variations.to_sorted_list());
    FontSynthesis synthesis;
    synthesis.allows_small_caps = request.allows_small_caps;
    // A face that is lighter than bold is drawn bolder for a bold request. A variable face whose weight axis stops
    // short of the weight asked for is drawn at the end of its axis instead, as its designer made it.
    if (request.allows_weight && request.weight >= 600 && style.weight < 600 && !face_facts().has_weight_axis)
        synthesis.bold = true;
    // An upright face is slanted for an italic or oblique request, unless its axes give it a slant of its own.
    if (request.allows_style && request.slope != 0 && style.slope == 0 && !has_slope_axis())
        synthesis.oblique_angle = clamp(request.oblique_angle, -max_synthetic_oblique_angle, max_synthetic_oblique_angle);
    return synthesis;
}

// NB: Rust reads the axes of a variation as these.
static_assert(sizeof(FFI::FfiVariationAxis) == sizeof(FontVariationAxis));
static_assert(alignof(FFI::FfiVariationAxis) == alignof(FontVariationAxis));
static_assert(offsetof(FFI::FfiVariationAxis, tag) == offsetof(FontVariationAxis, tag));
static_assert(offsetof(FFI::FfiVariationAxis, value) == offsetof(FontVariationAxis, value));

static FaceStyle face_style(FFI::FfiFaceStyle const& style)
{
    return { .weight = style.weight, .width = style.width, .slope = style.slope };
}

FaceStyle Typeface::style_for_variations(ReadonlySpan<FontVariationAxis> variations) const
{
    if (auto style = fixed_style(); style.has_value())
        return *style;
    if (variations.is_empty())
        return face_style(face_facts().style);
    FFI::FfiFaceStyle style {};
    FFI::face_rust_style_for_variations(&face(), reinterpret_cast<FFI::FfiVariationAxis const*>(variations.data()), variations.size(), &style);
    return face_style(style);
}

Typeface::BoundingBoxInFontUnits Typeface::bounding_box_in_font_units() const
{
    auto const& box = face_facts().bounding_box;
    return { .x_min = box.x_min, .y_min = box.y_min, .x_max = box.x_max, .y_max = box.y_max, .units_per_em = box.units_per_em };
}

hb_face_t* Typeface::create_harfbuzz_face() const
{
    auto* blob = hb_blob_create(reinterpret_cast<char const*>(font_data().data()), font_data().size(), HB_MEMORY_MODE_READONLY, nullptr, nullptr);
    auto* face = hb_face_create(blob, m_ttc_index);
    hb_blob_destroy(blob);
    return face;
}

void Typeface::encode_font_data_for_ipc(IPC::Encoder& encoder) const
{
    if (m_system_font_identifier.has_value()) {
        MUST(encoder.encode(FontDataFormat::SystemFontId));
        MUST(encoder.encode(m_system_font_identifier->generation));
        MUST(encoder.encode(m_system_font_identifier->face_id));
        return;
    }

    if (m_file_path.has_value()) {
        MUST(encoder.encode(FontDataFormat::MappedFile));
        MUST(encoder.encode(*m_file_path));
        MUST(encoder.encode(m_ttc_index));
        return;
    }

    VERIFY(m_font_data);

    m_font_data->storage.visit(
        [&](Core::AnonymousBuffer const& anonymous_buffer) {
            MUST(encoder.encode(FontDataFormat::RawFontData));
            MUST(encoder.encode(anonymous_buffer));
            MUST(encoder.encode(m_ttc_index));
        },
        [&](NonnullOwnPtr<Core::MappedFile> const&) {
            // NB: SharedMappedFile backing should have an associated m_system_font_identifier or m_file_path and
            //     therefore have already been handled above.
            VERIFY_NOT_REACHED();
        });
}

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Gfx::Typeface const& typeface)
{
    typeface.encode_font_data_for_ipc(encoder);
    return {};
}

template<>
ErrorOr<NonnullRefPtr<Gfx::Typeface const>> decode(Decoder& decoder)
{
    auto format = TRY(decoder.decode<Gfx::Typeface::FontDataFormat>());

    switch (format) {
    case Gfx::Typeface::FontDataFormat::RawFontData: {
        auto font_data = TRY(decoder.decode<Core::AnonymousBuffer>());
        auto ttc_index = TRY(decoder.decode<u32>());
        if (!font_data.is_valid())
            return Error::from_string_literal("Typeface IPC data contained invalid font data");
        if (font_data.size() > Gfx::FFI::MAX_FONT_DATA_SIZE)
            return Error::from_string_literal("Typeface IPC data contained too much font data");
        // The sender can still write to the buffer it sent.
        return TRY(Gfx::Typeface::try_load_from_anonymous_buffer(TRY(font_data.snapshot()), ttc_index));
    }
    case Gfx::Typeface::FontDataFormat::MappedFile: {
        auto file_path = TRY(decoder.decode<ByteString>());
        auto ttc_index = TRY(decoder.decode<u32>());

        // The sender can also write to a file that it names.
        auto file = TRY(Core::File::open(file_path, Core::File::OpenMode::Read));
        auto size = TRY(file->size());
        if (size > Gfx::FFI::MAX_FONT_DATA_SIZE)
            return Error::from_string_literal("Typeface IPC data named a font file that is too large");
        auto font_data = TRY(Core::AnonymousBuffer::create_with_size(size));
        TRY(file->read_until_filled({ font_data.data<u8>(), font_data.size() }));

        auto typeface = TRY(Gfx::Typeface::try_load_from_anonymous_buffer(move(font_data), ttc_index));
        typeface->set_file_path(move(file_path));
        return typeface;
    }
    case Gfx::Typeface::FontDataFormat::SystemUIFont: {
        auto style = TRY(decoder.decode<Gfx::SystemUIFontStyle>());
#ifdef AK_OS_MACOS
        if (auto typeface = Gfx::TypefaceCoreText::system_ui(style))
            return typeface.release_nonnull();
#else
        (void)style;
#endif
        return Error::from_string_literal("Typeface IPC data referred to an unavailable system UI font");
    }
    case Gfx::Typeface::FontDataFormat::PlatformFontName: {
        auto postscript_name = TRY(decoder.decode<String>());
#ifdef AK_OS_MACOS
        return TRY(Gfx::TypefaceCoreText::try_load_postscript_name(postscript_name));
#else
        (void)postscript_name;
        return Error::from_string_literal("Typeface IPC data referred to a platform font, which this platform does not have");
#endif
    }
    case Gfx::Typeface::FontDataFormat::SystemFontId: {
        auto generation = TRY(decoder.decode<u64>());
        auto face_id = TRY(decoder.decode<u64>());
        auto matched_typeface = Gfx::FontDatabase::the().get_typeface_by_id(generation, face_id);
        if (!matched_typeface)
            return Error::from_string_literal("Typeface IPC data referred to an unavailable system font");
        return matched_typeface.release_nonnull();
    }
    }

    return Error::from_string_literal("Typeface IPC data contained invalid font data format");
}

template<>
ErrorOr<void> encode(Encoder& encoder, Gfx::SystemUIFontStyle const& style)
{
    TRY(encoder.encode(style.kind));
    TRY(encoder.encode(style.weight));
    TRY(encoder.encode(style.width));
    TRY(encoder.encode(style.slope));
    return {};
}

template<>
ErrorOr<Gfx::SystemUIFontStyle> decode(Decoder& decoder)
{
    auto kind = TRY(decoder.decode<Gfx::SystemUIFontKind>());
    auto weight = TRY(decoder.decode<u16>());
    auto width = TRY(decoder.decode<u16>());
    auto slope = TRY(decoder.decode<u8>());
    return Gfx::SystemUIFontStyle { kind, weight, width, slope };
}

}
