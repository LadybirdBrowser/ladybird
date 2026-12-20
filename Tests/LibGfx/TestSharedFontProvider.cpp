/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Random.h>
#include <AK/ScopeGuard.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/Directory.h>
#include <LibCore/File.h>
#include <LibCore/ResourceImplementation.h>
#include <LibCore/ResourceImplementationFile.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontCatalog.h>
#include <LibGfx/Font/PathFontProvider.h>
#include <LibGfx/Font/SharedFontProvider.h>
#include <LibTest/TestCase.h>

namespace {

struct Global {
    Global()
    {
        Core::ResourceImplementation::install(make<Core::ResourceImplementationFile>(MUST(String::formatted("{}/Base/res", LADYBIRD_SOURCE_DIR))));
    }
};

TEST_SETUP
{
    static Global global;
}

static IPC::File copy_bytes_to_file(ReadonlyBytes bytes)
{
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(bytes.size()));
    bytes.copy_to({ buffer.data<u8>(), buffer.size() });
    return IPC::File::adopt_handle(MUST(buffer.handle().duplicate()));
}

static NonnullOwnPtr<Core::MappedFile> map_bytes(ReadonlyBytes bytes)
{
    auto file = copy_bytes_to_file(bytes);
    return MUST(Core::MappedFile::map_from_shared_memory(file.take_handle(), "font catalog test"sv, bytes.size()));
}

static ByteBuffer make_catalog()
{
    auto builder = MUST(Gfx::FontCatalogBuilder::create(9));
    MUST(builder->add_face({
        .family = "Brokered Test"sv,
        .face_id = 17,
        .ttc_index = 0,
        .weight = 400,
        .width = Gfx::FontWidth::Normal,
        .slope = 0,
        .format = Gfx::FontFileFormat::OpenType,
    }));
    return MUST(builder->serialize());
}

static Gfx::BrokeredFont open_test_font(u64 face_id)
{
    auto path = MUST(String::formatted("{}/Tests/LibGfx/test-inputs/fonts/text.ttf", LADYBIRD_SOURCE_DIR));
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
    return {
        .face_id = face_id,
        .source = Gfx::BrokeredFontFile {
            .ttc_index = 0,
            .format = Gfx::FontFileFormat::OpenType,
            .file = IPC::File::adopt_file(move(file)),
        },
    };
}

static Gfx::BrokeredFont platform_test_font(u64 face_id, String postscript_name)
{
    return {
        .face_id = face_id,
        .source = Gfx::PlatformFontName { move(postscript_name) },
    };
}

}

TEST_CASE(local_font_lookup_preserves_face_names_and_missing_results)
{
    auto catalog = make_catalog();
    Gfx::SharedFontProviderCallbacks callbacks;
    callbacks.match_local_font = [](String const& name) {
        if (name == "Lato Bold"sv || name == "Lato-Bold"sv)
            return open_test_font(17);
        return Gfx::BrokeredFont {};
    };
    auto provider = MUST(Gfx::SharedFontProvider::create(map_bytes(catalog.bytes()), 9, move(callbacks)));
    auto full_name_face = provider->get_typeface_by_local_name("Lato Bold"_string);
    auto postscript_name_face = provider->get_typeface_by_local_name("Lato-Bold"_string);
    EXPECT(full_name_face);
    EXPECT_EQ(full_name_face.ptr(), postscript_name_face.ptr());
    EXPECT(!provider->get_typeface_by_local_name("Lato"_string));
    EXPECT(!provider->get_typeface_by_local_name("Missing"_string));
    auto names = MUST(full_name_face->local_font_names());
    EXPECT_EQ(names.size(), 2u);
    EXPECT_EQ(names[0], "Lato Bold"sv);
    EXPECT_EQ(names[1], "Lato-Bold"sv);
}

TEST_CASE(opens_catalog_faces_lazily_and_caches_them)
{
    auto catalog = make_catalog();
    size_t open_count = 0;
    Gfx::SharedFontProviderCallbacks callbacks;
    callbacks.open_font = [&](u64 generation, u64 face_id) {
        EXPECT_EQ(generation, 9u);
        EXPECT_EQ(face_id, 17u);
        ++open_count;
        return open_test_font(face_id);
    };

    auto provider = MUST(Gfx::SharedFontProvider::create(map_bytes(catalog), 9, move(callbacks)));
    EXPECT_EQ(open_count, 0u);

    auto first_font = provider->get_font("Brokered Test"_utf16_fly_string, 12, 400, Gfx::FontWidth::Normal, 0);
    EXPECT(first_font);
    EXPECT_EQ(open_count, 1u);

    auto second_font = provider->get_font("Brokered Test"_utf16_fly_string, 16, 400, Gfx::FontWidth::Normal, 0);
    EXPECT(second_font);
    EXPECT_EQ(open_count, 1u);

    auto identifier = first_font->typeface().system_font_identifier();
    EXPECT(identifier.has_value());
    EXPECT_EQ(identifier->generation, 9u);
    EXPECT_EQ(identifier->face_id, 17u);
}

