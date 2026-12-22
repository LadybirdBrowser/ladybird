/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "FallbackFont.h"
#include <AK/ConditionVariable.h>
#include <AK/MemoryStream.h>
#include <AK/Queue.h>
#include <AK/Random.h>
#include <AK/ScopeGuard.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/File.h>
#include <LibCore/MappedFile.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibGfx/Font/Typeface.h>
#ifdef AK_OS_MACOS
#    include <LibGfx/Font/TypefaceCoreText.h>
#endif
#include <LibGfx/FontCascadeList.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <LibThreading/Thread.h>

#include <harfbuzz/hb.h>

#define TEST_INPUT(x) ("test-inputs/" x)

namespace {

// The process has one installed font, whose file has a name that is not UTF-8 and was found through a symlink.
struct Global {
    Global()
    {
#ifndef AK_OS_WINDOWS
        auto target = directory.path().append("caf\xe9.ttf"sv);
        // NB: Some file systems have no such names, and then no font is installed.
        if (auto file = Core::File::open(target.string(), Core::File::OpenMode::Write); !file.is_error()) {
            MUST(file.value()->write_until_depleted(MUST(Core::MappedFile::map(installed_font_path))->bytes()));
        } else {
            VERIFY(file.error().code() == EILSEQ);
            file_system_has_the_name = false;
        }

        auto link = directory.path().append("link.ttf"sv);
        MUST(Core::System::symlink(target.string(), link.string()));
        auto uri = ByteString::formatted("file://{}", link.string());
        Gfx::FontDatabase::install_fonts_of_this_process(uri);
        MUST(Core::System::unlink(link.string()));
#else
        auto uri = ByteString::formatted("file://{}", installed_font_path);
        Gfx::FontDatabase::install_fonts_of_this_process(uri);
#endif
    }

    static constexpr auto installed_font_path = "../../Base/res/fonts/SerenitySans-Regular.ttf"sv;

#ifndef AK_OS_WINDOWS
    static inline bool file_system_has_the_name { true };

    // NB: Encoding the typeface opens its file again.
    Test::TemporaryDirectory directory { "TestFont"sv };
#endif
};

TEST_SETUP
{
    static Global global;
}

}

class ConcurrentStart {
public:
    void wait()
    {
        MutexLocker locker(m_mutex);
        ++m_waiting;
        if (m_waiting == 8)
            m_condition.broadcast();
        else
            m_condition.wait_while([&] { return m_waiting < 8; });
    }

private:
    Mutex m_mutex;
    ConditionVariable m_condition { m_mutex };
    size_t m_waiting { 0 };
};

static ErrorOr<NonnullRefPtr<Gfx::Typeface>> load_face(StringView path, Optional<ByteString> file_path = {})
{
    return Gfx::Typeface::try_load_from_font_data(make_ref_counted<Gfx::Typeface::FontDataBacking>(TRY(Core::MappedFile::map(path)), move(file_path)));
}

static bool font_is_emoji(StringView path)
{
    auto typeface = MUST(load_face(path));
    return typeface->font(12)->is_emoji_font();
}

// A COLRv1 color font is recognized.
static bool has_glyph_for(Gfx::Font const& font, u32 code_point)
{
    hb_codepoint_t glyph_id = 0;
    return hb_font_get_nominal_glyph(font.harfbuzz_font(), code_point, &glyph_id) && glyph_id != 0;
}

TEST_CASE(colr_v1_font_is_emoji_font)
{
    EXPECT(font_is_emoji(TEST_INPUT("fonts/colrv1-noname.ttf"sv)));
}

// A monochrome emoji font is a text font, not a color emoji font.
TEST_CASE(monochrome_emoji_font_is_not_emoji_font)
{
    EXPECT(!font_is_emoji(TEST_INPUT("fonts/mono-emoji.ttf"sv)));
}

