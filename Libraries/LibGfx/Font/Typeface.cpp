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