TEST_CASE(negatively_caches_failed_catalog_face_opens)
{
    auto catalog = make_catalog();
    size_t open_count = 0;
    Gfx::SharedFontProviderCallbacks callbacks;
    callbacks.open_font = [&](u64, u64 face_id) {
        ++open_count;
        return Gfx::BrokeredFont { .face_id = face_id, .source = Empty {} };
    };

    auto provider = MUST(Gfx::SharedFontProvider::create(map_bytes(catalog), 9, move(callbacks)));
    EXPECT(!provider->get_font("Brokered Test"_utf16_fly_string, 12, 400, Gfx::FontWidth::Normal, 0));
    EXPECT(!provider->get_font("Brokered Test"_utf16_fly_string, 16, 400, Gfx::FontWidth::Normal, 0));
    EXPECT_EQ(open_count, 1u);
}

TEST_CASE(finds_catalog_families_without_opening_faces)
{
    auto catalog = make_catalog();
    size_t open_count = 0;
    Gfx::SharedFontProviderCallbacks callbacks;
    callbacks.open_font = [&](u64, u64 face_id) {
        ++open_count;
        return open_test_font(face_id);
    };

    auto provider = MUST(Gfx::SharedFontProvider::create(map_bytes(catalog), 9, move(callbacks)));
    EXPECT(provider->has_typeface_with_family_name("Brokered Test"_utf16_fly_string));
    EXPECT(provider->has_typeface_with_family_name("brokered test"_utf16_fly_string));
    EXPECT(!provider->has_typeface_with_family_name("Missing"_utf16_fly_string));
    EXPECT_EQ(open_count, 0u);
}

TEST_CASE(describes_catalog_faces_without_opening_them)
{
    auto catalog = make_catalog();
    size_t open_count = 0;
    Gfx::SharedFontProviderCallbacks callbacks;
    callbacks.open_font = [&](u64, u64 face_id) {
        ++open_count;
        return open_test_font(face_id);
    };

    auto provider = MUST(Gfx::SharedFontProvider::create(map_bytes(catalog), 9, move(callbacks)));
    Vector<Gfx::SystemFontFace> faces;
    provider->for_each_face_with_family_name("Brokered Test"_utf16_fly_string, [&](Gfx::SystemFontFace const& face) {
        faces.append(face);
    });
    EXPECT_EQ(faces.size(), 1u);
    EXPECT_EQ(open_count, 0u);
    EXPECT_EQ(faces[0].weight, 400u);
    EXPECT_EQ(faces[0].width, Gfx::FontWidth::Normal);
    EXPECT_EQ(faces[0].slope, 0u);

    auto const* identifier = faces[0].typeface.get_pointer<Gfx::SystemFontIdentifier>();
    EXPECT(identifier);
    if (identifier) {
        EXPECT_EQ(identifier->generation, 9u);
        EXPECT_EQ(identifier->face_id, 17u);
        EXPECT(provider->get_typeface_by_id(identifier->generation, identifier->face_id));
        EXPECT_EQ(open_count, 1u);
    }
}

TEST_CASE(empty_catalog_preserves_platform_broker_fallback)
{
    size_t match_count = 0;
    Gfx::SharedFontProviderCallbacks callbacks;
    callbacks.match_font = [&](String const& family, u16 weight, u16 width, u8 slope) {
        EXPECT_EQ(family, "Platform Alias"sv);
        EXPECT_EQ(weight, 400u);
        EXPECT_EQ(width, Gfx::FontWidth::Normal);
        EXPECT_EQ(slope, 0u);
        ++match_count;
        return open_test_font(91);
    };

    auto malformed = MUST(ByteBuffer::copy("not a font catalog"sv.bytes()));
    auto provider = Gfx::SharedFontProvider::create(map_bytes(malformed), 9, move(callbacks));
    EXPECT(provider.is_error());

    provider = Gfx::SharedFontProvider::create_empty(9, move(callbacks));
    EXPECT(!provider.is_error());
    auto font = provider.value()->get_font("Platform Alias"_utf16_fly_string, 12, 400, Gfx::FontWidth::Normal, 0);
    EXPECT(font);
    EXPECT_EQ(match_count, 1u);

    auto identifier = font->typeface().system_font_identifier();
    EXPECT(identifier.has_value());
    EXPECT_EQ(identifier->generation, 9u);
    EXPECT_EQ(identifier->face_id, 91u);
}