TEST_CASE(variation_selectors_decide_the_presentation_of_an_emoji)
{
    auto encoded = [](Gfx::EmojiPresentationResult result) { return Array { to_underlying(result.presentation), to_underlying(result.forced) }; };
    constexpr u32 grin = 0x1f600;
    using enum Gfx::EmojiPresentation;
    using enum Gfx::ForcedPresentation;
    EXPECT_EQ(encoded(Gfx::emoji_presentation_for_code_point(grin, {})), encoded({ Emoji, No }));
    EXPECT_EQ(encoded(Gfx::emoji_presentation_for_code_point(grin, 0xfe0f)), encoded({ Emoji, Yes }));
    EXPECT_EQ(encoded(Gfx::emoji_presentation_for_code_point(grin, 0xfe0e)), encoded({ Text, Yes }));
}

// A regular text font is not an emoji font.
TEST_CASE(text_font_is_not_emoji_font)
{
    EXPECT(!font_is_emoji(TEST_INPUT("fonts/text.ttf"sv)));
}

static NonnullRefPtr<Gfx::Font> load_text_font(float point_size)
{
    auto file = MUST(Core::MappedFile::map(TEST_INPUT("fonts/text.ttf"sv)));
    // The typeface outlives the mapping, so let it own a copy of the font data.
    auto typeface = MUST(Gfx::Typeface::try_load_from_temporary_memory(file->bytes()));
    return typeface->font(point_size);
}

#ifdef AK_OS_LINUX
TEST_CASE(linux_system_font_metrics_enclose_the_legacy_ascent_and_descent)
{
    auto file = MUST(Core::MappedFile::map(TEST_INPUT("fonts/text.ttf"sv)));
    auto typeface = MUST(Gfx::Typeface::try_load_from_temporary_memory(file->bytes(), 0, Gfx::SystemFontIdentifier { 1, 1 }));
    auto font = typeface->font(12);

    EXPECT_EQ(font->pixel_metrics().ascent, 16.0f);
    EXPECT_EQ(font->pixel_metrics().descent, 4.0f);
}
#endif

static NonnullRefPtr<Gfx::Typeface const> round_trip_typeface_through_ipc(Gfx::Typeface const& typeface)
{
    IPC::MessageBuffer message_buffer;
    IPC::Encoder encoder { message_buffer };
    MUST(encoder.encode(typeface));

    Queue<IPC::Attachment> attachments;
    for (auto& attachment : message_buffer.take_attachments())
        attachments.enqueue(move(attachment));
    auto data = message_buffer.take_data();
    FixedMemoryStream stream { data.span() };
    IPC::Decoder decoder { stream, attachments };
    return MUST(IPC::decode<NonnullRefPtr<Gfx::Typeface const>>(decoder));
}

TEST_CASE(decoded_typeface_keeps_its_font_data_when_the_sender_overwrites_the_shared_buffer)
{
    auto font_file = MUST(Core::MappedFile::map(TEST_INPUT("fonts/colrv1-noname.ttf"sv)));
    auto shared_font_data = MUST(Core::AnonymousBuffer::create_with_size(font_file->bytes().size()));
    font_file->bytes().copy_to({ shared_font_data.data<u8>(), shared_font_data.size() });
    auto typeface = MUST(Gfx::Typeface::try_load_from_anonymous_buffer(shared_font_data, 0));

    auto decoded = round_trip_typeface_through_ipc(*typeface);
    Bytes { shared_font_data.data<u8>(), shared_font_data.size() }.fill(0);
    EXPECT(decoded->font_data() == font_file->bytes());
}

#ifndef AK_OS_WINDOWS
TEST_CASE(mapped_typeface_keeps_a_non_utf8_symlink_target_through_ipc)
{
    if (!Global::file_system_has_the_name)
        return;
    auto font = Gfx::FontDatabase::get("SerenitySans"_utf16_fly_string, 12, 400, Gfx::FontWidth::Normal, 0);
    VERIFY(font);
    auto original = TRY_OR_FAIL(Core::MappedFile::map(Global::installed_font_path));
    EXPECT_EQ(round_trip_typeface_through_ipc(font->typeface())->font_data(), original->bytes());
}

