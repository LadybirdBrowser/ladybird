/*
 * Copyright (c) 2024, Andrew Kaster <andrew@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteReader.h>
#include <AK/Endian.h>
#include <AK/Format.h>
#include <AK/LexicalPath.h>
#include <LibCore/MappedFile.h>
#include <LibCore/Resource.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/PathFontProvider.h>
#include <LibGfx/Font/WOFF/Loader.h>

namespace Gfx {

PathFontProvider::PathFontProvider() = default;
PathFontProvider::~PathFontProvider() = default;

// https://learn.microsoft.com/en-us/typography/opentype/spec/otff#ttc-header
static u32 number_of_fonts_in_ttc(ReadonlyBytes bytes)
{
    // TTC Header:
    //   0-3: ttcTag ('ttcf')
    //   4-7: majorVersion, minorVersion
    //   8-11: numFonts (big-endian u32)
    if (bytes.size() < 12)
        return 1;
    if (bytes.slice(0, 4) != "ttcf"sv.bytes())
        return 1;
    auto num_fonts = AK::convert_between_host_and_big_endian(ByteReader::load32(bytes.offset(8)));

    // The TTC header is followed by an array of 4-byte offsets, one per font. Reject counts that exceed what the file
    // could physically contain.
    if (num_fonts > (bytes.size() - 12) / 4)
        return 1;

    return num_fonts;
}

void PathFontProvider::load_all_fonts_from_uri(StringView uri)
{
    for_each_typeface_in_uri(uri, m_loaded_paths, [this](String const&, u32, FontFileFormat, NonnullRefPtr<Typeface> font) {
        auto& family = m_typeface_by_family.ensure(font->family(), [] {
            return Vector<NonnullRefPtr<Typeface>> {};
        });
        // A face of text goes ahead of the faces of symbol fonts in its family, so that it's the one found for its
        // weight, width and slope.
        if (!font->description().is_symbol_font()) {
            auto index = family.find_first_index_if([](auto const& typeface) { return typeface->description().is_symbol_font(); });
            if (index.has_value()) {
                family.insert(*index, move(font));
                return;
            }
        }
        family.append(move(font));
    });
}

void PathFontProvider::for_each_typeface_in_uri(StringView uri, HashTable<String>& loaded_paths, Function<void(String const&, u32, FontFileFormat, NonnullRefPtr<Typeface>)> callback)
{
    auto root_or_error = Core::Resource::load_from_uri(uri);
    if (root_or_error.is_error()) {
        if (root_or_error.error().is_errno() && root_or_error.error().code() == ENOENT) {
            return;
        }
        dbgln("PathFontProvider::load_all_fonts_from_uri('{}'): {}", uri, root_or_error.error());
        return;
    }
    auto root = root_or_error.release_value();

    auto load_file = [&](Core::Resource& resource) -> IterationDecision {
        auto uri = resource.uri();
        auto path = LexicalPath(uri.bytes_as_string_view());
        auto is_truetype = path.has_extension(".ttf"sv) || path.has_extension(".ttc"sv) || path.has_extension(".otf"sv);
        auto is_woff = path.has_extension(".woff"sv);
        if (!is_truetype && !is_woff)
            return IterationDecision::Continue;

        auto filesystem_path = resource.filesystem_path();
        auto canonical_path = FileSystem::real_path(filesystem_path.bytes_as_string_view());
        if (canonical_path.is_error()) {
            dbgln("PathFontProvider: Unable to canonicalize '{}': {}", filesystem_path, canonical_path.error());
            return IterationDecision::Continue;
        }
        filesystem_path = MUST(String::from_byte_string(canonical_path.release_value()));
        if (loaded_paths.set(filesystem_path, AK::HashSetExistingEntryBehavior::Keep) != AK::HashSetResult::InsertedNewEntry)
            return IterationDecision::Continue;

        if (is_truetype) {
            auto font_count = number_of_fonts_in_ttc(resource.data());
            auto backing = make_ref_counted<Typeface::FontDataBacking>(resource.release_mapped_file());
            for (u32 ttc_index = 0; ttc_index < font_count; ++ttc_index) {
                if (auto font_or_error = Typeface::try_load_from_font_data(backing, ttc_index); !font_or_error.is_error()) {
                    auto font = font_or_error.release_value();
                    font->set_file_path(filesystem_path);
                    callback(filesystem_path, ttc_index, FontFileFormat::OpenType, move(font));
                }
            }
        } else {
            if (auto font_or_error = WOFF::try_load_from_resource(resource); !font_or_error.is_error()) {
                callback(filesystem_path, 0, FontFileFormat::WOFF, font_or_error.release_value());
            }
        }
        return IterationDecision::Continue;
    };
    if (root->is_directory())
        root->for_each_descendant_file(load_file);
    else
        load_file(*root);
}

RefPtr<Gfx::Font> PathFontProvider::get_font(Utf16FlyString const& family, float point_size, unsigned weight, unsigned width, unsigned slope, Optional<FontVariationSettings> const& font_variation_settings, Optional<Gfx::ShapeFeatures> const& shape_features)
{
    auto const compute_default_font_variation_settings = [&](unsigned weight, unsigned width) {
        FontVariationSettings default_font_variation_settings;
        default_font_variation_settings.set_weight(static_cast<float>(weight));
        // NB: We use the pixel size for 'opsz'
        default_font_variation_settings.set_optical_sizing(point_size / 0.75f);

        switch (width) {
        case FontWidth::UltraCondensed:
            default_font_variation_settings.set_width(50);
            break;
        case FontWidth::ExtraCondensed:
            default_font_variation_settings.set_width(62.5);
            break;
        case FontWidth::Condensed:
            default_font_variation_settings.set_width(75);
            break;
        case FontWidth::SemiCondensed:
            default_font_variation_settings.set_width(87.5);
            break;
        case FontWidth::Normal:
            default_font_variation_settings.set_width(100);
            break;
        case FontWidth::SemiExpanded:
            default_font_variation_settings.set_width(112.5);
            break;
        case FontWidth::Expanded:
            default_font_variation_settings.set_width(125);
            break;
        case FontWidth::ExtraExpanded:
            default_font_variation_settings.set_width(150);
            break;
        case FontWidth::UltraExpanded:
            default_font_variation_settings.set_width(200);
            break;
        default:
            VERIFY_NOT_REACHED();
        }

        return default_font_variation_settings;
    };

    auto const compute_default_shape_features = [&]() {
        // NB: These shape features match those applied when all CSS properties are initial values
        Gfx::ShapeFeatures shape_features;
        shape_features.append({ { 'c', 'l', 'i', 'g' }, 1 });
        shape_features.append({ { 'k', 'e', 'r', 'n' }, 1 });
        shape_features.append({ { 'l', 'i', 'g', 'a' }, 1 });
        return shape_features;
    };

    auto it = m_typeface_by_family.find(family);
    if (it == m_typeface_by_family.end())
        return nullptr;
    for (auto const& typeface : it->value) {
        if (typeface->weight() == weight && typeface->width() == width && typeface->slope() == slope)
            return typeface->font(point_size, font_variation_settings.value_or_lazy_evaluated([&] { return compute_default_font_variation_settings(weight, width); }), shape_features.value_or_lazy_evaluated([&] { return compute_default_shape_features(); }));
    }

    return nullptr;
}

void PathFontProvider::for_each_typeface_with_family_name(Utf16FlyString const& family_name, Function<void(Typeface const&)> callback)
{
    auto it = m_typeface_by_family.find(family_name);
    if (it == m_typeface_by_family.end())
        return;
    for (auto const& typeface : it->value) {
        callback(*typeface);
    }
}

void PathFontProvider::for_each_face_with_family_name(Utf16FlyString const& family_name, Function<void(SystemFontFace const&)> callback)
{
    auto it = m_typeface_by_family.find(family_name);
    if (it == m_typeface_by_family.end())
        return;
    for (auto const& typeface : it->value)
        callback({ .weight = typeface->weight(), .width = typeface->width(), .slope = typeface->slope(), .typeface = typeface });
}

bool PathFontProvider::has_typeface_with_family_name(Utf16FlyString const& family_name)
{
    return m_typeface_by_family.contains(family_name);
}

}
