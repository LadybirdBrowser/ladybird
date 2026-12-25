/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/CharacterTypes.h>
#include <AK/StringBuilder.h>
#include <AK/Utf8View.h>
#include <AK/Vector.h>
#include <LibUnicode/CharacterTypes.h>
#include <LibUnicode/IDNA.h>
#include <LibUnicode/SpoofChecks.h>
#include <LibWebCommon/WebView/HostDisplay.h>

namespace WebView {

static constexpr auto PUNCTUATION_LOOKALIKES = "ʻʼ֊‐’‧゠"sv;
static constexpr auto SLASH_LOOKALIKES = "ソゾノン丶丿乀乁"sv;
static constexpr auto CHINESE_CHARACTERS_LIKE_OTHER_TEXT = "〇一丁七丅丨丶乛亅二亠冖十宀巛工讠"sv;
static constexpr auto DIGIT_LOOKALIKES = "θзҙӡճշउ२ও২৪ਤੜ૨૩૭೩೭ဒვკპ"sv;
// Fewer Thai letters look like Latin letters in the system fonts of these platforms.
#if defined(AK_OS_MACOS) || defined(AK_OS_WINDOWS) || defined(AK_OS_ANDROID)
static constexpr auto THAI_LETTERS_LIKE_LATIN_LETTERS = "บพเแ๐"sv;
#else
static constexpr auto THAI_LETTERS_LIKE_LATIN_LETTERS = "ดทนบปพฟมรลหเแ๐"sv;
#endif

struct Scripts {
    Unicode::Script armenian { Unicode::script_from_string("Armenian"sv).release_value() };
    Unicode::Script bengali { Unicode::script_from_string("Bengali"sv).release_value() };
    Unicode::Script common { Unicode::script_from_string("Common"sv).release_value() };
    Unicode::Script cyrillic { Unicode::script_from_string("Cyrillic"sv).release_value() };
    Unicode::Script devanagari { Unicode::script_from_string("Devanagari"sv).release_value() };
    Unicode::Script ethiopic { Unicode::script_from_string("Ethiopic"sv).release_value() };
    Unicode::Script georgian { Unicode::script_from_string("Georgian"sv).release_value() };
    Unicode::Script greek { Unicode::script_from_string("Greek"sv).release_value() };
    Unicode::Script gujarati { Unicode::script_from_string("Gujarati"sv).release_value() };
    Unicode::Script gurmukhi { Unicode::script_from_string("Gurmukhi"sv).release_value() };
    Unicode::Script han { Unicode::script_from_string("Han"sv).release_value() };
    Unicode::Script hebrew { Unicode::script_from_string("Hebrew"sv).release_value() };
    Unicode::Script hiragana { Unicode::script_from_string("Hiragana"sv).release_value() };
    Unicode::Script inherited { Unicode::script_from_string("Inherited"sv).release_value() };
    Unicode::Script kannada { Unicode::script_from_string("Kannada"sv).release_value() };
    Unicode::Script katakana { Unicode::script_from_string("Katakana"sv).release_value() };
    Unicode::Script latin { Unicode::script_from_string("Latin"sv).release_value() };
    Unicode::Script malayalam { Unicode::script_from_string("Malayalam"sv).release_value() };
    Unicode::Script myanmar { Unicode::script_from_string("Myanmar"sv).release_value() };
    Unicode::Script oriya { Unicode::script_from_string("Oriya"sv).release_value() };
    Unicode::Script tamil { Unicode::script_from_string("Tamil"sv).release_value() };
    Unicode::Script telugu { Unicode::script_from_string("Telugu"sv).release_value() };
    Unicode::Script thai { Unicode::script_from_string("Thai"sv).release_value() };
};

static Scripts const& scripts()
{
    static Scripts const scripts;
    return scripts;
}

struct ScriptWithLatinLookalikes {
    Unicode::Script Scripts::* script;
    StringView lookalike_letters;
    ReadonlySpan<StringView> top_level_domains;
};

static constexpr Array ARMENIAN_TOP_LEVEL_DOMAINS { "am"sv };
static constexpr Array CYRILLIC_TOP_LEVEL_DOMAINS { "bg"sv, "by"sv, "kz"sv, "ru"sv, "su"sv, "ua"sv, "uz"sv };
static constexpr Array ETHIOPIC_TOP_LEVEL_DOMAINS { "er"sv, "et"sv };
static constexpr Array GEORGIAN_TOP_LEVEL_DOMAINS { "ge"sv };
static constexpr Array GREEK_TOP_LEVEL_DOMAINS { "gr"sv };
static constexpr Array HEBREW_TOP_LEVEL_DOMAINS { "il"sv };
static constexpr Array MYANMAR_TOP_LEVEL_DOMAINS { "mm"sv };
static constexpr Array THAI_TOP_LEVEL_DOMAINS { "th"sv };

static constexpr Array SCRIPTS_WITH_LATIN_LOOKALIKES {
    ScriptWithLatinLookalikes { &Scripts::armenian, "ագզէլհյոսւօՙ"sv, ARMENIAN_TOP_LEVEL_DOMAINS },
    ScriptWithLatinLookalikes { &Scripts::bengali, "০৭"sv, {} },
    ScriptWithLatinLookalikes { &Scripts::cyrillic, "агекмопрстухъыьюѕіјһҽӏ"sv, CYRILLIC_TOP_LEVEL_DOMAINS },
    ScriptWithLatinLookalikes { &Scripts::devanagari, "ऽ०ॱ"sv, {} },
    ScriptWithLatinLookalikes { &Scripts::ethiopic, "ሀሠሰስበነተከዐዕዘጠፐꬅ"sv, ETHIOPIC_TOP_LEVEL_DOMAINS },
    ScriptWithLatinLookalikes { &Scripts::georgian, "იოყძხჽჿ"sv, GEORGIAN_TOP_LEVEL_DOMAINS },
    ScriptWithLatinLookalikes { &Scripts::greek, "αικνρυωηοτ"sv, GREEK_TOP_LEVEL_DOMAINS },
    ScriptWithLatinLookalikes { &Scripts::gujarati, "ડટ૦૧"sv, {} },
    ScriptWithLatinLookalikes { &Scripts::gurmukhi, "੦੧"sv, {} },
    ScriptWithLatinLookalikes { &Scripts::hebrew, "דוחיןסװײ׳"sv, HEBREW_TOP_LEVEL_DOMAINS },
    ScriptWithLatinLookalikes { &Scripts::kannada, "ಽ೦೧"sv, {} },
    ScriptWithLatinLookalikes { &Scripts::malayalam, "ടഠധനറ൦"sv, {} },
    ScriptWithLatinLookalikes { &Scripts::myanmar, "ခဂငထပဝ၀၂ၔၜ\u1090\u1091\u1095\u1096\u1097"sv, MYANMAR_TOP_LEVEL_DOMAINS },
    ScriptWithLatinLookalikes { &Scripts::oriya, "ଠ୦୮"sv, {} },
    ScriptWithLatinLookalikes { &Scripts::tamil, "டப௦"sv, {} },
    ScriptWithLatinLookalikes { &Scripts::telugu, "౦౧"sv, {} },
    ScriptWithLatinLookalikes { &Scripts::thai, THAI_LETTERS_LIKE_LATIN_LETTERS, THAI_TOP_LEVEL_DOMAINS },
};

static bool is_kana(u32 code_point)
{
    return Unicode::code_point_has_script_extension(code_point, scripts().hiragana)
        || Unicode::code_point_has_script_extension(code_point, scripts().katakana);
}

static bool is_chinese_or_japanese_text(u32 code_point)
{
    return is_kana(code_point) || Unicode::code_point_has_script_extension(code_point, scripts().han);
}

static bool follows_chinese_or_japanese_text(ReadonlySpan<u32> label, size_t index)
{
    for (auto preceding_index = index; preceding_index-- > 0;) {
        auto code_point = label[preceding_index];
        if (is_chinese_or_japanese_text(code_point))
            return true;
        if (!Unicode::code_point_has_script(code_point, scripts().common) && !Unicode::code_point_has_script(code_point, scripts().inherited))
            return false;
    }
    return false;
}

static bool has_text_in_script(StringView text, Unicode::Script script)
{
    for (auto code_point : Utf8View { text }) {
        if (Unicode::code_point_has_script(code_point, script))
            return true;
    }
    return false;
}

static bool is_inside_text_in_script(ReadonlySpan<u32> label, size_t index, Unicode::Script script)
{
    if (index == 0 || index + 1 == label.size())
        return false;
    for (size_t other_index = 0; other_index < label.size(); ++other_index) {
        if (other_index != index && !Unicode::code_point_has_script_extension(label[other_index], script))
            return false;
    }
    return true;
}

static bool is_mark_on_latin_greek_or_cyrillic_letter(ReadonlySpan<u32> label, size_t mark_index)
{
    for (auto index = mark_index; index-- > 0;) {
        auto code_point = label[index];
        if (Unicode::code_point_has_script(code_point, scripts().inherited))
            continue;
        return Unicode::code_point_has_script(code_point, scripts().latin)
            || Unicode::code_point_has_script(code_point, scripts().greek)
            || Unicode::code_point_has_script(code_point, scripts().cyrillic);
    }
    return false;
}

static bool is_misleading_in_context(ReadonlySpan<u32> label, size_t index, bool label_has_latin_text, StringView top_level_domain)
{
    auto code_point = label[index];
    auto previous = index > 0 ? Optional<u32> { label[index - 1] } : Optional<u32> {};
    auto next = index + 1 < label.size() ? Optional<u32> { label[index + 1] } : Optional<u32> {};

    if (Utf8View { PUNCTUATION_LOOKALIKES }.contains(code_point))
        return true;

#if defined(AK_OS_MACOS)
    // The system font of macOS has a blank glyph for this.
    if (code_point == 0x0620)
        return true;
#endif

    switch (code_point) {
    case U'·':
        return top_level_domain != "cat"sv || previous != U'l' || next != U'l';
    case U'þ':
    case U'ð':
        return label.size() > 1 && !top_level_domain.is_one_of("is"sv, "fo"sv);
    case U'ə':
        return label.size() > 1 && top_level_domain != "az"sv;
    case U'ー':
        return !previous.has_value() || !is_kana(*previous);
    case U'ヽ':
    case U'ヾ':
        return !previous.has_value() || !Unicode::code_point_has_script_extension(*previous, scripts().katakana);
    case U'・': {
        auto is_latin_text = [](Optional<u32> neighbor) {
            return neighbor.has_value() && Unicode::code_point_has_script(*neighbor, scripts().latin);
        };
        return is_latin_text(previous) || is_latin_text(next);
    }
    default:
        break;
    }

    auto is_hiragana_he = code_point >= 0x3078 && code_point <= 0x307A;
    auto is_katakana_he = code_point >= 0x30D8 && code_point <= 0x30DA;
    if (is_hiragana_he && is_inside_text_in_script(label, index, scripts().katakana))
        return true;
    if (is_katakana_he && is_inside_text_in_script(label, index, scripts().hiragana))
        return true;

    auto is_chinese_or_japanese = [](Optional<u32> neighbor) {
        return neighbor.has_value() && is_chinese_or_japanese_text(*neighbor);
    };

    if (Utf8View { SLASH_LOOKALIKES }.contains(code_point) && label.size() > 1
        && !follows_chinese_or_japanese_text(label, index) && !is_chinese_or_japanese(next))
        return true;

    if (label_has_latin_text && Utf8View { CHINESE_CHARACTERS_LIKE_OTHER_TEXT }.contains(code_point)) {
        return (previous.has_value() && !is_chinese_or_japanese(previous))
            || (next.has_value() && !is_chinese_or_japanese(next));
    }

    if (code_point >= 0x0300 && code_point <= 0x0339)
        return previous == U'\u0131' || !is_mark_on_latin_greek_or_cyrillic_letter(label, index);

    return false;
}

static bool is_made_of_digit_lookalikes(ReadonlySpan<u32> label)
{
    auto has_digit_lookalike = false;
    for (auto code_point : label) {
        if (is_ascii_digit(code_point))
            continue;
        if (!Utf8View { DIGIT_LOOKALIKES }.contains(code_point))
            return false;
        has_digit_lookalike = true;
    }
    return has_digit_lookalike;
}

static bool is_written_in_lookalike_letters(ReadonlySpan<u32> label, Unicode::Script script, StringView lookalike_letters)
{
    auto has_letter_of_script = false;
    for (auto code_point : label) {
        if (!Unicode::code_point_has_script(code_point, script))
            continue;
        if (!Utf8View { lookalike_letters }.contains(code_point))
            return false;
        has_letter_of_script = true;
    }
    return has_letter_of_script;
}

using ExpectedScripts = Array<bool, SCRIPTS_WITH_LATIN_LOOKALIKES.size()>;

static ExpectedScripts expected_scripts_for_top_level_domain(StringView top_level_domain, StringView unicode_top_level_domain)
{
    ExpectedScripts expected_scripts {};
    for (size_t i = 0; i < SCRIPTS_WITH_LATIN_LOOKALIKES.size(); ++i) {
        auto const& entry = SCRIPTS_WITH_LATIN_LOOKALIKES[i];
        expected_scripts[i] = entry.top_level_domains.contains_slow(top_level_domain)
            || has_text_in_script(unicode_top_level_domain, scripts().*entry.script);
    }
    return expected_scripts;
}

static bool is_safe_to_display(StringView label, StringView top_level_domain, ExpectedScripts const& expected_scripts)
{
    if (!Unicode::passes_identifier_spoof_checks(label))
        return false;

    Vector<u32, 64> code_points;
    for (auto code_point : Utf8View { label })
        code_points.append(code_point);

    auto label_has_latin_text = has_text_in_script(label, scripts().latin);
    for (size_t index = 0; index < code_points.size(); ++index) {
        if (is_misleading_in_context(code_points, index, label_has_latin_text, top_level_domain))
            return false;
    }

    if (is_made_of_digit_lookalikes(code_points))
        return false;

    for (size_t i = 0; i < SCRIPTS_WITH_LATIN_LOOKALIKES.size(); ++i) {
        auto const& entry = SCRIPTS_WITH_LATIN_LOOKALIKES[i];
        if (!expected_scripts[i] && is_written_in_lookalike_letters(code_points, scripts().*entry.script, entry.lookalike_letters))
            return false;
    }

    return true;
}

String host_for_display(URL::Host const& host)
{
    auto domain = host.serialize();
    if (!host.is_domain() || !domain.contains("xn--"sv))
        return domain;

    auto unicode_domain = Unicode::IDNA::domain_to_unicode(domain);
    auto labels = domain.bytes_as_string_view().split_view('.', SplitBehavior::KeepEmpty);
    auto unicode_labels = unicode_domain.bytes_as_string_view().split_view('.', SplitBehavior::KeepEmpty);
    if (labels.size() != unicode_labels.size())
        return domain;

    auto label_count = labels.last().is_empty() ? labels.size() - 1 : labels.size();
    StringView top_level_domain;
    StringView unicode_top_level_domain;
    if (label_count > 1) {
        top_level_domain = labels[label_count - 1];
        unicode_top_level_domain = unicode_labels[label_count - 1];
    }
    auto expected_scripts = expected_scripts_for_top_level_domain(top_level_domain, unicode_top_level_domain);

    StringBuilder builder;
    for (size_t i = 0; i < labels.size(); ++i) {
        if (i > 0)
            builder.append('.');

        auto shows_unicode = labels[i] != unicode_labels[i]
            && is_safe_to_display(unicode_labels[i], top_level_domain, expected_scripts);
        builder.append(shows_unicode ? unicode_labels[i] : labels[i]);
    }
    return MUST(builder.to_string());
}

}