TEST_CASE(decoded_typeface_keeps_its_font_data_when_the_sender_overwrites_the_named_file)
{
    auto font_file = MUST(Core::MappedFile::map(TEST_INPUT("fonts/colrv1-noname.ttf"sv)));
    auto path = ByteString::formatted("{}/ladybird-typeface-{:016x}", Core::StandardPaths::tempfile_directory(), get_random<u64>());
    MUST(MUST(Core::File::open(path, Core::File::OpenMode::Write))->write_until_depleted(font_file->bytes()));
    ScopeGuard remove_file = [&] { MUST(Core::System::unlink(path)); };

    auto typeface = MUST(load_face(path, path));

    auto decoded = round_trip_typeface_through_ipc(*typeface);
    auto zeros = MUST(ByteBuffer::create_zeroed(font_file->bytes().size()));
    MUST(MUST(Core::File::open(path, Core::File::OpenMode::ReadWrite))->write_until_depleted(zeros));
    EXPECT(decoded->font_data() == font_file->bytes());
}
#endif

#ifdef AK_OS_MACOS
TEST_CASE(system_ui_italic_keeps_its_slope_with_variations)
{
    // A system UI font is one variable face for every style, so its typeface and its fonts answer with the style
    // that they were asked for, also after the typeface crosses IPC.
    float const font_size = 28;
    auto typeface = Gfx::system_ui_typeface({ Gfx::SystemUIFontKind::System, 400, Gfx::FontWidth::Normal, 1 });
    EXPECT(typeface);

    Gfx::FontVariationSettings variations;
    variations.set_weight(400);
    variations.set_width(100);
    variations.set_optical_sizing(font_size);
    auto font = typeface->font(font_size * 0.75f, variations);
    EXPECT_EQ(font->slope(), 1u);
    EXPECT_EQ(font->typeface().slope(), 1u);

    auto decoded = round_trip_typeface_through_ipc(font->typeface());
    EXPECT_EQ(decoded->slope(), 1u);
    EXPECT_EQ(decoded.ptr(), &font->typeface());
}
#endif

// Only ThreadSanitizer can catch a memo race here, since every thread reaches the same verdict.
TEST_CASE(emoji_classification_can_run_on_several_threads)
{
    auto typeface = MUST(load_face(TEST_INPUT("fonts/colrv1-noname.ttf"sv)));
    IGNORE_USE_IN_ESCAPING_LAMBDA auto font = typeface->font(12);

    IGNORE_USE_IN_ESCAPING_LAMBDA Array<bool, 8> verdicts {};
    IGNORE_USE_IN_ESCAPING_LAMBDA ConcurrentStart start;
    Vector<NonnullRefPtr<Threading::Thread>> threads;
    for (size_t thread_index = 0; thread_index < verdicts.size(); ++thread_index) {
        auto thread = Threading::Thread::construct("EmojiVerdict"sv, [&font, &verdicts, &start, thread_index]() {
            start.wait();
            verdicts[thread_index] = font->is_emoji_font();
            return 0;
        });
        thread->start();
        threads.append(move(thread));
    }
    for (auto& thread : threads)
        (void)thread->join();

    for (auto verdict : verdicts)
        EXPECT(verdict);
}