TEST_CASE(catalog_file_factory_preserves_callbacks_during_fallback)
{
    size_t match_count = 0;
    Gfx::SharedFontProviderCallbacks callbacks;
    callbacks.match_font = [&](String const&, u16, u16, u8) {
        ++match_count;
        return open_test_font(92);
    };

    auto malformed = MUST(ByteBuffer::copy("not a font catalog"sv.bytes()));
    auto file = copy_bytes_to_file(malformed);
    auto provider = MUST(Gfx::SharedFontProvider::create_from_catalog_file_or_empty(move(file), malformed.size(), 9, move(callbacks)));

    EXPECT(provider->get_font("Platform Alias"_utf16_fly_string, 12, 400, Gfx::FontWidth::Normal, 0));
    EXPECT_EQ(match_count, 1u);
}

TEST_CASE(catalog_file_factory_handles_mapping_failure)
{
    size_t match_count = 0;
    Gfx::SharedFontProviderCallbacks callbacks;
    callbacks.match_font = [&](String const&, u16, u16, u8) {
        ++match_count;
        return open_test_font(96);
    };

    auto provider = MUST(Gfx::SharedFontProvider::create_from_catalog_file_or_empty({}, 1, 9, move(callbacks)));

    EXPECT(provider->get_font("Platform Alias"_utf16_fly_string, 12, 400, Gfx::FontWidth::Normal, 0));
    EXPECT_EQ(match_count, 1u);
}

TEST_CASE(unknown_width_uses_normal_variation_width)
{
    Gfx::SharedFontProviderCallbacks callbacks;
    callbacks.match_font = [](String const&, u16, u16, u8) {
        return open_test_font(93);
    };

    auto provider = MUST(Gfx::SharedFontProvider::create_empty(9, move(callbacks)));
    auto font = provider->get_font("Platform Alias"_utf16_fly_string, 12, 400, 99, 0);
    EXPECT(font);

    auto variation_width = font->variation_settings().axes.get(Gfx::FourCC("wdth"));
    EXPECT(variation_width.has_value());
    EXPECT_EQ(variation_width.value(), 100.0f);
}

TEST_CASE(caches_code_point_fallback_matches_and_misses)
{
    size_t match_count = 0;
    Gfx::SharedFontProviderCallbacks callbacks;
    callbacks.match_font_for_code_point = [&](u32 code_point, String const&, u16, u16, u8, bool) {
        ++match_count;
        if (code_point == 'A')
            return open_test_font(94);
        return Gfx::BrokeredFont {};
    };

    auto provider = MUST(Gfx::SharedFontProvider::create_empty(9, move(callbacks)));
    EXPECT(provider->get_font_for_code_point('A', {}, 12, 400, Gfx::FontWidth::Normal, 0, false));
    EXPECT(provider->get_font_for_code_point('A', {}, 16, 400, Gfx::FontWidth::Normal, 0, false));
    EXPECT_EQ(match_count, 1u);

    EXPECT(!provider->get_font_for_code_point('B', {}, 12, 400, Gfx::FontWidth::Normal, 0, false));
    EXPECT(!provider->get_font_for_code_point('B', {}, 16, 400, Gfx::FontWidth::Normal, 0, false));
    EXPECT_EQ(match_count, 2u);

    EXPECT(provider->get_font_for_code_point('A', {}, 12, 700, Gfx::FontWidth::Normal, 0, false));
    EXPECT(provider->get_font_for_code_point('A', {}, 12, 400, Gfx::FontWidth::Normal, 0, true));
    EXPECT_EQ(match_count, 4u);
}

#ifdef AK_OS_MACOS
TEST_CASE(opens_platform_fonts_by_name_in_process)
{
    // A platform font is opened by its PostScript name in the client, and every Mac has Helvetica.
    size_t match_count = 0;
    Gfx::SharedFontProviderCallbacks callbacks;
    callbacks.match_font_for_code_point = [&](u32, String const&, u16, u16, u8, bool) {
        ++match_count;
        return platform_test_font(96, "Helvetica"_string);
    };

    auto provider = MUST(Gfx::SharedFontProvider::create_empty(9, move(callbacks)));
    auto font = provider->get_font_for_code_point('A', {}, 12, 400, Gfx::FontWidth::Normal, 0, false);
    EXPECT(font);
    EXPECT_EQ(font->typeface().postscript_name(), "Helvetica"_string);
    auto identifier = font->typeface().system_font_identifier();
    EXPECT(identifier.has_value());
    EXPECT_EQ(identifier->face_id, 96u);

    // The by-id lookup that a compositor makes for this face must find the local match without another broker call.
    EXPECT(provider->get_typeface_by_id(9, 96));
    EXPECT_EQ(match_count, 1u);
}
#endif

