/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/File.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibGfx/Font/FontVariationSettings.h>
#include <LibGfx/Font/Typeface.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>

namespace Gfx {

ReadonlyBytes Typeface::FontDataBacking::bytes() const
{
    return storage.visit(
        [](Core::AnonymousBuffer const& anonymous_buffer) { return anonymous_buffer.bytes(); },
        [](NonnullOwnPtr<Core::MappedFile> const& mapped_file) { return mapped_file->bytes(); });
}

static_assert(sizeof(SystemFontIdentifier) == sizeof(FFI::FfiSystemFontIdentifier));
static_assert(offsetof(SystemFontIdentifier, generation) == offsetof(FFI::FfiSystemFontIdentifier, generation));
static_assert(offsetof(SystemFontIdentifier, face_id) == offsetof(FFI::FfiSystemFontIdentifier, face_id));

static_assert(to_underlying(SystemUIFontKind::System) == to_underlying(FFI::SystemUiFontKind::System));
static_assert(to_underlying(SystemUIFontKind::Serif) == to_underlying(FFI::SystemUiFontKind::Serif));
static_assert(to_underlying(SystemUIFontKind::Monospace) == to_underlying(FFI::SystemUiFontKind::Monospace));
static_assert(to_underlying(SystemUIFontKind::Rounded) == to_underlying(FFI::SystemUiFontKind::Rounded));

ErrorOr<NonnullRefPtr<Typeface>> Typeface::try_load_from_font_data(NonnullRefPtr<FontDataBacking> font_data, u32 ttc_index, Optional<SystemFontIdentifier> system_font_identifier)
{
    auto bytes = font_data->bytes();
    FFI::FfiTypefaceRequest request {
        .backing = &font_data.leak_ref(),
        .font_data = bytes,
        .ttc_index = ttc_index,
        .system_font_identifier = system_font_identifier.has_value() ? reinterpret_cast<FFI::FfiSystemFontIdentifier const*>(&*system_font_identifier) : nullptr,
    };
    ReadonlyBytes error;
    auto const* typeface = FFI::typeface_rust_load(&request, &error);
    if (!typeface)
        return Error::from_string_view(StringView { error });
    return adopt_ref(*const_cast<Typeface*>(typeface));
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
    if (font_data().is_empty())
        return {};
    return const_cast<FontDataBacking*>(static_cast<FontDataBacking const*>(facts().source));
}

#ifdef AK_OS_MACOS
void const* Typeface::create_core_text_font() const
{
    return FFI::typeface_rust_create_core_text_font(this);
}
#endif

Optional<SystemFontIdentifier> Typeface::system_font_identifier() const
{
    if (!facts().has_system_font_identifier)
        return {};
    return bit_cast<SystemFontIdentifier>(facts().system_font_identifier);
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

// The functions through which Rust keeps and releases what C++ made for a font or a typeface.

extern "C" {
void ladybird_gfx_font_data_backing_reference(void const*);
void ladybird_gfx_font_data_backing_release(void const*);
void ladybird_gfx_rasterizer_data_destroy(void*);
}

extern "C" void ladybird_gfx_font_data_backing_reference(void const* backing)
{
    static_cast<Gfx::Typeface::FontDataBacking const*>(backing)->ref();
}

extern "C" void ladybird_gfx_font_data_backing_release(void const* backing)
{
    static_cast<Gfx::Typeface::FontDataBacking const*>(backing)->unref();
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
    if (auto backing = typeface.font_data_backing()) {
        backing->encode_for_ipc(encoder, typeface.collection_index());
        return {};
    }

    ReadonlyBytes postscript_name;
    Gfx::FFI::SystemUiFontKind system_ui_font_kind {};
    if (Gfx::FFI::typeface_rust_platform_font_identity(&typeface, &postscript_name, &system_ui_font_kind)) {
        TRY(encoder.encode(Gfx::Typeface::FontDataFormat::PlatformFontName));
        TRY(encoder.encode(StringView { postscript_name }));
        return {};
    }
    TRY(encoder.encode(Gfx::Typeface::FontDataFormat::SystemUIFont));
    // NB: A system UI font answers with the style that it was asked for.
    TRY(encoder.encode(Gfx::SystemUIFontStyle { static_cast<Gfx::SystemUIFontKind>(system_ui_font_kind), typeface.weight(), typeface.width(), typeface.slope() }));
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
        if (auto typeface = Gfx::FontDatabase::system_ui_typeface(style))
            return typeface.release_nonnull();
        return Error::from_string_literal("Typeface IPC data referred to an unavailable system UI font");
    }
    case Gfx::Typeface::FontDataFormat::PlatformFontName: {
        auto postscript_name = TRY(decoder.decode<String>());
        if (auto const* typeface = Gfx::FFI::system_fonts_rust_open_platform_font(postscript_name.bytes()))
            return adopt_ref(*typeface);
        return Error::from_string_literal("Typeface IPC data referred to an unavailable platform font");
    }
    case Gfx::Typeface::FontDataFormat::SystemFontId: {
        auto generation = TRY(decoder.decode<u64>());
        auto face_id = TRY(decoder.decode<u64>());
        auto matched_typeface = Gfx::FontDatabase::get_typeface_by_id({ generation, face_id });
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
