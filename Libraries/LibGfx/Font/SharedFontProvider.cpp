/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NumericLimits.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/SharedFontProvider.h>
#ifdef AK_OS_MACOS
#    include <LibGfx/Font/TypefaceCoreText.h>
#endif
#include <LibGfx/Font/WOFF/Loader.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>

namespace Gfx {

RefPtr<Typeface> SharedFontProvider::get_typeface_by_local_name(String const& name)
{
    MutexLocker locker(m_mutex);
    if (!m_callbacks.match_local_font)
        return {};
    return load_brokered_font(m_callbacks.match_local_font(name));
}

ErrorOr<NonnullOwnPtr<SharedFontProvider>> SharedFontProvider::create(NonnullOwnPtr<Core::MappedFile> mapping, u64 generation, SharedFontProviderCallbacks&& callbacks)
{
    auto catalog = TRY(FontCatalog::parse(mapping->bytes(), generation));
    return adopt_nonnull_own_or_enomem(new (nothrow) SharedFontProvider(move(mapping), move(catalog), move(callbacks)));
}

ErrorOr<NonnullOwnPtr<SharedFontProvider>> SharedFontProvider::create_from_catalog_file_or_empty(IPC::File file, u64 size, u64 generation, SharedFontProviderCallbacks&& callbacks)
{
    if (size == 0 || size > NumericLimits<size_t>::max()) {
        dbgln("SharedFontProvider: Refusing invalid font catalog size {}. Using an empty catalog.", size);
        return create_empty(generation, move(callbacks));
    }

    auto mapping = Core::MappedFile::map_from_shared_memory(file.take_handle(), "font catalog"sv, static_cast<size_t>(size));
    if (mapping.is_error()) {
        dbgln("SharedFontProvider: Unable to map font catalog: {}. Using an empty catalog.", mapping.error());
        return create_empty(generation, move(callbacks));
    }

    auto provider = create(mapping.release_value(), generation, move(callbacks));
    if (provider.is_error()) {
        dbgln("SharedFontProvider: Unable to parse font catalog: {}. Using an empty catalog.", provider.error());
        return create_empty(generation, move(callbacks));
    }
    return provider;
}

ErrorOr<NonnullOwnPtr<SharedFontProvider>> SharedFontProvider::create_empty(u64 generation, SharedFontProviderCallbacks&& callbacks)
{
    auto builder = TRY(FontCatalogBuilder::create(generation));
    auto serialized = TRY(builder->serialize());
    auto buffer = TRY(Core::AnonymousBuffer::create_with_size(serialized.size()));
    serialized.bytes().copy_to({ buffer.data<u8>(), buffer.size() });
    auto file = IPC::File::adopt_handle(TRY(buffer.handle().duplicate()));
    auto mapping = TRY(Core::MappedFile::map_from_shared_memory(file.take_handle(), "empty font catalog"sv, serialized.size()));
    return create(move(mapping), generation, move(callbacks));
}

SharedFontProvider::SharedFontProvider(NonnullOwnPtr<Core::MappedFile> mapping, NonnullOwnPtr<FontCatalog> catalog, SharedFontProviderCallbacks callbacks)
    : m_catalog_mapping(move(mapping))
    , m_catalog(move(catalog))
    , m_callbacks(move(callbacks))
{
    m_resource_fonts.load_all_fonts_from_uri("resource://fonts"sv);
}

SharedFontProvider::~SharedFontProvider() = default;

static FontVariationSettings default_variations(float point_size, unsigned weight, unsigned width)
{
    FontVariationSettings settings;
    settings.set_weight(static_cast<float>(weight));
    settings.set_optical_sizing(point_size / 0.75f);

    switch (width) {
    case FontWidth::UltraCondensed:
        settings.set_width(50);
        break;
    case FontWidth::ExtraCondensed:
        settings.set_width(62.5);
        break;
    case FontWidth::Condensed:
        settings.set_width(75);
        break;
    case FontWidth::SemiCondensed:
        settings.set_width(87.5);
        break;
    case FontWidth::Normal:
        settings.set_width(100);
        break;
    case FontWidth::SemiExpanded:
        settings.set_width(112.5);
        break;
    case FontWidth::Expanded:
        settings.set_width(125);
        break;
    case FontWidth::ExtraExpanded:
        settings.set_width(150);
        break;
    case FontWidth::UltraExpanded:
        settings.set_width(200);
        break;
    default:
        settings.set_width(100);
        break;
    }

    return settings;
}

static ShapeFeatures default_shape_features()
{
    return {
        { { 'c', 'l', 'i', 'g' }, 1 },
        { { 'k', 'e', 'r', 'n' }, 1 },
        { { 'l', 'i', 'g', 'a' }, 1 },
    };
}

RefPtr<Gfx::Font> SharedFontProvider::get_font(Utf16FlyString const& family, float point_size, unsigned weight, unsigned width, unsigned slope, Optional<FontVariationSettings> const& variation_settings, Optional<Gfx::ShapeFeatures> const& shape_features)
{
    MutexLocker locker(m_mutex);
    if (auto resource_font = m_resource_fonts.get_font(family, point_size, weight, width, slope, variation_settings, shape_features))
        return resource_font;

    RefPtr<Typeface> typeface;
    auto family_name = MUST(family.view().to_utf8());
    if (auto face = m_catalog->match_style(family_name, weight, width, slope); face.has_value()) {
        typeface = load_catalog_face(*face);
    } else if (m_callbacks.match_font) {
        typeface = load_brokered_font(m_callbacks.match_font(family_name, weight, width, slope));
    }
    if (!typeface)
        return nullptr;

    return typeface->font(point_size, variation_settings.value_or_lazy_evaluated([&] { return default_variations(point_size, weight, width); }), shape_features.value_or_lazy_evaluated(default_shape_features));
}

// NB: The for_each callbacks below run with m_mutex held, so they must not ask this provider anything.
void SharedFontProvider::for_each_typeface_with_family_name(Utf16FlyString const& family, Function<void(Typeface const&)> callback)
{
    MutexLocker locker(m_mutex);
    m_resource_fonts.for_each_typeface_with_family_name(family, [&](Typeface const& typeface) {
        callback(typeface);
    });

    auto family_name = MUST(family.view().to_utf8());
    auto count = m_catalog->family_face_count(family_name);
    for (size_t index = 0; index < count; ++index) {
        auto face = m_catalog->family_face_at(family_name, index);
        if (!face.has_value())
            continue;
        if (auto typeface = load_catalog_face(*face))
            callback(*typeface);
    }
}

void SharedFontProvider::for_each_face_with_family_name(Utf16FlyString const& family, Function<void(SystemFontFace const&)> callback)
{
    MutexLocker locker(m_mutex);
    m_resource_fonts.for_each_face_with_family_name(family, [&](SystemFontFace const& face) {
        callback(face);
    });

    auto family_name = MUST(family.view().to_utf8());
    auto count = m_catalog->family_face_count(family_name);
    for (size_t index = 0; index < count; ++index) {
        auto face = m_catalog->family_face_at(family_name, index);
        if (!face.has_value() || m_failed_face_ids.contains(face->face_id))
            continue;
        callback({
            .weight = face->weight,
            .width = face->width,
            .slope = face->slope,
            .typeface = SystemFontIdentifier { m_catalog->generation(), face->face_id },
        });
    }
}

bool SharedFontProvider::has_typeface_with_family_name(Utf16FlyString const& family)
{
    MutexLocker locker(m_mutex);
    if (m_resource_fonts.has_typeface_with_family_name(family))
        return true;
    return m_catalog->family_face_count(MUST(family.view().to_utf8())) > 0;
}

RefPtr<Typeface> SharedFontProvider::get_typeface_by_id(u64 generation, u64 face_id)
{
    MutexLocker locker(m_mutex);
    if (generation != m_catalog->generation() || face_id == 0)
        return nullptr;
    if (auto typeface = m_typeface_cache.get(face_id); typeface.has_value())
        return *typeface;
    if (auto face = m_catalog->face_by_id(face_id); face.has_value())
        return load_catalog_face(*face);
    if (!m_callbacks.open_font)
        return nullptr;
    return load_brokered_font(m_callbacks.open_font(generation, face_id));
}

RefPtr<Gfx::Font> SharedFontProvider::get_font_for_code_point(u32 code_point, StringView base_family, float point_size, u16 weight, u16 width, u8 slope, bool prefer_color_emoji)
{
    MutexLocker locker(m_mutex);
    if (!m_callbacks.match_font_for_code_point)
        return nullptr;

    CodePointCacheKey key { code_point, MUST(String::from_utf8(base_family)), weight, width, slope, prefer_color_emoji };
    if (auto cached_typeface = m_code_point_cache.get(key); cached_typeface.has_value()) {
        if (!cached_typeface.value())
            return nullptr;
        return cached_typeface.value()->font(point_size, {});
    }

    auto typeface = load_brokered_font(m_callbacks.match_font_for_code_point(code_point, key.base_family, weight, width, slope, prefer_color_emoji));
    m_code_point_cache.set(key, typeface);
    if (!typeface)
        return nullptr;
    return typeface->font(point_size, {});
}

Optional<Utf16FlyString> SharedFontProvider::resolve_family(StringView family_name, u16 weight, u8 slope)
{
    MutexLocker locker(m_mutex);
    if (!m_callbacks.resolve_family)
        return {};
    auto family = String::from_utf8(family_name);
    if (family.is_error())
        return {};
    auto cache_key = MUST(String::formatted("{}:{}:{}", family.value(), weight, slope));
    if (auto cached = m_resolved_family_cache.get(cache_key); cached.has_value())
        return *cached;
    auto resolved = m_callbacks.resolve_family(family.release_value(), weight, slope);
    m_resolved_family_cache.set(move(cache_key), resolved);
    return resolved;
}

RefPtr<Typeface> SharedFontProvider::load_catalog_face(FontCatalogFace const& face)
{
    if (auto cached = m_typeface_cache.get(face.face_id); cached.has_value())
        return *cached;
    if (m_failed_face_ids.contains(face.face_id) || !m_callbacks.open_font)
        return nullptr;
    auto brokered_font = m_callbacks.open_font(m_catalog->generation(), face.face_id);
    auto* font_file = brokered_font.source.get_pointer<BrokeredFontFile>();
    if (!font_file) {
        m_failed_face_ids.set(face.face_id);
        return nullptr;
    }
    return load_font_file(face.face_id, face.ttc_index, face.format, move(font_file->file));
}

RefPtr<Typeface> SharedFontProvider::load_brokered_font(BrokeredFont brokered_font)
{
    if (brokered_font.face_id == 0)
        return nullptr;
    if (auto cached = m_typeface_cache.get(brokered_font.face_id); cached.has_value())
        return *cached;
    return brokered_font.source.visit(
        [&](Empty) -> RefPtr<Typeface> {
            // A match names a face the provider does not hold yet, which it opens.
            if (m_failed_face_ids.contains(brokered_font.face_id) || !m_callbacks.open_font)
                return nullptr;
            auto opened = m_callbacks.open_font(m_catalog->generation(), brokered_font.face_id);
            if (opened.face_id != brokered_font.face_id || opened.source.has<Empty>()) {
                m_failed_face_ids.set(brokered_font.face_id);
                return nullptr;
            }
            return load_brokered_font(move(opened));
        },
        [&](BrokeredFontFile& font_file) { return load_font_file(brokered_font.face_id, font_file.ttc_index, font_file.format, move(font_file.file)); },
        [&](PlatformFontName const& name) { return load_platform_font(brokered_font.face_id, name); });
}

RefPtr<Typeface> SharedFontProvider::load_platform_font(u64 face_id, [[maybe_unused]] PlatformFontName const& name)
{
    if (m_failed_face_ids.contains(face_id))
        return nullptr;

#ifdef AK_OS_MACOS
    auto typeface_or_error = try_load_core_text_typeface(name.postscript_name, SystemFontIdentifier { m_catalog->generation(), face_id });
    if (!typeface_or_error.is_error()) {
        auto typeface = typeface_or_error.release_value();
        m_typeface_cache.set(face_id, typeface);
        return typeface;
    }
#endif

    // Only CoreText gives fonts by name.
    m_failed_face_ids.set(face_id);
    return nullptr;
}

RefPtr<Typeface> SharedFontProvider::load_font_file(u64 face_id, u32 ttc_index, FontFileFormat format, IPC::File file)
{
    if (m_failed_face_ids.contains(face_id))
        return nullptr;

    auto mapped_file = Core::MappedFile::map_from_handle(file.take_handle(), "brokered font"sv);
    if (mapped_file.is_error()) {
        m_failed_face_ids.set(face_id);
        return nullptr;
    }

    SystemFontIdentifier identifier { m_catalog->generation(), face_id };
    ErrorOr<NonnullRefPtr<Typeface>> typeface_or_error = Error::from_string_literal("Unsupported font file format");
    if (format == FontFileFormat::WOFF)
        typeface_or_error = WOFF::try_load_from_bytes(mapped_file.value()->bytes(), ttc_index, identifier);
    else
        typeface_or_error = Typeface::try_load_from_font_data(make_ref_counted<Typeface::FontDataBacking>(mapped_file.release_value()), ttc_index, identifier);

    if (typeface_or_error.is_error()) {
        m_failed_face_ids.set(face_id);
        return nullptr;
    }

    auto typeface = typeface_or_error.release_value();
    m_typeface_cache.set(face_id, typeface);
    return typeface;
}

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Gfx::BrokeredFontFile const& font_file)
{
    TRY(encoder.encode(font_file.ttc_index));
    TRY(encoder.encode(font_file.format));
    TRY(encoder.encode(font_file.file));
    return {};
}