// Only ThreadSanitizer can catch a memo race here, since every thread reads the same head table.
TEST_CASE(typeface_bounding_box_can_be_read_on_several_threads)
{
    auto file = MUST(Core::MappedFile::map(TEST_INPUT("fonts/text.ttf"sv)));
    IGNORE_USE_IN_ESCAPING_LAMBDA NonnullRefPtr<Gfx::Typeface const> typeface = MUST(Gfx::Typeface::try_load_from_temporary_memory(file->bytes()));

    IGNORE_USE_IN_ESCAPING_LAMBDA Array<Gfx::FFI::BoundingBoxInFontUnits, 8> bounding_boxes {};
    IGNORE_USE_IN_ESCAPING_LAMBDA ConcurrentStart start;
    Vector<NonnullRefPtr<Threading::Thread>> threads;
    for (size_t thread_index = 0; thread_index < bounding_boxes.size(); ++thread_index) {
        auto thread = Threading::Thread::construct("TypefaceBoundingBox"sv, [typeface, &bounding_boxes, &start, thread_index]() {
            start.wait();
            bounding_boxes[thread_index] = typeface->facts().bounding_box;
            return 0;
        });
        thread->start();
        threads.append(move(thread));
    }
    for (auto& thread : threads)
        (void)thread->join();

    auto expected = typeface->facts().bounding_box;
    EXPECT_NE(expected.units_per_em, 0u);

    for (auto const& bounding_box : bounding_boxes) {
        EXPECT_EQ(bounding_box.x_min, expected.x_min);
        EXPECT_EQ(bounding_box.y_min, expected.y_min);
        EXPECT_EQ(bounding_box.x_max, expected.x_max);
        EXPECT_EQ(bounding_box.y_max, expected.y_max);
        EXPECT_EQ(bounding_box.units_per_em, expected.units_per_em);
    }
}

TEST_CASE(font_collection_preserves_each_face_style)
{
    auto file = MUST(Core::MappedFile::map(TEST_INPUT("fonts/styles.ttc"sv)));
    for (u32 index = 0; index < 3; ++index) {
        auto result = Gfx::Typeface::try_load_from_temporary_memory(file->bytes(), index);
        EXPECT(!result.is_error());
        if (result.is_error())
            continue;
        auto typeface = result.release_value();
        auto expected_weight = index == 1 ? 700u : 400u;
        auto expected_slope = index == 2 ? 1u : 0u;
        EXPECT_EQ(typeface->weight(), expected_weight);
        EXPECT_EQ(typeface->slope(), expected_slope);
        EXPECT_EQ(typeface->collection_index(), index);
        Gfx::FontVariationSettings variations;
        variations.set_weight(expected_weight);
        variations.set_width(100);
        variations.set_optical_sizing(16);
        auto font = typeface->font(12, variations);
        EXPECT_EQ(font->weight(), expected_weight);
        EXPECT_EQ(font->slope(), expected_slope);
        EXPECT(has_glyph_for(*font, 'a'));
    }
    EXPECT(Gfx::Typeface::try_load_from_temporary_memory(file->bytes(), 3).is_error());
}

TEST_CASE(variations_decide_the_weight_of_a_font)
{
    // The weight axis of the face goes from 300 to 700.
    auto typeface = MUST(load_face(TEST_INPUT("fonts/mono-emoji.ttf"sv)));
    EXPECT_EQ(typeface->weight(), 400u);
    Gfx::FontVariationSettings variations;
    variations.set_weight(650);
    EXPECT_EQ(typeface->font(12, variations)->weight(), 650u);
    variations.set_weight(900);
    EXPECT_EQ(typeface->font(12, variations)->weight(), 700u);
}