TEST_CASE(negatively_caches_platform_fonts_that_do_not_open)
{
    size_t match_count = 0;
    Gfx::SharedFontProviderCallbacks callbacks;
    callbacks.match_font_for_code_point = [&](u32, String const&, u16, u16, u8, bool) {
        ++match_count;
        return platform_test_font(97, "Ladybird-NoSuchFont"_string);
    };

    auto provider = MUST(Gfx::SharedFontProvider::create_empty(9, move(callbacks)));
    EXPECT(!provider->get_font_for_code_point('A', {}, 12, 400, Gfx::FontWidth::Normal, 0, false));
    EXPECT(!provider->get_font_for_code_point('A', {}, 16, 400, Gfx::FontWidth::Normal, 0, false));
    EXPECT_EQ(match_count, 1u);
}

#ifndef AK_OS_WINDOWS
TEST_CASE(path_provider_deduplicates_canonical_paths)
{
    auto font_directory = MUST(String::formatted("{}/Tests/LibGfx/test-inputs/fonts", LADYBIRD_SOURCE_DIR));
    auto source_directory = MUST(FileSystem::real_path(font_directory));
    auto temporary_directory = MUST(String::formatted("{}/ladybird-font-dedup-{:016x}", Core::StandardPaths::tempfile_directory(), get_random<u64>()));
    MUST(Core::Directory::create(temporary_directory.to_byte_string(), Core::Directory::CreateDirectories::Yes));
    auto symlink_path = MUST(String::formatted("{}/fonts", temporary_directory));
    ScopeGuard cleanup = [&] {
        (void)Core::System::unlink(symlink_path);
        (void)Core::System::rmdir(temporary_directory);
    };
    MUST(Core::System::symlink(source_directory, symlink_path));

    HashTable<ByteString> loaded_paths;
    size_t face_count = 0;
    Gfx::PathFontProvider::for_each_typeface_in_uri(MUST(String::formatted("file://{}", source_directory)), loaded_paths, [&](ByteString const&, u32, Gfx::FontFileFormat, NonnullRefPtr<Gfx::Typeface>) {
        ++face_count;
    });
    auto original_face_count = face_count;
    EXPECT(original_face_count > 0);

    Gfx::PathFontProvider::for_each_typeface_in_uri(MUST(String::formatted("file://{}", symlink_path)), loaded_paths, [&](ByteString const&, u32, Gfx::FontFileFormat, NonnullRefPtr<Gfx::Typeface>) {
        ++face_count;
    });
    EXPECT_EQ(face_count, original_face_count);
}
#endif

TEST_CASE(file_collection_faces_share_the_same_mapping)
{
    HashTable<ByteString> loaded_paths;
    Vector<NonnullRefPtr<Gfx::Typeface>> faces;
    auto uri = MUST(String::formatted("file://{}/Tests/LibGfx/test-inputs/fonts", LADYBIRD_SOURCE_DIR));
    Gfx::PathFontProvider::for_each_typeface_in_uri(uri, loaded_paths, [&](ByteString const&, u32 index, Gfx::FontFileFormat, NonnullRefPtr<Gfx::Typeface> typeface) {
        if (typeface->family() != "Collection Test"sv)
            return;
        EXPECT_EQ(index, faces.size());
        EXPECT_EQ(typeface->weight(), index == 1 ? 700u : 400u);
        EXPECT_EQ(typeface->slope(), index == 2 ? 1u : 0u);
        if (!faces.is_empty())
            EXPECT_EQ(typeface->font_data().data(), faces.first()->font_data().data());
        faces.append(move(typeface)); });
    EXPECT_EQ(faces.size(), 3u);
}

TEST_CASE(path_provider_finds_a_symbol_face_last)
{
    // The first face of the collection has a symbol cmap subtable, and the second doesn't. Both are of one family, at
    // the same weight, width and slope.
    Gfx::PathFontProvider provider;
    provider.load_all_fonts_from_uri(MUST(String::formatted("file://{}/Tests/LibGfx/test-inputs/fonts", LADYBIRD_SOURCE_DIR)));

    auto font = provider.get_font("Symbol Face Test"_utf16_fly_string, 12, 400, 5, 0);
    EXPECT(font);
    if (font)
        EXPECT_EQ(font->typeface().collection_index(), 1u);

    Vector<u32> indices;
    provider.for_each_typeface_with_family_name("Symbol Face Test"_utf16_fly_string, [&](Gfx::Typeface const& typeface) {
        indices.append(typeface.collection_index());
    });
    EXPECT_EQ(indices, (Vector<u32> { 1, 0 }));
}
