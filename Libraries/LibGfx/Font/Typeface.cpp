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
#include <AK/ScopeGuard.h>
#include <LibCore/File.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibGfx/Font/FontTable.h>
#include <LibGfx/Font/FontVariationSettings.h>
#include <LibGfx/Font/Typeface.h>
#include <LibGfx/RustFFI.h>
#ifdef AK_OS_MACOS
#    include <LibGfx/Font/TypefaceCoreText.h>
#endif
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>

namespace Gfx {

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
    return description().family();
}

u16 Typeface::weight() const
{
    return fixed_style().value_or(description().style()).weight;
}

u16 Typeface::width() const
{
    return fixed_style().value_or(description().style()).width;
}

u8 Typeface::slope() const
{
    return fixed_style().value_or(description().style()).slope;
}

ReadonlyBytes Typeface::FontDataBacking::bytes() const
{
    return storage.visit(
        [](Core::AnonymousBuffer const& anonymous_buffer) { return anonymous_buffer.bytes(); },
        [](NonnullOwnPtr<Core::MappedFile> const& mapped_file) { return mapped_file->bytes(); });
}

// https://learn.microsoft.com/en-us/typography/opentype/spec/fvar#instancerecord
// The number of named instances that the upper 16 bits of a face index can select. If no instance of a face has the
// default coordinates, FreeType adds an instance with them after the others. It gives a face with only CFF outlines
// no named instances.
static u32 named_instance_count(hb_face_t* face)
{
    if (face_has_table(face, FourCC { "CFF " }) && !face_has_table(face, FourCC { "glyf" }) && !face_has_table(face, FourCC { "CFF2" }))
        return 0;
    auto axis_count = hb_ot_var_get_axis_count(face);
    if (axis_count == 0)
        return 0;

    Vector<hb_ot_var_axis_info_t> axes;
    axes.resize(axis_count);
    hb_ot_var_get_axis_infos(face, 0, &axis_count, axes.data());

    auto instance_count = hb_ot_var_get_named_instance_count(face);
    Vector<float> coordinates;
    coordinates.resize(axis_count);
    for (unsigned instance = 0; instance < instance_count; ++instance) {
        auto coordinate_count = axis_count;
        hb_ot_var_named_instance_get_design_coords(face, instance, &coordinate_count, coordinates.data());
        bool has_default_coordinates = coordinate_count == axis_count;
        for (unsigned index = 0; has_default_coordinates && index < axis_count; ++index)
            has_default_coordinates = coordinates[index] == axes[index].default_value;
        if (has_default_coordinates)
            return instance_count;
    }
    return instance_count + 1;
}

// Font data must have a face that FreeType loads as an SFNT font and that HarfBuzz reads. The Rust code checks the
// rules by which FreeType loads the tables of a face, and HarfBuzz tells which faces and named instances it reads.
static ErrorOr<void> validate_face(ReadonlyBytes bytes, u32 ttc_index)
{
    auto face_index = ttc_index & 0xFFFF;
    size_t error_length = 0;
    if (auto const* error = FFI::sfnt_rust_validate_face(bytes.data(), bytes.size(), face_index, &error_length))
        return Error::from_string_view(StringView { error, error_length });

    auto* blob = hb_blob_create(reinterpret_cast<char const*>(bytes.data()), bytes.size(), HB_MEMORY_MODE_READONLY, nullptr, nullptr);
    ScopeGuard destroy_blob = [&] { hb_blob_destroy(blob); };
    if (face_index >= hb_face_count(blob))
        return Error::from_string_literal("Font data has no face that HarfBuzz can read");
    auto* face = hb_face_create(blob, ttc_index);
    ScopeGuard destroy_face = [&] { hb_face_destroy(face); };
    if ((ttc_index >> 16) > named_instance_count(face))
        return Error::from_string_literal("Font face has no such named instance");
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
    if (m_harfbuzz_face)
        hb_face_destroy(m_harfbuzz_face);
    if (m_harfbuzz_blob)
        hb_blob_destroy(m_harfbuzz_blob);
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

hb_face_t* Typeface::harfbuzz_typeface() const
{
    call_once(m_harfbuzz_face_once, [&] {
        m_harfbuzz_face = create_harfbuzz_face();
        hb_face_make_immutable(m_harfbuzz_face);
    });
    return m_harfbuzz_face;
}

u32 Typeface::glyph_count() const
{
    return hb_face_get_glyph_count(harfbuzz_typeface());
}

u16 Typeface::units_per_em() const
{
    return hb_face_get_upem(harfbuzz_typeface());
}

FaceDescription const& Typeface::description() const
{
    call_once(m_description_once, [&] {
        m_description = FaceDescription::read(harfbuzz_typeface());
    });
    return *m_description;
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
    if (request.allows_weight && request.weight >= 600 && style.weight < 600 && !description().has_axis(FourCC("wght").to_u32()))
        synthesis.bold = true;
    // An upright face is slanted for an italic or oblique request, unless its axes give it a slant of its own.
    if (request.allows_style && request.slope != 0 && style.slope == 0
        && !description().has_axis(FourCC("ital").to_u32()) && !description().has_axis(FourCC("slnt").to_u32()))
        synthesis.oblique_angle = clamp(request.oblique_angle, -max_synthetic_oblique_angle, max_synthetic_oblique_angle);
    return synthesis;
}

FaceStyle Typeface::style_for_variations(ReadonlySpan<FontVariationAxis> variations) const
{
    if (auto style = fixed_style(); style.has_value())
        return *style;
    return description().style_for_variations(variations);
}

// Recording asks for this while the document thread may ask the same typeface for it, so the
// read of a half-written memo has to be impossible. The same `call_once` the HarfBuzz face uses
// above publishes it.
Typeface::BoundingBoxInFontUnits Typeface::bounding_box_in_font_units() const
{
    call_once(m_bounding_box_once, [&] {
        auto* face = harfbuzz_typeface();
        auto* head_table = hb_face_reference_table(face, HB_TAG('h', 'e', 'a', 'd'));
        unsigned head_table_length = 0;
        auto const* head_table_data = reinterpret_cast<u8 const*>(hb_blob_get_data(head_table, &head_table_length));

        // https://learn.microsoft.com/en-us/typography/opentype/spec/head
        // xMin, yMin, xMax and yMax are big-endian int16 values at byte offsets 36, 38, 40 and 42 of a 54-byte table.
        constexpr unsigned head_table_size = 54;
        if (head_table_data && head_table_length >= head_table_size) {
            auto read_i16 = [&](unsigned offset) {
                return static_cast<i16>((head_table_data[offset] << 8) | head_table_data[offset + 1]);
            };
            m_bounding_box_in_font_units.x_min = read_i16(36);
            m_bounding_box_in_font_units.y_min = read_i16(38);
            m_bounding_box_in_font_units.x_max = read_i16(40);
            m_bounding_box_in_font_units.y_max = read_i16(42);
            m_bounding_box_in_font_units.units_per_em = hb_face_get_upem(face);
        }
        hb_blob_destroy(head_table);
    });
    return m_bounding_box_in_font_units;
}

hb_face_t* Typeface::create_harfbuzz_face() const
{
    if (!m_harfbuzz_blob)
        m_harfbuzz_blob = hb_blob_create(reinterpret_cast<char const*>(font_data().data()), font_data().size(), HB_MEMORY_MODE_READONLY, nullptr, [](void*) { });
    return hb_face_create(m_harfbuzz_blob, m_ttc_index);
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
