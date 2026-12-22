/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibCore/MappedFile.h>
#include <LibCore/Resource.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibIPC/TransportHandleFFI.h>

namespace Gfx {

extern "C" void const* ladybird_gfx_process_font_database();

}

namespace Gfx::FontDatabase {

static intptr_t release_handle(Core::Handle handle)
{
#if defined(AK_OS_WINDOWS)
    return reinterpret_cast<intptr_t>(handle.release());
#else
    return handle.release();
#endif
}

static RefPtr<Typeface> adopt_typeface_or_null(Typeface const* typeface)
{
    if (!typeface)
        return nullptr;
    return adopt_ref(*const_cast<Typeface*>(typeface));
}

ErrorOr<void> install_font_service(IPC::TransportHandle handle, IPC::File catalog, u64 catalog_size, u64 generation)
{
    bool connected = false;
    TRY(handle.hand_over_to_rust([&](LadybirdIPCTransportHandle transport) {
        connected = FFI::font_database_rust_install_font_service(transport, release_handle(catalog.take_handle()), catalog_size, generation);
    }));
    if (!connected)
        return Error::from_string_literal("Unable to connect to the font service");
    return {};
}

void install_fonts_of_this_process(Optional<StringView> uri)
{
    auto uri_bytes = uri.value_or({}).bytes();
    FFI::font_database_rust_install_fonts_of_this_process(uri.has_value() ? &uri_bytes : nullptr);
}

bool is_installed()
{
    return ladybird_gfx_process_font_database() != nullptr;
}

RefPtr<Font> get(Utf16FlyString const& family, float point_size, u16 weight, u16 width, u8 slope, Optional<FontVariationSettings> const& font_variation_settings, Optional<ShapeFeatures> const& shape_features)
{
    FFI::FfiFaceStyle style { .weight = weight, .width = width, .slope = slope };
    ReadonlySpan<FFI::FfiVariationAxis> variations;
    if (font_variation_settings.has_value())
        variations = { reinterpret_cast<FFI::FfiVariationAxis const*>(font_variation_settings->axes.data()), font_variation_settings->axes.size() };
    ReadonlySpan<FFI::FfiShapeFeature> features;
    if (shape_features.has_value())
        features = { reinterpret_cast<FFI::FfiShapeFeature const*>(shape_features->data()), shape_features->size() };
    auto const* font = FFI::font_database_rust_font(&family, &style, point_size, font_variation_settings.has_value() ? &variations : nullptr, shape_features.has_value() ? &features : nullptr);
    if (!font)
        return nullptr;
    return adopt_ref(*const_cast<Font*>(font));
}

RefPtr<Typeface> get_typeface_by_id(SystemFontIdentifier identifier)
{
    auto ffi_identifier = bit_cast<FFI::FfiSystemFontIdentifier>(identifier);
    return adopt_typeface_or_null(FFI::font_database_rust_typeface_by_id(&ffi_identifier));
}

RefPtr<Typeface> get_typeface_by_local_name(Utf16FlyString const& name)
{
    return adopt_typeface_or_null(FFI::font_database_rust_typeface_by_local_name(&name));
}

Optional<Utf16FlyString> resolve_family(Utf16FlyString const& family_name, u16 weight, u8 slope)
{
    auto resolved_family = FFI::font_database_rust_resolve_family(&family_name, weight, slope);
    if (resolved_family == 0)
        return {};
    return Utf16FlyString::adopt_raw(resolved_family);
}

void for_each_face_with_family_name(Utf16FlyString const& family_name, Function<void(SystemFontFace const&)> callback)
{
    FFI::font_database_rust_for_each_face(&family_name, &callback, [](void* callback, FFI::FfiFaceStyle const* style, Typeface const* typeface, FFI::FfiSystemFontIdentifier const* identifier) {
        using Face = decltype(SystemFontFace::typeface);
        (*static_cast<Function<void(SystemFontFace const&)>*>(callback))({
            .weight = style->weight,
            .width = style->width,
            .slope = style->slope,
            .typeface = typeface ? Face { NonnullRefPtr { *const_cast<Typeface*>(typeface) } } : Face { bit_cast<SystemFontIdentifier>(*identifier) },
        });
    });
}

bool has_typeface_with_family_name(Utf16FlyString const& family_name)
{
    return FFI::font_database_rust_has_family(&family_name);
}

RefPtr<Typeface> load_face(SystemFontFace const& face)
{
    return face.typeface.visit(
        [](NonnullRefPtr<Typeface> const& typeface) -> RefPtr<Typeface> { return typeface; },
        [&](SystemFontIdentifier const& identifier) { return get_typeface_by_id(identifier); });
}

size_t fallback_typeface_count()
{
    return FFI::font_database_rust_fallback_count();
}

}

