/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <harfbuzz/hb-ot.h>
#include <harfbuzz/hb.h>

#include <AK/Utf16String.h>
#include <LibCore/File.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibGfx/Font/FontVariationSettings.h>
#include <LibGfx/Font/Typeface.h>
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

ReadonlyBytes Typeface::FontDataBacking::bytes() const
{
    return storage.visit(
        [](Core::AnonymousBuffer const& anonymous_buffer) { return anonymous_buffer.bytes(); },
        [](NonnullOwnPtr<Core::MappedFile> const& mapped_file) { return mapped_file->bytes(); });
}

static_assert(sizeof(SystemFontIdentifier) == sizeof(FFI::FfiSystemFontIdentifier));
static_assert(offsetof(SystemFontIdentifier, generation) == offsetof(FFI::FfiSystemFontIdentifier, generation));
static_assert(offsetof(SystemFontIdentifier, face_id) == offsetof(FFI::FfiSystemFontIdentifier, face_id));

static ErrorOr<NonnullRefPtr<Typeface>> load_typeface(NonnullRefPtr<Typeface::Source> source, ReadonlyBytes font_data, u32 ttc_index, hb_face_t* harfbuzz_face, Optional<FaceStyle> fixed_style, Optional<SystemFontIdentifier> system_font_identifier)
{
    FFI::FfiFaceStyle style {};
    if (fixed_style.has_value())
        style = { .weight = fixed_style->weight, .width = fixed_style->width, .slope = fixed_style->slope };
    FFI::FfiTypefaceRequest request {
        .source = &source.leak_ref(),
        .font_data = font_data,
        .ttc_index = ttc_index,
        .harfbuzz_face = harfbuzz_face,
        .fixed_style = fixed_style.has_value() ? &style : nullptr,
        .system_font_identifier = system_font_identifier.has_value() ? reinterpret_cast<FFI::FfiSystemFontIdentifier const*>(&*system_font_identifier) : nullptr,
    };
    ReadonlyBytes error;
    auto const* typeface = FFI::typeface_rust_load(&request, &error);
    if (!typeface)
        return Error::from_string_view(StringView { error });
    return adopt_ref(*const_cast<Typeface*>(typeface));
}

ErrorOr<NonnullRefPtr<Typeface>> Typeface::try_load_from_font_data(NonnullRefPtr<FontDataBacking> font_data, u32 ttc_index, Optional<SystemFontIdentifier> system_font_identifier)
{
    auto bytes = font_data->bytes();
    return load_typeface(move(font_data), bytes, ttc_index, nullptr, {}, system_font_identifier);
}

NonnullRefPtr<Typeface> Typeface::create_without_font_data(NonnullRefPtr<Source> source, hb_face_t* harfbuzz_face, Optional<FaceStyle> fixed_style, Optional<SystemFontIdentifier> system_font_identifier)
{
    return MUST(load_typeface(move(source), {}, 0, harfbuzz_face, fixed_style, system_font_identifier));
}

ErrorOr<NonnullRefPtr<Typeface>> Typeface::try_load_from_anonymous_buffer(Core::AnonymousBuffer anonymous_buffer, u32 ttc_index, Optional<SystemFontIdentifier> system_font_identifier)
{
    return try_load_from_font_data(make_ref_counted<FontDataBacking>(move(anonymous_buffer)), ttc_index, system_font_identifier);
}

ErrorOr<NonnullRefPtr<Typeface>> Typeface::try_load_from_temporary_memory(ReadonlyBytes bytes, u32 ttc_index, Optional<SystemFontIdentifier> system_font_identifier)
{
    return try_load_from_anonymous_buffer(TRY(unpack_font_file(bytes)), ttc_index, system_font_identifier);
}

static u8* allocate_font_data(void* context, size_t size)
{
    auto& font_data = *static_cast<ErrorOr<Core::AnonymousBuffer>*>(context);
    font_data = Core::AnonymousBuffer::create_with_size(size);
    return font_data.is_error() ? nullptr : font_data.value().data<u8>();
}

