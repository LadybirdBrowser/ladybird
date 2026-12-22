/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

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
#include <LibGfx/Font/PathFontProvider.h>
#include <LibGfx/Font/SystemFallbackFonts.h>
#include <LibGfx/Font/SystemFontMatcher.h>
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

struct Global {
    Global()
    {
        Gfx::FontDatabase::the().install_system_font_provider(make<Gfx::PathFontProvider>());
    }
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

TEST_CASE(generic_family_defers_to_color_emoji_for_default_emoji_presentation)
{
    auto load = [](StringView path) {
        return MUST(load_face(path))->font(12);
    };
    auto text = load(TEST_INPUT("fonts/mono-emoji.ttf"sv));
    auto color = load(TEST_INPUT("fonts/colrv1-noname.ttf"sv));
    using FamilyKind = Gfx::FontCascadeListBuilder::FamilyKind;
    auto make_cascade = [&](FamilyKind kind, bool with_color) {
        auto builder = Gfx::FontCascadeListBuilder::create();
        auto family = Gfx::FontCascadeListBuilder::create();
        family->add(text);
        builder->extend(move(*family), kind);
        if (with_color)
            builder->add(color);
        return builder->build();
    };
    auto generic = make_cascade(FamilyKind::Generic, true);
    auto named = make_cascade(FamilyKind::Named, true);
    auto outline_only = make_cascade(FamilyKind::Generic, false);
    EXPECT(!generic->equals(*named));
    constexpr u32 grin = 0x1f600;
    auto normal = Gfx::emoji_presentation_for_code_point(grin, {});
    auto emoji = Gfx::emoji_presentation_for_code_point(grin, 0xfe0f);
    auto outline = Gfx::emoji_presentation_for_code_point(grin, 0xfe0e);
    for (auto lookup : { Gfx::FontCascadeList::Lookup::Live, Gfx::FontCascadeList::Lookup::Frozen }) {
        EXPECT_EQ(&generic->font_for_code_point(grin, normal, lookup), color.ptr());
        EXPECT_EQ(&generic->font_for_code_point(grin, outline, lookup), text.ptr());
        EXPECT_EQ(&named->font_for_code_point(grin, normal, lookup), text.ptr());
        EXPECT_EQ(&named->font_for_code_point(grin, emoji, lookup), color.ptr());
        EXPECT_EQ(&outline_only->font_for_code_point(grin, normal, lookup), text.ptr());
    }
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

// The pending faces of the tests, by number: the period each is in, and how many times each was resolved.
static HashMap<u64, Gfx::PendingFontState> s_face_states;
static HashMap<u64, u32> s_face_resolves;

static void add_pending_face(Gfx::FontCascadeListBuilder& cascade, Vector<Gfx::UnicodeRange> ranges, u64 face_id, Gfx::PendingFontState state, Gfx::PendingFaceFont font = {})
{
    Gfx::set_pending_face_resolver([](u64 face_id) -> Optional<Gfx::PendingFontState> {
        ++s_face_resolves.ensure(face_id);
        return s_face_states.get(face_id);
    });
    s_face_states.set(face_id, state);
    cascade.add_pending_face(move(ranges), face_id, state, move(font));
}

static u32 resolves_of(u64 face_id)
{
    return s_face_resolves.get(face_id).value_or(0);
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

TEST_CASE(pending_font_only_hides_its_unicode_range)
{
    auto font = load_text_font(16);
    auto builder = Gfx::FontCascadeListBuilder::create();
    add_pending_face(*builder, { { 'a', 'a' } }, 1, Gfx::PendingFontState::Invisible);
    builder->add(font);
    builder->set_last_resort_font(font);
    auto cascade = builder->build();
    EXPECT(cascade->font_for_code_point('a').is_invisible());
    EXPECT(!cascade->font_for_code_point('b').is_invisible());
    EXPECT_EQ(&cascade->font_for_code_point('a'), &cascade->font_for_code_point('a'));
    EXPECT_EQ(cascade->first_available_font().pixel_size(), font->pixel_size());
}

TEST_CASE(pending_font_does_not_load_fallback_fonts)
{
    auto font = load_text_font(16);
    auto builder = Gfx::FontCascadeListBuilder::create();
    add_pending_face(*builder, { { 0, 0x10FFFF } }, 2, Gfx::PendingFontState::Visible);
    add_pending_face(*builder, { { 0, 0x10FFFF } }, 3, Gfx::PendingFontState::Invisible);
    builder->add(font);
    builder->set_last_resort_font(font);
    auto cascade = builder->build();
    EXPECT_EQ(&cascade->font_for_code_point('a'), font.ptr());
    EXPECT_EQ(resolves_of(3), 0u);
}

TEST_CASE(pending_font_can_resolve_synchronously_without_loading_fallbacks)
{
    auto local_font = load_text_font(24);
    auto fallback_font = load_text_font(16);
    auto builder = Gfx::FontCascadeListBuilder::create();
    add_pending_face(*builder, { { 'a', 'a' } }, 4, Gfx::PendingFontState::Invisible, [local_font] { return local_font; });
    add_pending_face(*builder, { { 'a', 'a' } }, 5, Gfx::PendingFontState::Invisible);
    builder->add(fallback_font);
    builder->set_last_resort_font(fallback_font);
    auto cascade = builder->build();
    EXPECT_EQ(&cascade->font_for_code_point('b'), fallback_font.ptr());
    EXPECT_EQ(resolves_of(4), 0u);
    EXPECT_EQ(&cascade->font_for_code_point('a'), local_font.ptr());
    EXPECT_EQ(&cascade->font_for_code_point('a'), local_font.ptr());
    // NB: A live lookup asks the document about the face each time.
    EXPECT_EQ(resolves_of(4), 2u);
    EXPECT_EQ(resolves_of(5), 0u);
}

TEST_CASE(pending_font_becoming_resident_replaces_ascii_fallback)
{
    auto local_font = load_text_font(24);
    auto fallback_font = load_text_font(16);
    bool resident = false;
    auto builder = Gfx::FontCascadeListBuilder::create();
    add_pending_face(*builder, { { 'a', 'a' } }, 6, Gfx::PendingFontState::Visible, [&]() -> RefPtr<Gfx::Font const> { return resident ? local_font.ptr() : nullptr; });
    builder->add(fallback_font);
    builder->set_last_resort_font(fallback_font);
    auto cascade = builder->build();
    EXPECT_EQ(&cascade->font_for_code_point('a'), fallback_font.ptr());
    resident = true;
    EXPECT_EQ(&cascade->font_for_code_point('a'), local_font.ptr());
}

TEST_CASE(first_available_font_resolves_resident_faces_in_cascade_order)
{
    auto local_font = load_text_font(24);
    auto fallback_font = load_text_font(16);
    bool resident = false;
    auto builder = Gfx::FontCascadeListBuilder::create();
    add_pending_face(*builder, { { 'a', 'a' } }, 7, Gfx::PendingFontState::Invisible);
    add_pending_face(*builder, { { ' ', ' ' } }, 8, Gfx::PendingFontState::Invisible, [&]() -> RefPtr<Gfx::Font const> { return resident ? local_font.ptr() : nullptr; });
    add_pending_face(*builder, { { 0, 0x10FFFF } }, 9, Gfx::PendingFontState::Visible);
    builder->add(fallback_font);
    builder->set_last_resort_font(fallback_font);
    auto cascade = builder->build();
    EXPECT_EQ(&cascade->first_available_font(), fallback_font.ptr());
    resident = true;
    EXPECT_EQ(&cascade->first_available_font(), local_font.ptr());
    EXPECT_EQ(resolves_of(7), 0u);
    EXPECT_EQ(resolves_of(9), 0u);
}

TEST_CASE(loaded_font_precedes_pending_font_after_extending_cascade)
{
    auto font = load_text_font(16);
    auto builder = Gfx::FontCascadeListBuilder::create();
    builder->add(font);
    auto later_family = Gfx::FontCascadeListBuilder::create();
    add_pending_face(*later_family, { { 0, 0x10FFFF } }, 10, Gfx::PendingFontState::Invisible);
    builder->extend(move(*later_family));
    builder->set_last_resort_font(font);
    auto cascade = builder->build();
    EXPECT_EQ(&cascade->font_for_code_point('a'), font.ptr());
    EXPECT_EQ(resolves_of(10), 0u);
}

TEST_CASE(failed_font_allows_loading_the_next_face)
{
    auto font = load_text_font(16);
    auto builder = Gfx::FontCascadeListBuilder::create();
    add_pending_face(*builder, { { 0, 0x10FFFF } }, 11, Gfx::PendingFontState::Failed);
    add_pending_face(*builder, { { 0, 0x10FFFF } }, 12, Gfx::PendingFontState::Invisible);
    builder->set_last_resort_font(font);
    auto cascade = builder->build();
    EXPECT(cascade->font_for_code_point('a').is_invisible());
}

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
    Test::TemporaryDirectory directory { "TestFont"sv };
    auto target = directory.path().append("caf\xe9.ttf"sv);
    auto result = Core::File::open(target.string(), Core::File::OpenMode::Write);
    if (result.is_error() && result.error().code() == EILSEQ)
        return;
    auto file = TRY_OR_FAIL(move(result));
    auto original = TRY_OR_FAIL(Core::MappedFile::map("../../Base/res/fonts/SerenitySans-Regular.ttf"sv));
    TRY_OR_FAIL(file->write_until_depleted(original->bytes()));
    file->close();

    auto link = directory.path().append("link.ttf"sv);
    TRY_OR_FAIL(Core::System::symlink(target.string(), link.string()));
    Gfx::PathFontProvider provider;
    provider.load_all_fonts_from_uri(ByteString::formatted("file://{}", link.string()));
    TRY_OR_FAIL(Core::System::unlink(link.string()));
    auto font = provider.get_font("SerenitySans"_utf16_fly_string, 12, 400, Gfx::FontWidth::Normal, 0);
    EXPECT(font);
    if (font)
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
TEST_CASE(code_point_fallback_searches_the_fallback_fonts_of_the_base_family)
{
    // Menlo has no U+2024 ONE DOT LEADER, and its fallback fonts give one as wide as its own glyphs.
    auto base = Gfx::SystemFontMatcher::match_family_style("Menlo"sv, 400, Gfx::FontWidth::Normal, 0);
    EXPECT(base.has_value());
    auto fallback = Gfx::SystemFontMatcher::match_code_point(0x2024, "Menlo"sv, 400, Gfx::FontWidth::Normal, 0, false);
    EXPECT(fallback.has_value());
    if (!base.has_value() || !fallback.has_value())
        return;
    auto base_font = MUST(Gfx::SystemFontMatcher::load(*base))->font(10.5f);
    auto fallback_font = MUST(Gfx::SystemFontMatcher::load(*fallback))->font(10.5f);
    EXPECT_APPROXIMATE_WITH_ERROR(fallback_font->horizontal_advance_of_code_point(0x2024).value_or(0), base_font->horizontal_advance_of_code_point('A').value_or(0), 0.1f);
}

TEST_CASE(code_point_fallback_finds_a_glyph_for_historic_site)
{
    auto match = Gfx::SystemFontMatcher::match_code_point(0x26ec, "Arial"sv, 400, Gfx::FontWidth::Normal, 0, false);
    EXPECT(match.has_value());
    if (match.has_value())
        EXPECT(has_glyph_for(*MUST(Gfx::SystemFontMatcher::load(*match))->font(24), 0x26ec));
}

TEST_CASE(code_point_fallback_in_text_presentation_avoids_the_color_emoji_font)
{
    // U+267F WHEELCHAIR SYMBOL defaults to emoji presentation, and a monochrome font has it too.
    auto family_of = [](u32 code_point, bool prefer_color_emoji) -> Optional<Utf16FlyString> {
        auto match = Gfx::SystemFontMatcher::match_code_point(code_point, {}, 400, Gfx::FontWidth::Normal, 0, prefer_color_emoji);
        if (!match.has_value())
            return {};
        return MUST(Gfx::SystemFontMatcher::load(*match))->family();
    };
    auto color_family = family_of(0x267F, true);
    auto text_family = family_of(0x267F, false);
    EXPECT(color_family.has_value());
    EXPECT(text_family.has_value());
    EXPECT_EQ(color_family.value_or({}), "Apple Color Emoji"sv);
    EXPECT_NE(text_family.value_or({}), "Apple Color Emoji"sv);
}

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

TEST_CASE(last_value_of_a_variation_axis_wins)
{
    Gfx::FontVariationSettings variations;
    variations.set_weight(400);
    variations.set_optical_sizing(12);
    Vector<Gfx::FontVariationAxis> axes { { "wght", 500 }, { "slnt", -5 }, { "GRAD", 1 }, { "wght", 600 }, { "slnt", 0 } };
    variations.set_all(axes);

    Vector<Gfx::FontVariationAxis> expected { { "GRAD", 1 }, { "opsz", 12 }, { "slnt", 0 }, { "wght", 600 } };
    EXPECT_EQ(variations.axes.span(), expected.span());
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
    Gfx::clear_system_fallback_font_cache();
    IGNORE_USE_IN_ESCAPING_LAMBDA Gfx::SystemFallbackFontKey key {
        .code_point = 0x4e2d,
        .base_family = {},
        .weight = 400,
        .width = Gfx::FontWidth::Normal,
        .slope = 0,
        .prefer_color_emoji = false,
    };
    // NB: A machine without a font covering this code point answers null, and null is an answer the
    //     memo keeps like any other, so this test does not depend on what is installed.
    IGNORE_USE_IN_ESCAPING_LAMBDA Array<RefPtr<Gfx::Font const>, 8> matched {};
    Vector<NonnullRefPtr<Threading::Thread>> threads;
    for (size_t thread_index = 0; thread_index < matched.size(); ++thread_index) {
        auto thread = Threading::Thread::construct("SystemFallbackFont"sv, [&key, &matched, thread_index]() {
            matched[thread_index] = Gfx::system_fallback_font(key, 12);
            return 0;
        });
        thread->start();
        threads.append(move(thread));
    }
    for (auto& thread : threads)
        (void)thread->join();

    // One key is matched once, so every thread names the same font object, not eight equivalent ones.
    for (auto const& font : matched)
        EXPECT_EQ(font.ptr(), matched[0].ptr());
    EXPECT_EQ(Gfx::system_fallback_font_cache_size(), 1u);
    EXPECT_EQ(Gfx::system_fallback_font(key, 12).ptr(), matched[0].ptr());

    // Another size picks another font from the same typeface, so it does not grow the memo.
    (void)Gfx::system_fallback_font(key, 13);
    EXPECT_EQ(Gfx::system_fallback_font_cache_size(), 1u);

    // A different style is a different question, not another answer to the same one.
    auto bold_key = key;
    bold_key.weight = 700;
    (void)Gfx::system_fallback_font(bold_key, 12);
    EXPECT_EQ(Gfx::system_fallback_font_cache_size(), 2u);
}

// A system fallback font applies the features its request asks for, as the cascade's own fonts do, whether the memo
// already knew its typeface or not.
TEST_CASE(system_fallback_fonts_apply_the_requested_features)
{
    Gfx::clear_system_fallback_font_cache();
    Gfx::SystemFallbackFontKey key {
        .code_point = 'A',
        .base_family = {},
        .weight = 400,
        .width = Gfx::FontWidth::Normal,
        .slope = 0,
        .prefer_color_emoji = false,
    };
    Gfx::ShapeFeatures features { { { 'l', 'i', 'g', 'a' }, 0 }, { { 's', 'm', 'c', 'p' }, 1 } };

    // NB: A machine without a font covering the code point answers null, which applies nothing.
    auto first = Gfx::system_fallback_font(key, 12, features);
    if (!first)
        return;
    EXPECT_EQ(first->features(), features);
    EXPECT_EQ(Gfx::system_fallback_font(key, 12, features)->features(), features);
    EXPECT(Gfx::system_fallback_font(key, 12)->features().is_empty());
}

// A frozen cascade asks the system fallback for its request's features too.
TEST_CASE(frozen_cascade_asks_the_system_fallback_for_the_requested_features)
{
    Gfx::clear_system_fallback_font_cache();
    auto last_resort_font = load_text_font(16);
    Gfx::ShapeFeatures features { { { 'l', 'i', 'g', 'a' }, 0 } };
    auto builder = Gfx::FontCascadeListBuilder::create();
    builder->add(last_resort_font, { { 'a', 'a' } });
    builder->set_last_resort_font(last_resort_font);
    builder->set_system_fallback_request({ .point_size = 12, .weight = 400, .width = Gfx::FontWidth::Normal, .slope = 0, .shape_features = features });
    auto cascade = builder->build();

    // NB: Where no installed font covers the code point, the cascade answers with its last-resort font instead.
    auto const& font = cascade->font_for_code_point('A', {}, Gfx::FontCascadeList::Lookup::Frozen);
    if (&font == last_resort_font.ptr())
        return;
    EXPECT_EQ(font.features(), features);
}

// A frozen cascade answers the same question as the live one, without entering the document.
TEST_CASE(frozen_cascade_matches_the_live_lookup)
{
    auto local_font = load_text_font(24);
    auto fallback_font = load_text_font(16);
    auto builder = Gfx::FontCascadeListBuilder::create();
    builder->add(local_font, { { 'a', 'a' } });
    builder->add(fallback_font);
    builder->set_last_resort_font(fallback_font);

    auto cascade = builder->build();
    for (u32 code_point : { 'a', 'b', 'z' })
        EXPECT_EQ(&cascade->font_for_code_point(code_point, {}, Gfx::FontCascadeList::Lookup::Frozen), &cascade->font_for_code_point(code_point));
}

// https://drafts.csswg.org/css-fonts-4/#font-display-timeline
// A face in its block period renders invisibly and one in its swap period renders with the
// fallback, and the frozen cascade decides that from the period it recorded, not by resolving.
TEST_CASE(frozen_cascade_renders_a_pending_face_without_resolving_it)
{
    auto font = load_text_font(16);
    auto build = [&](u64 face_id, Gfx::PendingFontState state) {
        auto builder = Gfx::FontCascadeListBuilder::create();
        add_pending_face(*builder, { { 'a', 'a' } }, face_id, state);
        builder->add(font);
        builder->set_last_resort_font(font);
        auto cascade = builder->build();
        return cascade;
    };

    // Drop anything an earlier case left waiting, so the count below is only this case's.
    (void)Gfx::request_wanted_pending_faces();

    auto blocking = build(13, Gfx::PendingFontState::Invisible);
    EXPECT(blocking->font_for_code_point('a', {}, Gfx::FontCascadeList::Lookup::Frozen).is_invisible());
    EXPECT(!blocking->font_for_code_point('b', {}, Gfx::FontCascadeList::Lookup::Frozen).is_invisible());

    auto swapping = build(14, Gfx::PendingFontState::Visible);
    EXPECT_EQ(&swapping->font_for_code_point('a', {}, Gfx::FontCascadeList::Lookup::Frozen), font.ptr());

    // Not one of those lookups resolved a face: the periods came from the snapshot.
    EXPECT_EQ(resolves_of(13) + resolves_of(14), 0u);

    // Both faces are waiting for the document to request their loads, which is what starts them.
    EXPECT_EQ(Gfx::request_wanted_pending_faces(), 2u);
    EXPECT_EQ(resolves_of(13) + resolves_of(14), 2u);
}

// A face whose display period has already failed contributes nothing and does not block the
// faces after it.
TEST_CASE(frozen_cascade_leaves_out_a_failed_pending_face)
{
    auto local_font = load_text_font(24);
    auto fallback_font = load_text_font(16);
    auto builder = Gfx::FontCascadeListBuilder::create();
    add_pending_face(*builder, { { 'a', 'a' } }, 15, Gfx::PendingFontState::Failed);
    add_pending_face(*builder, { { 'a', 'a' } }, 16, Gfx::PendingFontState::Visible, [local_font] { return local_font; });
    builder->add(fallback_font);
    builder->set_last_resort_font(fallback_font);
    auto cascade = builder->build();

    EXPECT_EQ(&cascade->font_for_code_point('a', {}, Gfx::FontCascadeList::Lookup::Frozen), local_font.ptr());
}

TEST_CASE(frozen_cascade_compares_pending_selection_snapshots)
{
    auto fallback = load_text_font(16);
    auto resident = load_text_font(24);
    auto build = [&](u64 face_id, Gfx::PendingFontState state, Vector<Gfx::UnicodeRange> ranges, RefPtr<Gfx::Font const> font = {}) {
        auto builder = Gfx::FontCascadeListBuilder::create();
        add_pending_face(*builder, move(ranges), face_id, state, [font] { return font; });
        builder->add(fallback);
        builder->set_last_resort_font(fallback);
        auto cascade = builder->build();
        return cascade;
    };
    auto first = build(17, Gfx::PendingFontState::Visible, { { 'a', 'a' } });
    auto same = build(17, Gfx::PendingFontState::Visible, { { 'a', 'a' } });
    EXPECT(first->equals(*first));
    EXPECT(first->equals(*same));
    EXPECT(!first->equals(*build(18, Gfx::PendingFontState::Visible, { { 'a', 'a' } })));
    EXPECT(!first->equals(*build(17, Gfx::PendingFontState::Invisible, { { 'a', 'a' } })));
    EXPECT(!first->equals(*build(17, Gfx::PendingFontState::Visible, { { 'b', 'b' } })));
    EXPECT(!first->equals(*build(17, Gfx::PendingFontState::Visible, { { 'a', 'a' } }, resident)));

    auto loaded_builder = Gfx::FontCascadeListBuilder::create();
    loaded_builder->add(resident, { { 'a', 'a' } });
    loaded_builder->add(fallback);
    loaded_builder->set_last_resort_font(fallback);
    auto loaded = loaded_builder->build();
    EXPECT(loaded->equals(*build(17, Gfx::PendingFontState::Visible, { { 'a', 'a' } }, resident)));
    EXPECT_EQ(resolves_of(17) + resolves_of(18), 0u);
}

TEST_CASE(frozen_cascade_comparison_distinguishes_resident_faces_during_fallback)
{
    auto fallback = load_text_font(16);
    auto resident = load_text_font(24);
    for (auto state : { Gfx::PendingFontState::Visible, Gfx::PendingFontState::Invisible }) {
        auto build = [&](bool completed) {
            auto builder = Gfx::FontCascadeListBuilder::create();
            add_pending_face(*builder, { { 'a', 'a' } }, 19, state);
            if (completed)
                builder->add(resident, { { 'a', 'a' } });
            else
                add_pending_face(*builder, { { 'a', 'a' } }, 20, Gfx::PendingFontState::Visible, [resident] { return resident; });
            builder->add(fallback);
            builder->set_last_resort_font(fallback);
            auto cascade = builder->build();
            return cascade;
        };
        auto before = build(false);
        auto after = build(true);
        EXPECT(before->equals(*build(false)));
        EXPECT(after->equals(*build(true)));
        EXPECT(!before->equals(*after));
        EXPECT(!after->equals(*before));
        EXPECT_EQ(before->font_for_code_point('a', {}, Gfx::FontCascadeList::Lookup::Frozen).point_size(), fallback->point_size());
        EXPECT_EQ(after->font_for_code_point('a', {}, Gfx::FontCascadeList::Lookup::Frozen).point_size(), resident->point_size());
        EXPECT_EQ(before->font_for_code_point('a', {}, Gfx::FontCascadeList::Lookup::Frozen).is_invisible(), state == Gfx::PendingFontState::Invisible);
        EXPECT_EQ(after->font_for_code_point('a', {}, Gfx::FontCascadeList::Lookup::Frozen).is_invisible(), state == Gfx::PendingFontState::Invisible);
    }
}

TEST_CASE(frozen_cascade_comparison_includes_fallback_fonts)
{
    auto first_font = load_text_font(16);
    auto second_font = load_text_font(24);
    auto first_builder = Gfx::FontCascadeListBuilder::create();
    first_builder->set_last_resort_font(first_font);
    auto first = first_builder->build();
    auto second_builder = Gfx::FontCascadeListBuilder::create();
    second_builder->set_last_resort_font(second_font);
    auto second = second_builder->build();
    EXPECT(!first->equals(*second));

    auto build = [&](NonnullRefPtr<Gfx::Font> font) {
        auto builder = Gfx::FontCascadeListBuilder::create();
        builder->set_last_resort_font(first_font);
        auto fallback = Gfx::FontCascadeListBuilder::create();
        fallback->add(font);
        builder->extend_fallback(*fallback);
        auto cascade = builder->build();
        return cascade;
    };
    EXPECT(!build(first_font)->equals(*build(second_font)));
    EXPECT(build(first_font)->equals(*build(first_font)));
}

TEST_CASE(system_fallback_applies_variations_and_synthesis_on_each_lookup)
{
    Gfx::clear_system_fallback_font_cache();
    auto last_resort = load_text_font(16);
    auto make_cascade = [&](bool allow_style, float angle, float weight) {
        auto builder = Gfx::FontCascadeListBuilder::create();
        builder->add(last_resort, { { 'a', 'a' } });
        builder->set_last_resort_font(last_resort);
        Gfx::FontCascadeListBuilder::SystemFallbackRequest request {
            .point_size = 12,
            .weight = 400,
            .width = Gfx::FontWidth::Normal,
            .slope = 2,
            .shape_features = {},
            .oblique_angle = angle,
            .allows_style_synthesis = allow_style,
        };
        request.variations.set_weight(weight);
        builder->set_system_fallback_request(move(request));
        return builder->build();
    };

    auto oblique = make_cascade(true, -20, 450);
    auto upright = make_cascade(false, -20, 450);
    auto heavier = make_cascade(true, -20, 630);
    EXPECT(!oblique->equals(*upright));
    EXPECT(!oblique->equals(*heavier));

    for (auto lookup : { Gfx::FontCascadeList::Lookup::Frozen, Gfx::FontCascadeList::Lookup::Live }) {
        for (auto code_point : { 0x65e5u, 0x41u }) {
            auto const& font = oblique->font_for_code_point(code_point, {}, lookup);
            if (&font == last_resort.ptr())
                continue;
            EXPECT_EQ(font.variation_settings().get(Gfx::FourCC("wght")).value_or(0), 450.0f);
            EXPECT_EQ(heavier->font_for_code_point(code_point, {}, lookup).variation_settings().get(Gfx::FourCC("wght")).value_or(0), 630.0f);
            EXPECT_EQ(upright->font_for_code_point(code_point, {}, lookup).synthesis().oblique_angle, 0.0f);
            auto const& face = font.typeface();
            if (face.slope() == 0 && !face.has_slope_axis())
                EXPECT_EQ(font.synthesis().oblique_angle, -20.0f);
        }
    }
}
