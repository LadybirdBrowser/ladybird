/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/File.h>
#include <LibCore/MappedFile.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontCatalog.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <LibWebView/FontService.h>
#include <sys/mman.h>

TEST_CASE(font_catalog_is_shared_read_only)
{
    auto font_service = WebView::FontService::create({});
    auto catalog = MUST(font_service->clone_catalog());
    VERIFY(catalog.size > 0);

    // Every helper gets this descriptor. None of them may change the catalog that the others read. On Linux the
    // descriptor stays read-write and seals refuse writable mappings, elsewhere it is opened read-only.
    auto fd = catalog.file.fd();
    EXPECT_EQ(mmap(nullptr, catalog.size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0), MAP_FAILED);

    auto* mapping = mmap(nullptr, catalog.size, PROT_READ, MAP_SHARED, fd, 0);
    EXPECT_NE(mapping, MAP_FAILED);
}

namespace WebView {

struct FontServiceTestAccess {
    static Gfx::BrokeredFont materialize(FontService& service, Gfx::SystemFontMatch match, String key)
    {
        MutexLocker locker(service.m_mutex);
        MUST(service.wait_until_ready());
        return service.materialize(move(match), move(key));
    }

    static Optional<u64> catalog_face_id(FontService& service, Gfx::SystemFontFile const& file)
    {
        MutexLocker locker(service.m_mutex);
        MUST(service.wait_until_ready());
        return service.m_face_id_by_source.get({ .path = file.path, .ttc_index = file.ttc_index, .format = file.format });
    }
};

}

static Gfx::SystemFontFile test_font_file(StringView name, u32 ttc_index = 0)
{
    auto path = MUST(FileSystem::real_path(ByteString::formatted("../LibGfx/test-inputs/fonts/{}", name)));
    return { .path = move(path), .ttc_index = ttc_index };
}

TEST_CASE(dynamic_matches_of_one_face_share_its_id)
{
    auto service = WebView::FontService::create({});
    auto first = WebView::FontServiceTestAccess::materialize(*service, test_font_file("text.ttf"sv), "first-match"_string);
    auto repeated = WebView::FontServiceTestAccess::materialize(*service, test_font_file("text.ttf"sv), "second-match"_string);
    auto other_file = WebView::FontServiceTestAccess::materialize(*service, test_font_file("mono-emoji.ttf"sv), "other-file"_string);
    auto other_face = WebView::FontServiceTestAccess::materialize(*service, test_font_file("styles.ttc"sv, 1), "other-face"_string);
    auto first_face = WebView::FontServiceTestAccess::materialize(*service, test_font_file("styles.ttc"sv, 0), "first-face"_string);
    EXPECT_NE(first.face_id, 0u);
    EXPECT_EQ(first.face_id, repeated.face_id);
    EXPECT_NE(first.face_id, other_file.face_id);
    EXPECT_NE(other_face.face_id, first_face.face_id);

    // A platform font is one face by its PostScript name.
    auto platform_font = WebView::FontServiceTestAccess::materialize(*service, Gfx::PlatformFontName { "Ladybird-Test"_string }, "platform-font"_string);
    auto repeated_platform_font = WebView::FontServiceTestAccess::materialize(*service, Gfx::PlatformFontName { "Ladybird-Test"_string }, "repeated-platform-font"_string);
    EXPECT_NE(platform_font.face_id, 0u);
    EXPECT_EQ(platform_font.face_id, repeated_platform_font.face_id);
    EXPECT_NE(platform_font.face_id, first.face_id);

    // A match names the face, which the renderer opens where it does not hold it yet.
    auto generation = MUST(service->clone_catalog()).generation;
    EXPECT(first.source.has<Empty>());
    EXPECT(service->open_font(generation, platform_font.face_id).source.has<Gfx::PlatformFontName>());

    // The renderer gets the file itself, not a copy of its data.
    auto opened = service->open_font(generation, first.face_id);
    auto* font_file = opened.source.get_pointer<Gfx::BrokeredFontFile>();
    EXPECT(font_file);
    auto mapped_file = MUST(Core::MappedFile::map_from_handle(font_file->file.take_handle(), "brokered font"sv));
    auto original_file = MUST(Core::MappedFile::map("../LibGfx/test-inputs/fonts/text.ttf"sv));
    EXPECT_EQ(mapped_file->bytes(), original_file->bytes());
}