TEST_CASE(equal_requests_get_the_same_font)
{
    auto typeface = MUST(load_face(TEST_INPUT("fonts/text.ttf"sv)));
    Gfx::ShapeFeatures features { { { 'l', 'i', 'g', 'a' }, 0 } };
    Gfx::FontPalette palette { .index = 1, .overrides = { { 2, Color::Red } } };
    Gfx::FontMetricsOverrides overrides { .ascent = 2.0f, .descent = {}, .line_gap = 0.5f };
    auto font = typeface->font(12, {}, features, { .bold = true }, overrides, palette);
    EXPECT_EQ(font.ptr(), typeface->font(12, {}, features, { .bold = true }, overrides, palette).ptr());
    EXPECT_NE(font.ptr(), typeface->font(12, {}, features, {}, overrides, palette).ptr());
    EXPECT_NE(font.ptr(), typeface->font(12, {}, {}, { .bold = true }, overrides, palette).ptr());
    EXPECT_NE(font.ptr(), typeface->font(12, {}, features, { .bold = true }, {}, palette).ptr());
    EXPECT_NE(font.ptr(), typeface->font(12, {}, features, { .bold = true }, overrides).ptr());

    EXPECT_EQ(font->features(), features.span());
    EXPECT(font->palette() == palette);
    EXPECT(font->metrics_overrides() == overrides);
    EXPECT_EQ(font->pixel_metrics().ascent, 32.0f);
    EXPECT_EQ(font->pixel_metrics().line_gap, 8.0f);

    auto invisible_font = typeface->invisible_font(12);
    EXPECT(invisible_font->is_invisible());
    EXPECT_NE(invisible_font.ptr(), typeface->invisible_font(12).ptr());
    EXPECT(!typeface->font(12)->is_invisible());
}

TEST_CASE(face_with_a_symbol_cmap_subtable_is_a_symbol_font)
{
    auto file = MUST(Core::MappedFile::map(TEST_INPUT("fonts/symbol-face.ttc"sv)));
    auto symbol_face = MUST(Gfx::Typeface::try_load_from_temporary_memory(file->bytes(), 0));
    auto text_face = MUST(Gfx::Typeface::try_load_from_temporary_memory(file->bytes(), 1));
    EXPECT_EQ(symbol_face->family(), "Symbol Face Test"sv);
    EXPECT_EQ(text_face->family(), "Symbol Face Test"sv);
    EXPECT(symbol_face->is_symbol_font());
    EXPECT(!text_face->is_symbol_font());

    // The symbol face still maps a letter through its Unicode subtable.
    EXPECT(has_glyph_for(*symbol_face->font(12), 'a'));
}

// The answer depends on the installed font set alone, so every thread must reach the same one and
// the memo must match a code point once however many threads ask at the same moment.
TEST_CASE(system_fallback_fonts_can_be_matched_on_several_threads)
{
    constexpr u32 code_point = 0x4e2d;
    auto base_font = load_text_font(12);
    auto count_before = Gfx::FontDatabase::fallback_typeface_count();
    // NB: A machine without a font covering this code point answers null, and null is an answer the
    //     memo keeps like any other, so this test does not depend on what is installed.
    IGNORE_USE_IN_ESCAPING_LAMBDA Array<RefPtr<Gfx::Typeface>, 8> matched {};
    Vector<NonnullRefPtr<Threading::Thread>> threads;
    for (size_t thread_index = 0; thread_index < matched.size(); ++thread_index) {
        auto thread = Threading::Thread::construct("SystemFallbackFont"sv, [base_font, &matched, thread_index]() {
            matched[thread_index] = fallback_typeface(code_point, base_font);
            return 0;
        });
        thread->start();
        threads.append(move(thread));
    }
    for (auto& thread : threads)
        (void)thread->join();

    // One query is matched once, so every thread names the same typeface, not eight equivalent ones.
    for (auto const& typeface : matched)
        EXPECT_EQ(typeface, matched[0]);
    EXPECT_EQ(Gfx::FontDatabase::fallback_typeface_count(), count_before + 1);
    EXPECT_EQ(fallback_typeface(code_point, base_font), matched[0]);

    // The size of the text is no part of the question, so it does not grow the memo.
    (void)fallback_typeface(code_point, load_text_font(13));
    EXPECT_EQ(Gfx::FontDatabase::fallback_typeface_count(), count_before + 1);

    // A different style is a different question, not another answer to the same one.
    (void)fallback_typeface(code_point, base_font, 700);
    EXPECT_EQ(Gfx::FontDatabase::fallback_typeface_count(), count_before + 2);
}
