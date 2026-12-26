/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontVariationSettings.h>
#include <LibGfx/Font/Typeface.h>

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

NonnullRefPtr<Typeface const> Typeface::round_trip_through_ipc_for_testing() const
{
    auto const* received = FFI::typeface_rust_round_trip_through_ipc_for_testing(this);
    VERIFY(received);
    return adopt_ref(*received);
}

}

// The functions through which Rust keeps and releases what C++ made for a font or a typeface.

extern "C" {
bool ladybird_gfx_font_data_backing_lend(void const*, ReadonlyBytes* path, Core::Handle::NativeType* memory, u64* size);
void ladybird_gfx_font_data_backing_reference(void const*);
void ladybird_gfx_font_data_backing_release(void const*);
void ladybird_gfx_rasterizer_data_destroy(void*);
}

extern "C" bool ladybird_gfx_font_data_backing_lend(void const* pointer, ReadonlyBytes* path, Core::Handle::NativeType* memory, u64* size)
{
    auto const& backing = *static_cast<Gfx::Typeface::FontDataBacking const*>(pointer);
    if (backing.file_path.has_value()) {
        *path = backing.file_path->bytes();
        return true;
    }
    // NB: A mapped file has a path, or the identifier of a system font, which goes in its place.
    auto const& buffer = backing.storage.get<Core::AnonymousBuffer>();
    *memory = buffer.handle().native();
    *size = buffer.size();
    return false;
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