// The functions through which Rust finds and reads font files; see Rust/src/system_fonts/font_data.rs. The font data that
// they give comes with a reference to its backing.

extern "C" {
void ladybird_gfx_visit_font_files(ReadonlyBytes uri, void* context, void (*visit)(void*, ReadonlyBytes path, void* resource));
void const* ladybird_gfx_font_data_of_resource(void* resource, ReadonlyBytes path, ReadonlyBytes* bytes);
void const* ladybird_gfx_font_data_of_file(intptr_t file, ReadonlyBytes* bytes);
void const* ladybird_gfx_allocate_font_data(size_t size, u8** data);
size_t ladybird_gfx_casefold(ReadonlySpan<char16_t>);
}

static Gfx::Typeface::Source const* leak_font_data(NonnullRefPtr<Gfx::Typeface::FontDataBacking> backing, ReadonlyBytes& bytes)
{
    bytes = backing->bytes();
    return &backing.leak_ref();
}

extern "C" void ladybird_gfx_visit_font_files(ReadonlyBytes uri, void* context, void (*visit)(void*, ReadonlyBytes, void*))
{
    auto root_or_error = Core::Resource::load_from_uri(StringView { uri });
    if (root_or_error.is_error()) {
        if (root_or_error.error().is_errno() && root_or_error.error().code() == ENOENT)
            return;
        dbgln("Unable to read the font files at '{}': {}", StringView { uri }, root_or_error.error());
        return;
    }
    auto root = root_or_error.release_value();

    auto visit_file = [&](Core::Resource& resource) {
        auto path = resource.filesystem_path();
        visit(context, path.bytes(), &resource);
        return IterationDecision::Continue;
    };
    if (root->is_directory())
        root->for_each_descendant_file(visit_file);
    else
        visit_file(*root);
}

extern "C" void const* ladybird_gfx_font_data_of_resource(void* resource, ReadonlyBytes path, ReadonlyBytes* bytes)
{
    auto mapped_file = static_cast<Core::Resource*>(resource)->release_mapped_file();
    return leak_font_data(make_ref_counted<Gfx::Typeface::FontDataBacking>(move(mapped_file), ByteString { path }), *bytes);
}

extern "C" void const* ladybird_gfx_font_data_of_file(intptr_t file, ReadonlyBytes* bytes)
{
#if defined(AK_OS_WINDOWS)
    auto handle = Core::Handle::adopt(reinterpret_cast<void*>(file));
#else
    auto handle = Core::Handle::adopt(static_cast<int>(file));
#endif
    auto mapped_file = Core::MappedFile::map_from_handle(move(handle), "brokered font"sv);
    if (mapped_file.is_error())
        return nullptr;
    return leak_font_data(make_ref_counted<Gfx::Typeface::FontDataBacking>(mapped_file.release_value()), *bytes);
}

extern "C" void const* ladybird_gfx_allocate_font_data(size_t size, u8** data)
{
    auto buffer = Core::AnonymousBuffer::create_with_size(size);
    if (buffer.is_error())
        return nullptr;
    *data = buffer.value().data<u8>();
    ReadonlyBytes bytes;
    return leak_font_data(make_ref_counted<Gfx::Typeface::FontDataBacking>(buffer.release_value()), bytes);
}

extern "C" size_t ladybird_gfx_casefold(ReadonlySpan<char16_t> text)
{
    return Utf16String::from_utf16({ text.data(), text.size() }).to_casefold().into_raw();
}