template<>
ErrorOr<Gfx::BrokeredFontFile> decode(Decoder& decoder)
{
    auto ttc_index = TRY(decoder.decode<u32>());
    auto format = TRY(decoder.decode<Gfx::FontFileFormat>());
    if (format > Gfx::FontFileFormat::WOFF)
        return Error::from_string_literal("Invalid brokered font file format");
    auto file = TRY(decoder.decode<IPC::File>());
    return Gfx::BrokeredFontFile { ttc_index, format, move(file) };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Gfx::PlatformFontName const& name)
{
    TRY(encoder.encode(name.postscript_name));
    return {};
}

template<>
ErrorOr<Gfx::PlatformFontName> decode(Decoder& decoder)
{
    auto postscript_name = TRY(decoder.decode<String>());
    return Gfx::PlatformFontName { move(postscript_name) };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Gfx::BrokeredFont const& font)
{
    TRY(encoder.encode(font.face_id));
    TRY(encoder.encode(font.source));
    return {};
}

template<>
ErrorOr<Gfx::BrokeredFont> decode(Decoder& decoder)
{
    auto face_id = TRY(decoder.decode<u64>());
    auto source = TRY((decoder.decode<Variant<Empty, Gfx::BrokeredFontFile, Gfx::PlatformFontName>>()));
    return Gfx::BrokeredFont { face_id, move(source) };
}

}