ErrorOr<Core::AnonymousBuffer> Typeface::unpack_font_file(ReadonlyBytes bytes)
{
    ErrorOr<Core::AnonymousBuffer> font_data = Core::AnonymousBuffer {};
    ReadonlyBytes error;
    if (!FFI::font_file_rust_unpack(bytes, &font_data, allocate_font_data, &error) && !font_data.is_error())
        return Error::from_string_view(StringView { error });
    return font_data;
}

void Typeface::ref() const
{
    FFI::typeface_rust_ref(this);
}

void Typeface::unref() const
{
    FFI::typeface_rust_unref(this);
}

RefPtr<Typeface::FontDataBacking> Typeface::font_data_backing() const
{
    // NB: The source of a typeface with font data is always the backing of the data.
    if (font_data().is_empty())
        return {};
    return static_cast<FontDataBacking*>(const_cast<Source*>(static_cast<Source const*>(facts().source)));
}

Optional<SystemFontIdentifier> Typeface::system_font_identifier() const
{
    if (!facts().has_system_font_identifier)
        return {};
    return bit_cast<SystemFontIdentifier>(facts().system_font_identifier);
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

void Typeface::FontDataBacking::encode_for_ipc(IPC::Encoder& encoder, u32 ttc_index) const
{
    if (file_path.has_value()) {
        MUST(encoder.encode(FontDataFormat::MappedFile));
        MUST(encoder.encode(*file_path));
        MUST(encoder.encode(ttc_index));
        return;
    }

    storage.visit(
        [&](Core::AnonymousBuffer const& anonymous_buffer) {
            MUST(encoder.encode(FontDataFormat::RawFontData));
            MUST(encoder.encode(anonymous_buffer));
            MUST(encoder.encode(ttc_index));
        },
        [&](NonnullOwnPtr<Core::MappedFile> const&) {
            // NB: SharedMappedFile backing should have an associated system font identifier or file path and
            //     therefore have already been handled above.
            VERIFY_NOT_REACHED();
        });
}

}

// The functions through which Rust releases what C++ made for a font or a typeface.

extern "C" {
void ladybird_gfx_typeface_source_release(void const*);
void ladybird_gfx_rasterizer_data_destroy(void*);
}

extern "C" void ladybird_gfx_typeface_source_release(void const* source)
{
    static_cast<Gfx::Typeface::Source const*>(source)->unref();
}

extern "C" void ladybird_gfx_rasterizer_data_destroy(void* data)
{
    delete static_cast<Gfx::RasterizerData*>(data);
}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Gfx::Typeface const& typeface)
{
    if (auto identifier = typeface.system_font_identifier(); identifier.has_value()) {
        TRY(encoder.encode(Gfx::Typeface::FontDataFormat::SystemFontId));
        TRY(encoder.encode(identifier->generation));
        TRY(encoder.encode(identifier->face_id));
        return {};
    }
    static_cast<Gfx::Typeface::Source const*>(typeface.facts().source)->encode_for_ipc(encoder, typeface.collection_index());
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

        return TRY(Gfx::Typeface::try_load_from_font_data(make_ref_counted<Gfx::Typeface::FontDataBacking>(move(font_data), move(file_path)), ttc_index));
    }
    case Gfx::Typeface::FontDataFormat::SystemUIFont: {
        auto style = TRY(decoder.decode<Gfx::SystemUIFontStyle>());
#ifdef AK_OS_MACOS
        if (auto typeface = Gfx::system_ui_typeface(style))
            return typeface.release_nonnull();
#else
        (void)style;
#endif
        return Error::from_string_literal("Typeface IPC data referred to an unavailable system UI font");
    }
    case Gfx::Typeface::FontDataFormat::PlatformFontName: {
        auto postscript_name = TRY(decoder.decode<String>());
#ifdef AK_OS_MACOS
        return TRY(Gfx::try_load_core_text_typeface(postscript_name));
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