TEST_CASE(dynamic_matches_of_a_catalog_face_use_its_catalog_id)
{
    auto directory = MUST(FileSystem::real_path("../LibGfx/test-inputs/fonts"sv));
    auto service = WebView::FontService::create({ MUST(String::from_byte_string(directory)) });

    // NB: The face is found by its file, as its name may belong to the same font installed on the system.
    auto catalog_face_id = WebView::FontServiceTestAccess::catalog_face_id(*service, test_font_file("text.ttf"sv));
    EXPECT(catalog_face_id.has_value());

    auto match = WebView::FontServiceTestAccess::materialize(*service, test_font_file("text.ttf"sv), "catalog-face"_string);
    EXPECT_EQ(match.face_id, *catalog_face_id);
}

TEST_CASE(catalog_matches_a_symbol_face_last)
{
    // The first face of the collection has a symbol cmap subtable, and the second doesn't. Both are of one family, at
    // the same weight, width and slope.
    auto font_directory = MUST(FileSystem::real_path("../LibGfx/test-inputs/fonts"sv));
    auto service = WebView::FontService::create({ MUST(String::from_byte_string(font_directory)) });
    auto catalog = MUST(service->clone_catalog());
    auto mapping = MUST(Core::MappedFile::map_from_handle_range(catalog.file.take_handle(), "font catalog"sv, 0, catalog.size));
    auto parsed_catalog = MUST(Gfx::FontCatalog::parse(mapping->bytes(), catalog.generation));

    auto match = parsed_catalog->match_style("Symbol Face Test"sv, 400, 5, 0);
    EXPECT(match.has_value());
    EXPECT_EQ(match->ttc_index, 1u);

    EXPECT_EQ(parsed_catalog->family_face_count("Symbol Face Test"sv), 2u);
    auto first_face = parsed_catalog->family_face_at("Symbol Face Test"sv, 0);
    EXPECT(first_face.has_value());
    EXPECT_EQ(first_face->ttc_index, 1u);
}

#ifdef AK_OS_MACOS
TEST_CASE(core_text_fonts_are_available_by_family_and_local_name)
{
    auto match = Gfx::SystemFontMatcher::match_family_style("PingFang SC"sv, 400, Gfx::FontWidth::Normal, 0);
    if (!match.has_value() || !match->has<Gfx::SystemFontFile>())
        return;
    auto service = WebView::FontService::create({});
    auto face_id = WebView::FontServiceTestAccess::catalog_face_id(*service, match->get<Gfx::SystemFontFile>());
    EXPECT(face_id.has_value());
    EXPECT_NE(service->match_local_font("PingFangSC-Regular"_string).face_id, 0u);
    EXPECT_EQ(service->match_local_font("PingFangSC-Nonexistent"_string).face_id, 0u);
}
#endif

#ifndef AK_OS_WINDOWS
TEST_CASE(font_service_opens_a_font_with_a_non_utf8_filename)
{
    Test::TemporaryDirectory directory { "TestFontService"sv };
    auto path = directory.path().append("caf\xe9.ttf"sv);
    auto result = Core::File::open(path.string(), Core::File::OpenMode::Write);
    if (result.is_error() && result.error().code() == EILSEQ)
        return;
    auto file = TRY_OR_FAIL(move(result));
    auto original = TRY_OR_FAIL(Core::MappedFile::map("../../Base/res/fonts/SerenitySans-Regular.ttf"sv));
    TRY_OR_FAIL(file->write_until_depleted(original->bytes()));
    file->close();

    auto service = WebView::FontService::create({ TRY_OR_FAIL(String::from_byte_string(directory.path().string())) });
    auto catalog = TRY_OR_FAIL(service->clone_catalog());
    auto match = Gfx::SystemFontMatcher::loadable_file(path.string(), 0);
    EXPECT(match.has_value());
    if (!match.has_value())
        return;
    auto id = WebView::FontServiceTestAccess::catalog_face_id(*service, *match);
    EXPECT(id.has_value());
    if (!id.has_value())
        return;
    auto opened = service->open_font(catalog.generation, *id);
    auto* source = opened.source.get_pointer<Gfx::BrokeredFontFile>();
    EXPECT(source);
    if (!source)
        return;
    auto mapping = TRY_OR_FAIL(Core::MappedFile::map_from_handle(source->file.take_handle(), "brokered font"sv));
    auto face = TRY_OR_FAIL(Gfx::Typeface::try_load_from_font_data(make_ref_counted<Gfx::Typeface::FontDataBacking>(move(mapping)), source->ttc_index));
    EXPECT_EQ(face->family(), "SerenitySans"_utf16_fly_string);
    EXPECT(face->font(12)->horizontal_advance_of_code_point('A').value_or(0) > 0);
}
#endif
