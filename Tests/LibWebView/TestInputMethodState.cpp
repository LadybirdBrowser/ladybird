/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/LexicalPath.h>
#include <AK/String.h>
#include <AK/Utf16String.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>
#include <stdlib.h>

// WebContent pushes fresh IME state (caret, cursoranchor positions, surrounding text) to the UI on every editing step,
// and platform IMEs compose against the UI-side copy of that state. The UI view must be notified of every push (not
// just the first) so it can invalidate whatever the platform IME has cached: The Qt port answers inputMethodQuery()
// from input_method_state(). And without an updateMicroFocus() nudge per push, the macOS IME composes against the stale
// 1st-keystroke state and drops everything after the first committed character. See #9712: on_input_method_state_change
// must fire for each state push, after the new state is already readable through input_method_state().

TEST_CASE(input_method_state)
{
    Test::HeadlessTestEnvironment environment { "TestInputMethodState"sv };

    auto app = TRY_OR_FAIL(environment.create_application());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });

    size_t loads_finished = 0;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };

    // Wait out the initial about:blank load; navigating before it completes would drop the navigation.
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 1; });

    view->load_html("<!DOCTYPE html><input>"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 2; });

    // Runs synchronously inside WebContent's handler, so it is ordered before the commits below.
    view->run_javascript("document.querySelector('input').focus()"_string);

    WebView::ViewImplementation::InputMethodState observed_state;
    view->on_input_method_state_change = [&]() {
        // The new state must already be stored when the notification fires: The notified view re-queries the state from
        // inside the callback. Qt's updateMicroFocus() makes the platform IME call inputMethodQuery(), which answers
        // from input_method_state().
        observed_state = view->input_method_state();
    };

    // NB: Focus changes push state from a deferred task as well, so the number of pushes per step is not fixed. Each
    //     step waits for a notification that carries the state it expects.
    auto wait_for_state = [&](auto predicate) {
        Core::EventLoop::current().spin_until([&]() { return predicate(observed_state); });
    };

    // Each committed character round-trips through WebContent, which pushes a fresh input-method state.
    view->commit_text_from_input_method("あ"_utf16);
    wait_for_state([&](auto const& state) { return state.is_enabled && state.cursor_position == 1 && state.text_before_cursor == "あ"_utf16 && state.text_after_cursor.is_empty(); });
    VERIFY(observed_state.is_enabled);
    VERIFY(observed_state.cursor_position == 1);
    VERIFY(observed_state.text_before_cursor == "あ"_utf16);
    VERIFY(observed_state.text_after_cursor.is_empty());

    // Composing past the first character depends on the UI being notified for the SECOND push as well (#9712).
    view->commit_text_from_input_method("い"_utf16);
    wait_for_state([&](auto const& state) { return state.cursor_position == 2 && state.text_before_cursor == "あい"_utf16; });
    VERIFY(observed_state.cursor_position == 2);
    VERIFY(observed_state.text_before_cursor == "あい"_utf16);

    auto check_marked_text = [&](Utf16String const& text) {
        auto baseline = observed_state;
        view->set_marked_text_from_input_method(text);
        wait_for_state([&](auto const& state) { return state.is_enabled && state.caret_rect.has_value() && state.caret_rect != baseline.caret_rect; });
        EXPECT_EQ(observed_state.cursor_position, baseline.cursor_position);
        EXPECT_EQ(observed_state.anchor_position, baseline.anchor_position);
        EXPECT(observed_state.text_before_cursor == baseline.text_before_cursor);
        EXPECT(observed_state.text_after_cursor == baseline.text_after_cursor);
    };

    view->run_javascript("let field = document.querySelector('input')"_string);
    auto start_composition = [&](StringView value = "abcd"sv, int caret = 2, Utf16String const& mark = "ni"_utf16) {
        view->run_javascript(MUST(String::formatted(R"(
            {{
                const editor = document.activeElement;
                const value = "{}", caret = {};
                if (editor.isContentEditable) {{
                    editor.textContent = value;
                    getSelection().collapse(editor.firstChild, caret);
                }} else {{
                    editor.removeAttribute("maxlength");
                    editor.value = value;
                    editor.setSelectionRange(caret, caret);
                }}
                editor.inputMode = "text";
                editor.addEventListener("compositionend", () => editor.inputMode = "search", {{ once: true }});
            }}
        )",
            value, caret)));
        auto expected = Utf16String::from_utf8(value);
        wait_for_state([&](auto const& state) {
            return state.input_mode == Web::HTML::InputMode::Text && state.caret_rect.has_value()
                && state.text_before_cursor == expected.substring_view(0, caret) && state.text_after_cursor == expected.substring_view(caret);
        });
        check_marked_text(mark);
    };
    start_composition();
    view->unmark_text_from_input_method();
    wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Search; });
    EXPECT_EQ(observed_state.cursor_position, 4);
    EXPECT_EQ(observed_state.anchor_position, 4);
    EXPECT(observed_state.text_before_cursor == "abni"_utf16);
    EXPECT(observed_state.text_after_cursor == "cd"_utf16);

    auto commit_correction = [&](i32 start = -1, i32 length = 2) {
        view->commit_text_from_input_method("?"_utf16, start, length);
        wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Search; });
        EXPECT_EQ(observed_state.anchor_position, observed_state.cursor_position);
    };
    auto check_rewrites = [&] {
        auto check = [&](StringView rewrite, Utf16View expected, StringView initial = {}) {
            view->run_javascript(MUST(String::formatted(R"(
                {{
                    const e = document.activeElement, host = e.isContentEditable, values = [];
                    const read = () => host ? e.firstChild.data : e.value;
                    const write = text => {{
                        const value = text.replace("|", ""), caret = text.includes("|") ? text.indexOf("|") : value.length;
                        if (host) {{
                            e.firstChild.data = value;
                            getSelection().collapse(e.firstChild, caret);
                        }} else {{
                            e.value = value;
                            if (value !== text) e.setSelectionRange(caret, caret);
                        }}
                    }};
                    write("{}");
                    e.inputMode = "text";
                    const update = () => {{
                        const s = read();
                        write({});
                        values.push(read());
                    }};
                    e.addEventListener("input", update);
                    e.addEventListener("compositionend", () => {{
                        e.removeEventListener("input", update);
                        write(values.join("/"));
                        e.inputMode = "search";
                    }}, {{ once: true }});
                }}
            )",
                initial, rewrite)));
            wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Text; });
            view->set_marked_text_from_input_method("n"_utf16);
            view->set_marked_text_from_input_method("ni"_utf16);
            view->commit_text_from_input_method("ni"_utf16);
            wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Search; });
            EXPECT_EQ(observed_state.text_before_cursor, expected);
        };
        check("s.toUpperCase()"sv, u"N/NI/NI"sv);
        check("s"sv, u"n/ni/ni"sv);
        check("s.startsWith('(') ? s : '(' + s"sv, u"(n/(ni/(ni"sv);
        check("s + '-'"sv, u"n-/ni-/ni-"sv);
        check("s.replace('ni', 'n-i')"sv, u"n/n-i/n-i"sv);
        check("s.replace('-', '').toUpperCase() + '|-'"sv, u"N-/NI-/NI-"sv);
        check("'(' + s.replace(/[()]/g, '').toUpperCase() + '|)'"sv, u"(N)/(NI)/(NI)"sv);
        check("values.length ? s : ''"sv, u"/ni/ni"sv);
        check("s.startsWith('(') ? s : '(' + s"sv, u"(An/(Ani/(Ani"sv, "A"sv);
        check("s.toUpperCase()"sv, u"ABN/ABNI/ABNI"sv, "ab"sv);
        check("s.replace(/^12n$/, '(12')"sv, u"(12/(12ni/(12ni"sv, "12"sv);
    };
    check_rewrites();

    auto check_replacement = [&](i32 start, i32 length, Utf16View before, Utf16View after) {
        start_composition();
        commit_correction(start, length);
        EXPECT_EQ(observed_state.cursor_position, static_cast<i32>(before.length_in_code_units()));
        EXPECT(observed_state.text_before_cursor == before);
        EXPECT(observed_state.text_after_cursor == after);
    };
    auto check_replacements_with_edits = [&](Utf16View before_preedit, Utf16View after_preedit) {
        auto check = [&](i32 start, i32 length, StringView edit, Utf16View expected) {
            start_composition();
            view->run_javascript(MUST(String::formatted(R"(
                {{
                    const e = document.activeElement;
                    const replace = (start, end, text) => {{
                        if (e.isContentEditable) e.firstChild.replaceData(start, end - start, text);
                        else e.setRangeText(text, start, end, "preserve");
                    }};
                    e.addEventListener("beforeinput", () => replace({}), {{ once: true }});
                }}
            )",
                edit)));
            commit_correction(start, length);
            EXPECT_EQ(Utf16String::formatted("{}{}", observed_state.text_before_cursor, observed_state.text_after_cursor), expected);
        };
        check(-1, 1, "0, 0, 'X'"sv, u"Xa?nicd"sv);
        check(-1, 1, "1, 2, 'X'"sv, before_preedit);
        check(-1, 1, "6, 6, 'X'"sv, u"a?nicdX"sv);
        check(0, 1, "0, 0, 'X'"sv, u"Xabni?d"sv);
        check(0, 1, "4, 5, 'X'"sv, after_preedit);
        check(0, 1, "6, 6, 'X'"sv, u"abni?dX"sv);
        check(-1, 2, "0, 0, 'X'"sv, u"Xa?d"sv);
        check(-1, 2, "3, 3, 'X'"sv, u"a?d"sv);
        check(-1, 2, "6, 6, 'X'"sv, u"a?dX"sv);
    };
    check_replacement(-1, 1, u"a?"sv, u"nicd"sv);
    check_replacement(0, 1, u"abni?"sv, u"d"sv);
    check_replacement(1, 1, u"abnic?"sv, u""sv);
    check_replacement(2, 1, u"ab?"sv, u"cd"sv);
    check_replacement(-1, 2, u"a?"sv, u"d"sv);
    check_replacements_with_edits(u"a?nicd"sv, u"abni?d"sv);

    auto check_selection_replacements = [&] {
        auto check = [&](int anchor, int cursor, int reported_anchor, int reported_cursor, int start, int length, Utf16View before, Utf16View after) {
            start_composition("abcdef"sv, 3, "XY"_utf16);
            view->run_javascript(MUST(String::formatted(R"(
                {{
                    const editor = document.activeElement;
                    const anchor = {}, cursor = {};
                    if (editor.isContentEditable)
                        getSelection().setBaseAndExtent(editor.firstChild, anchor, editor.firstChild, cursor);
                    else
                        editor.setSelectionRange(Math.min(anchor, cursor), Math.max(anchor, cursor), anchor > cursor ? "backward" : "forward");
                    editor.inputMode = "numeric";
                }}
            )",
                anchor, cursor)));
            wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Numeric; });
            EXPECT_EQ(observed_state.cursor_position, reported_cursor);
            EXPECT_EQ(observed_state.anchor_position, reported_anchor);
            EXPECT(observed_state.text_before_cursor == u"abcdef"sv.substring_view(0, reported_cursor));
            EXPECT(observed_state.text_after_cursor == u"abcdef"sv.substring_view(reported_cursor));
            commit_correction(start, length);
            EXPECT_EQ(observed_state.text_before_cursor, before);
            EXPECT_EQ(observed_state.text_after_cursor, after);
        };
        check(1, 2, 1, 2, 1, 1, u"abcXY?"sv, u"ef"sv);
        check(1, 2, 1, 2, 1, 0, u"abcXY?"sv, u"def"sv);
        check(3, 4, 3, 3, 0, 1, u"abcXY?"sv, u"ef"sv);
        check(6, 7, 4, 5, -3, 1, u"ab?"sv, u"XYdef"sv);
        check(1, 6, 1, 4, -2, 2, u"ab?"sv, u"ef"sv);
        check(6, 1, 4, 1, 1, 2, u"ab?"sv, u"ef"sv);
    };
    check_selection_replacements();

    start_composition();
    view->run_javascript("field.addEventListener('beforeinput', () => field.maxLength = 2, { once: true })"_string);
    commit_correction();
    EXPECT_EQ(observed_state.cursor_position, 4);
    EXPECT_EQ(observed_state.text_before_cursor, "abni"_utf16);
    EXPECT_EQ(observed_state.text_after_cursor, "cd"_utf16);
    view->run_javascript("field.removeAttribute('maxlength')"_string);
    view->commit_text_from_input_method("!"_utf16);
    view->run_javascript("field.inputMode = 'numeric'"_string);
    wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Numeric; });
    EXPECT_EQ(observed_state.text_before_cursor, "abni!"_utf16);
    EXPECT_EQ(observed_state.text_after_cursor, "cd"_utf16);

    start_composition();
    view->commit_text_from_input_method("?"_utf16, -1, 2);
    view->set_marked_text_from_input_method("ni"_utf16);
    view->run_javascript("field.inputMode = 'numeric'"_string);
    wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Numeric; });
    EXPECT_EQ(observed_state.text_before_cursor, "a?"_utf16);
    EXPECT_EQ(observed_state.text_after_cursor, "d"_utf16);
    view->run_javascript("field.addEventListener('compositionend', () => field.inputMode = 'tel', { once: true })"_string);
    view->unmark_text_from_input_method();
    wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Telephone; });
    EXPECT_EQ(observed_state.text_before_cursor, "a?ni"_utf16);

    start_composition();
    view->run_javascript("field.addEventListener('compositionupdate', () => field.setSelectionRange(0, 0), { once: true })"_string);
    commit_correction();
    EXPECT_EQ(observed_state.text_before_cursor, "?"_utf16);
    EXPECT_EQ(observed_state.text_after_cursor, "abnicd"_utf16);

    start_composition();
    view->run_javascript("field.addEventListener('compositionupdate', () => field.maxLength = 2, { once: true })"_string);
    view->set_marked_text_from_input_method("nih"_utf16);
    view->set_marked_text_from_input_method({});
    wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Search; });
    EXPECT(observed_state.text_before_cursor == "ab"_utf16);
    EXPECT(observed_state.text_after_cursor == "cd"_utf16);

    start_composition();
    view->run_javascript("field.setSelectionRange(0, 4); field.inputMode = 'numeric'"_string);
    wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Numeric; });
    EXPECT_EQ(observed_state.cursor_position, 2);
    EXPECT_EQ(observed_state.anchor_position, 0);
    EXPECT(observed_state.text_before_cursor == "ab"_utf16);
    EXPECT(observed_state.text_after_cursor == "cd"_utf16);
    view->run_javascript("field.setSelectionRange(1, 5, 'backward'); field.inputMode = 'tel'"_string);
    wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Telephone; });
    EXPECT_EQ(observed_state.cursor_position, 1);
    EXPECT_EQ(observed_state.anchor_position, 3);
    EXPECT(observed_state.text_before_cursor == "a"_utf16);
    EXPECT(observed_state.text_after_cursor == "bcd"_utf16);
    view->unmark_text_from_input_method();
    wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Search; });

    view->run_javascript(R"(
        field.value = "a";
        field.maxLength = 3;
        field.setSelectionRange(1, 1);
        field.addEventListener("compositionend", () => field.inputMode = "numeric", { once: true });
    )"_string);
    view->set_marked_text_from_input_method("nihao"_utf16);
    view->commit_text_from_input_method("你"_utf16);
    wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Numeric; });
    EXPECT(observed_state.text_before_cursor == "a你"_utf16);
    view->run_javascript("field.removeAttribute('maxlength'); field.inputMode = 'text'"_string);

    for (int caret : { 2, 3 }) {
        start_composition();
        view->run_javascript(MUST(String::formatted("field.setSelectionRange({0}, {0})", caret)));
        view->set_marked_text_from_input_method({});
        wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Search; });
        EXPECT_EQ(observed_state.cursor_position, 2);
        EXPECT_EQ(observed_state.text_before_cursor, "ab"_utf16);
        EXPECT_EQ(observed_state.text_after_cursor, "cd"_utf16);
    }

    auto check_line_break_in_preedit = [&](Utf16String const& preedit) {
        view->run_javascript(R"(
            field.value = "abcd";
            field.setSelectionRange(2, 2);
            field.inputMode = "text";
            field.addEventListener("compositionupdate", () => setTimeout(() => field.inputMode = "numeric"), { once: true });
            field.addEventListener("compositionend", () => field.inputMode = "search", { once: true });
        )"_string);
        view->set_marked_text_from_input_method(preedit);
        wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Numeric; });
        EXPECT_EQ(observed_state.cursor_position, 2);
        EXPECT_EQ(observed_state.text_before_cursor, "ab"_utf16);
        EXPECT_EQ(observed_state.text_after_cursor, "cd"_utf16);
        view->commit_text_from_input_method("x"_utf16);
        wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Search; });
        EXPECT_EQ(observed_state.text_before_cursor, "abx"_utf16);
        EXPECT_EQ(observed_state.text_after_cursor, "cd"_utf16);
    };
    check_line_break_in_preedit("\n"_utf16);
    check_line_break_in_preedit("n\ni"_utf16);

    // A preedit between the halves of a surrogate pair, at each edge of the surrounding text.
    auto check_window_edge = [&](StringView value, int caret, StringView selection, i32 cursor, size_t length_before, size_t length_after) {
        view->run_javascript(MUST(String::formatted(R"(
            field.value = {};
            field.setSelectionRange({}, {});
            field.inputMode = "text";
            field.addEventListener("input", () => {{
                field.setSelectionRange({});
                field.inputMode = "numeric";
            }}, {{ once: true }});
            field.addEventListener("compositionend", () => field.inputMode = "search", {{ once: true }});
        )",
            value, caret, caret, selection)));
        view->set_marked_text_from_input_method("a"_utf16);
        wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Numeric; });
        EXPECT_EQ(observed_state.cursor_position, cursor);
        EXPECT_EQ(observed_state.text_before_cursor, Utf16String::repeated('x', length_before));
        EXPECT_EQ(observed_state.text_after_cursor, Utf16String::repeated('x', length_after));
        view->unmark_text_from_input_method();
        wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Search; });
    };
    check_window_edge("String.fromCodePoint(0x1f600) + 'x'.repeat(1500)"sv, 1, "0, 1026"sv, 1025, 1023, 477);
    check_window_edge("'x'.repeat(1023) + String.fromCodePoint(0x1f600) + 'x'"sv, 1024, "0, 3, 'backward'"sv, 0, 0, 1023);

    auto check_redirected_composition = [&] {
        view->set_marked_text_from_input_method("ni"_utf16);
        view->set_marked_text_from_input_method("hao"_utf16);
        view->unmark_text_from_input_method();
        wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Telephone; });
        EXPECT(observed_state.text_before_cursor == "nihao"_utf16);
        EXPECT_EQ(observed_state.cursor_position, 5);
    };
    view->run_javascript(R"(
        const other = document.body.appendChild(document.createElement("input"));
        other.value = "ni";
        field.addEventListener("input", () => {
            other.focus();
            other.setSelectionRange(2, 2);
        }, { once: true });
        other.addEventListener("compositionend", () => other.inputMode = "tel", { once: true });
    )"_string);
    check_redirected_composition();
    view->run_javascript("field.focus()"_string);
    start_composition();
    view->run_javascript(R"(
        field.addEventListener("beforeinput", () => other.focus(), { once: true });
        other.addEventListener("compositionend", () => {
            field.focus();
            field.inputMode = "search";
        }, { once: true });
    )"_string);
    commit_correction();
    EXPECT_EQ(observed_state.text_before_cursor, "abni"_utf16);
    EXPECT_EQ(observed_state.text_after_cursor, "cd"_utf16);

    start_composition();
    view->run_javascript(R"(
        const editor = document.createElement("div");
        editor.contentEditable = true;
        editor.textContent = "xyz";
        document.body.append(editor);
        field.addEventListener("beforeinput", () => {
            editor.focus();
            getSelection().collapse(editor.firstChild, 1);
        }, { once: true });
        editor.addEventListener("compositionend", () => editor.inputMode = "search", { once: true });
    )"_string);
    commit_correction();
    EXPECT_EQ(observed_state.text_before_cursor, "x"_utf16);
    EXPECT_EQ(observed_state.text_after_cursor, "yz"_utf16);
    view->run_javascript("editor.remove(); field.focus(); field.inputMode = 'tel'"_string);
    wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Telephone; });
    EXPECT_EQ(observed_state.anchor_position, 4);
    EXPECT_EQ(observed_state.text_before_cursor, "abni"_utf16);
    EXPECT_EQ(observed_state.text_after_cursor, "cd"_utf16);

    view->run_javascript("field.value = String.fromCodePoint(0x1f600) + 'x'.repeat(2046) + String.fromCodePoint(0x1f600); field.setSelectionRange(1025, 1025)"_string);
    view->unmark_text_from_input_method();
    wait_for_state([](auto const& state) { return state.cursor_position == 1025 && state.anchor_position == 1025; });
    EXPECT_EQ(observed_state.text_before_cursor.length_in_code_units(), 1023u);
    EXPECT_EQ(observed_state.text_after_cursor.length_in_code_units(), 1023u);

    auto replace_emoji_at_split_caret = [&] {
        wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Numeric; });
        EXPECT_EQ(observed_state.cursor_position, 1);
        EXPECT_EQ(observed_state.anchor_position, 1);
        auto cursor = static_cast<i32>(observed_state.text_before_cursor.length_in_code_units());
        EXPECT_EQ(cursor, 1);
        EXPECT_EQ(observed_state.text_after_cursor.length_in_code_units(), 2u);
        view->commit_text_from_input_method("a"_utf16, -cursor, 2);
        wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Numeric && state.text_before_cursor.ends_with(u'a'); });
        EXPECT(observed_state.text_before_cursor == "a"_utf16);
        EXPECT(observed_state.text_after_cursor == "x"_utf16);
        EXPECT_EQ(observed_state.cursor_position, 1);
        EXPECT_EQ(observed_state.anchor_position, 1);
    };
    view->run_javascript("field.value = String.fromCodePoint(0x1f600) + 'x'; field.setSelectionRange(1, 1); field.inputMode = 'numeric'"_string);
    replace_emoji_at_split_caret();

    // The disabled transition must be pushed and notified too, so the platform IME is turned off for the view.
    view->run_javascript("document.querySelector('input').blur()"_string);
    view->commit_text_from_input_method("x"_utf16);
    wait_for_state([&](auto const& state) { return !state.is_enabled && state.text_before_cursor.is_empty(); });
    VERIFY(!observed_state.is_enabled);
    VERIFY(observed_state.text_before_cursor.is_empty());

    // Editing hosts must report IME state too: The Qt UI refuses to start composition at all when ImEnabled is false —
    // which drops input from dead keys and IMEs into contenteditable editors entirely (#11182). The state values are
    // derived from the DOM selection; the surrounding text is the content of the Text node holding the selection focus.
    view->load_html("<!DOCTYPE html><div contenteditable>abc</div>"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 3; });

    view->run_javascript("document.querySelector('div').focus(); getSelection().collapse(document.querySelector('div').firstChild, 2)"_string);

    // Unmarking with no composition in progress leaves the page alone, but still pushes fresh IME state.
    view->unmark_text_from_input_method();
    wait_for_state([&](auto const& state) { return state.is_enabled && state.cursor_position == 2 && state.anchor_position == 2 && state.text_before_cursor == "ab"_utf16 && state.text_after_cursor == "c"_utf16; });
    VERIFY(observed_state.is_enabled);
    VERIFY(observed_state.cursor_position == 2);
    VERIFY(observed_state.anchor_position == 2);
    VERIFY(observed_state.text_before_cursor == "ab"_utf16);
    VERIFY(observed_state.text_after_cursor == "c"_utf16);

    check_marked_text("ni"_utf16);

    // Committing composes into the editing host; the pushed state reflects the mutated Text node.
    view->commit_text_from_input_method("ü"_utf16);
    wait_for_state([&](auto const& state) { return state.is_enabled && state.cursor_position == 3 && state.text_before_cursor == "abü"_utf16 && state.text_after_cursor == "c"_utf16; });
    VERIFY(observed_state.is_enabled);
    VERIFY(observed_state.cursor_position == 3);
    VERIFY(observed_state.text_before_cursor == "abü"_utf16);
    VERIFY(observed_state.text_after_cursor == "c"_utf16);

    // A range selection within one Text node reports the focus as the cursor and the anchor separately.
    view->run_javascript("getSelection().setBaseAndExtent(document.querySelector('div').firstChild, 1, document.querySelector('div').firstChild, 3)"_string);
    view->unmark_text_from_input_method();
    wait_for_state([&](auto const& state) { return state.cursor_position == 3 && state.anchor_position == 1 && state.text_before_cursor == "abü"_utf16 && state.text_after_cursor == "c"_utf16; });
    VERIFY(observed_state.cursor_position == 3);
    VERIFY(observed_state.anchor_position == 1);
    VERIFY(observed_state.text_before_cursor == "abü"_utf16);
    VERIFY(observed_state.text_after_cursor == "c"_utf16);

    check_rewrites();
    check_replacement(-1, 1, u"a?"sv, u"nicd"sv);
    check_replacement(0, 1, u"abni?"sv, u"d"sv);
    check_replacement(-1, 2, u"a?"sv, u"d"sv);
    // Replacing the data of a Text node collapses a range over it, so the replacement goes ahead of the new text.
    check_replacements_with_edits(u"a?Xnicd"sv, u"abni?Xd"sv);

    check_selection_replacements();

    view->run_javascript(R"(
        let text = document.querySelector('div').firstChild;
        text.data = String.fromCodePoint(0x1f600) + 'x';
        getSelection().collapse(text, 1);
        text.parentElement.inputMode = 'numeric';
    )"_string);
    replace_emoji_at_split_caret();

    // A selection whose anchor lies in a different node is reported as collapsed at the cursor.
    view->load_html("<!DOCTYPE html><div contenteditable><b>xy</b>zw</div>"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 4; });
    view->run_javascript("document.querySelector('div').focus(); getSelection().setBaseAndExtent(document.querySelector('b').firstChild, 1, document.querySelector('div').lastChild, 1)"_string);
    view->unmark_text_from_input_method();
    wait_for_state([&](auto const& state) { return state.is_enabled && state.cursor_position == 1 && state.anchor_position == 1 && state.text_before_cursor == "z"_utf16 && state.text_after_cursor == "w"_utf16; });
    VERIFY(observed_state.is_enabled);
    VERIFY(observed_state.cursor_position == 1);
    VERIFY(observed_state.anchor_position == 1);
    VERIFY(observed_state.text_before_cursor == "z"_utf16);
    VERIFY(observed_state.text_after_cursor == "w"_utf16);

    // An empty editing host is still IME-enabled, with no surrounding text to draw context from.
    view->load_html("<!DOCTYPE html><div contenteditable></div>"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 5; });
    view->run_javascript("document.querySelector('div').focus()"_string);
    view->unmark_text_from_input_method();
    wait_for_state([&](auto const& state) { return state.is_enabled && state.cursor_position == 0 && state.anchor_position == 0 && state.text_before_cursor.is_empty() && state.text_after_cursor.is_empty(); });
    VERIFY(observed_state.is_enabled);
    VERIFY(observed_state.cursor_position == 0);
    VERIFY(observed_state.anchor_position == 0);
    VERIFY(observed_state.text_before_cursor.is_empty());
    VERIFY(observed_state.text_after_cursor.is_empty());

    check_marked_text("ni hao"_utf16);

    view->commit_text_from_input_method("あ"_utf16);
    wait_for_state([&](auto const& state) { return state.is_enabled && state.cursor_position == 1 && state.text_before_cursor == "あ"_utf16; });
    VERIFY(observed_state.is_enabled);
    VERIFY(observed_state.cursor_position == 1);
    VERIFY(observed_state.text_before_cursor == "あ"_utf16);

    view->run_javascript("let host = document.querySelector('div'); host.replaceChildren(); getSelection().collapse(host, 0)"_string);
    view->unmark_text_from_input_method();
    wait_for_state([](auto const& state) {
        return state.is_enabled && state.cursor_position == 0 && state.anchor_position == 0
            && state.text_before_cursor.is_empty() && state.text_after_cursor.is_empty();
    });
    check_marked_text("ni"_utf16);
    view->run_javascript("host.append(new Text('ni')); getSelection().collapse(host.lastChild, 2); host.inputMode = 'search'"_string);
    wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Search; });
    EXPECT_EQ(observed_state.cursor_position, 2);
    EXPECT_EQ(observed_state.anchor_position, 2);
    EXPECT(observed_state.text_before_cursor == "ni"_utf16);
    EXPECT(observed_state.text_after_cursor.is_empty());
    view->unmark_text_from_input_method();

    view->run_javascript(R"(
        host.innerHTML = "ab<b>ni</b>";
        getSelection().collapse(host.firstChild, 2);
        host.addEventListener("input", () => getSelection().collapse(host.lastChild.firstChild, 2), { once: true });
        host.addEventListener("compositionend", () => host.inputMode = "tel", { once: true });
    )"_string);
    check_redirected_composition();

    auto check_removed_preedit = [&](String const& replace_child) {
        view->run_javascript("host.replaceChildren(); getSelection().collapse(host, 0); host.inputMode = 'text'"_string);
        wait_for_state([](auto const& state) {
            return state.input_mode == Web::HTML::InputMode::Text && state.caret_rect.has_value()
                && state.text_before_cursor.is_empty() && state.text_after_cursor.is_empty();
        });
        check_marked_text("ni"_utf16);
        view->run_javascript(replace_child);
        view->run_javascript(R"(
            getSelection().collapse(host.firstChild, 2);
            host.inputMode = "search";
            host.addEventListener("compositionend", () => host.inputMode = "numeric", { once: true });
        )"_string);
        wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Search; });
        EXPECT_EQ(observed_state.cursor_position, 2);
        EXPECT_EQ(observed_state.anchor_position, 2);
        EXPECT(observed_state.text_before_cursor == "ni"_utf16);
        view->set_marked_text_from_input_method("hao"_utf16);
        view->unmark_text_from_input_method();
        wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Numeric; });
        EXPECT_EQ(observed_state.cursor_position, 5);
        EXPECT(observed_state.text_before_cursor == "nihao"_utf16);
    };
    check_removed_preedit("host.replaceChildren(new Text('ni'))"_string);
    check_removed_preedit("host.replaceChildren(host.firstChild)"_string);

    start_composition();
    view->run_javascript("host.addEventListener('beforeinput', () => getSelection().collapse(host.firstChild, 0), { once: true })"_string);
    commit_correction();
    EXPECT_EQ(observed_state.text_before_cursor, "?"_utf16);
    EXPECT_EQ(observed_state.text_after_cursor, "abnicd"_utf16);

    start_composition();
    view->run_javascript("host.addEventListener('beforeinput', () => host.firstChild.appendData('!'), { once: true })"_string);
    commit_correction();
    EXPECT_EQ(observed_state.text_before_cursor, "a?"_utf16);
    EXPECT_EQ(observed_state.text_after_cursor, "d!"_utf16);

    auto check_target_range = [&](i32 start, i32 length, Utf16View expected) {
        start_composition();
        view->run_javascript(R"(
            host.addEventListener("beforeinput", event => {
                const range = event.getTargetRanges()[0];
                host.title = `${range.startOffset},${range.endOffset}`;
            }, { once: true });
        )"_string);
        commit_correction(start, length);
        view->run_javascript("host.textContent = host.title; getSelection().collapse(host.firstChild, 3); host.inputMode = 'tel'"_string);
        wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Telephone; });
        EXPECT_EQ(observed_state.text_before_cursor, expected);
    };
    check_target_range(-1, 1, u"1,2"sv);
    check_target_range(0, 1, u"4,5"sv);
    check_target_range(-1, 2, u"1,5"sv);

    auto check_host_commit = [&](Utf16String const& preedit, String const& setup, Utf16View expected) {
        view->run_javascript(setup);
        view->run_javascript(R"(
            host.inputMode = "text";
            host.addEventListener("compositionend", () => {
                host.textContent = host.innerText;
                getSelection().collapse(host.firstChild, host.textContent.length);
                host.inputMode = "search";
            }, { once: true });
        )"_string);
        wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Text; });
        view->set_marked_text_from_input_method(preedit);
        view->commit_text_from_input_method("你"_utf16);
        wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Search; });
        EXPECT_EQ(observed_state.text_before_cursor, expected);
    };
    auto empty_host = "host.replaceChildren(); getSelection().collapse(host, 0)"_string;
    check_host_commit("ni "_utf16, empty_host, u"你"sv);
    check_host_commit("ni\nhao"_utf16, empty_host, u"你"sv);
    check_host_commit("ni\nhao"_utf16, "host.textContent = 'abcd'; getSelection().collapse(host.firstChild, 2)"_string, u"ab你cd"sv);

    check_host_commit("x\ny"_utf16, R"(
        host.replaceChildren();
        getSelection().collapse(host, 0);
        host.addEventListener("input", () => document.body.append(document.createElement("aside")), { once: true });
    )"_string,
        u"你"sv);
    check_host_commit("x\ny"_utf16, R"(
        host.replaceChildren();
        getSelection().collapse(host, 0);
        host.addEventListener("input", () => {
            document.createTreeWalker(host, NodeFilter.SHOW_TEXT).nextNode().data = "z";
        }, { once: true });
        host.addEventListener("compositionend", () => host.textContent = host.textContent, { once: true });
    )"_string,
        u"zy你"sv);
    check_host_commit("x\ny"_utf16, R"(
        host.replaceChildren();
        getSelection().collapse(host, 0);
        host.addEventListener("input", () => {
            const walker = document.createTreeWalker(host, NodeFilter.SHOW_TEXT);
            const x = walker.nextNode(), y = walker.nextNode();
            host.moveBefore(y, host.firstChild);
            getSelection().collapse(y, 1);
        }, { once: true });
        host.addEventListener("compositionend", () => host.textContent = host.textContent, { once: true });
    )"_string,
        u"y你x"sv);
    check_host_commit("x\ny"_utf16, R"(
        host.replaceChildren();
        getSelection().collapse(host, 0);
        host.addEventListener("input", () => {
            const walker = document.createTreeWalker(host, NodeFilter.SHOW_TEXT);
            const x = walker.nextNode(), y = walker.nextNode();
            const shadowHost = document.createElement("aside");
            document.body.append(shadowHost);
            shadowHost.attachShadow({ mode: "open" }).moveBefore(y, null);
            getSelection().collapse(x, 1);
        }, { once: true });
        host.addEventListener("compositionend", () => host.textContent = host.textContent, { once: true });
    )"_string,
        u"x你"sv);
    check_host_commit("x\ny"_utf16, "host.innerHTML = '<b>ab</b>cd'; getSelection().collapse(host.firstChild.firstChild, 1)"_string, u"a你bcd"sv);
    check_host_commit("x\ny"_utf16, R"(
        host.innerHTML = "<span>abc</span>";
        getSelection().collapse(host, 1);
    )"_string,
        u"abc你"sv);

    view->run_javascript(R"(
        host.replaceChildren();
        getSelection().collapse(host, 0);
        host.addEventListener("compositionend", () => host.inputMode = "tel", { once: true });
    )"_string);
    view->set_marked_text_from_input_method("a"_utf16);
    view->set_marked_text_from_input_method("a"_utf16);
    view->set_marked_text_from_input_method("ab"_utf16);
    view->unmark_text_from_input_method();
    wait_for_state([](auto const& state) { return state.input_mode == Web::HTML::InputMode::Telephone; });
    EXPECT(observed_state.text_before_cursor == "ab"_utf16);
    EXPECT_EQ(observed_state.cursor_position, 2);

    // designMode makes the document an editing host.
    view->load_html("<!DOCTYPE html><p>hi</p>"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 6; });
    view->run_javascript("document.designMode = 'on'; getSelection().collapse(document.querySelector('p').firstChild, 2)"_string);
    view->unmark_text_from_input_method();
    wait_for_state([&](auto const& state) { return state.is_enabled && state.cursor_position == 2 && state.text_before_cursor == "hi"_utf16 && state.text_after_cursor.is_empty(); });
    VERIFY(observed_state.is_enabled);
    VERIFY(observed_state.cursor_position == 2);
    VERIFY(observed_state.text_before_cursor == "hi"_utf16);
    VERIFY(observed_state.text_after_cursor.is_empty());

    // A focused element that's not editable must not enable the IME.
    view->load_html("<!DOCTYPE html><div tabindex=\"0\">plain</div>"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 7; });
    view->run_javascript("document.querySelector('div').focus()"_string);
    view->unmark_text_from_input_method();
    wait_for_state([&](auto const& state) { return !state.is_enabled && state.text_before_cursor.is_empty(); });
    VERIFY(!observed_state.is_enabled);
    VERIFY(observed_state.text_before_cursor.is_empty());

    // A password field is IME-enabled and marked as sensitive, with no surrounding text.
    view->load_html("<!DOCTYPE html><input type=\"password\" value=\"hunter2\">"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 8; });
    view->run_javascript("let i = document.querySelector('input'); i.focus(); i.setSelectionRange(3, 3)"_string);
    view->commit_text_from_input_method("x"_utf16);
    wait_for_state([&](auto const& state) { return state.is_enabled && state.is_sensitive && state.cursor_position == 0 && state.anchor_position == 0 && state.text_before_cursor.is_empty() && state.text_after_cursor.is_empty(); });
    VERIFY(observed_state.is_enabled);
    VERIFY(observed_state.is_sensitive);
    VERIFY(observed_state.cursor_position == 0);
    VERIFY(observed_state.anchor_position == 0);
    VERIFY(observed_state.text_before_cursor.is_empty());
    VERIFY(observed_state.text_after_cursor.is_empty());

    // Other text fields are not sensitive.
    view->load_html("<!DOCTYPE html><input value=\"plain\">"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 9; });
    view->run_javascript("let i = document.querySelector('input'); i.focus(); i.setSelectionRange(5, 5)"_string);
    view->unmark_text_from_input_method();
    wait_for_state([&](auto const& state) { return !state.is_sensitive && state.text_before_cursor == "plain"_utf16; });
    VERIFY(!observed_state.is_sensitive);
    VERIFY(observed_state.text_before_cursor == "plain"_utf16);

    // Script-driven focus and type changes push fresh state with no input event.
    view->load_html("<!DOCTYPE html><input value=\"abc\"><input type=\"password\">"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 10; });
    view->run_javascript("document.querySelectorAll('input')[1].focus()"_string);
    wait_for_state([&](auto const& state) { return state.is_enabled && state.is_sensitive; });
    view->run_javascript("let i = document.querySelector('input'); i.focus(); i.setSelectionRange(3, 3)"_string);
    wait_for_state([&](auto const& state) { return state.is_enabled && !state.is_sensitive && state.text_before_cursor == "abc"_utf16; });
    view->run_javascript("document.querySelector('input').type = 'password'"_string);
    wait_for_state([&](auto const& state) { return state.is_sensitive && state.text_before_cursor.is_empty(); });

    // Email and number fields take text input, with no surrounding text as their selection API does not apply. An
    // input that holds no text does not.
    view->load_html("<!DOCTYPE html><input type=\"checkbox\"><input type=\"number\" value=\"12\"><input type=\"email\" value=\"a@b\">"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 11; });
    view->run_javascript("document.querySelectorAll('input')[0].focus()"_string);
    wait_for_state([&](auto const& state) { return !state.is_enabled; });
    view->run_javascript("document.querySelectorAll('input')[1].focus()"_string);
    wait_for_state([&](auto const& state) { return state.is_enabled && state.input_mode == Web::HTML::InputMode::Decimal; });
    VERIFY(observed_state.text_before_cursor.is_empty());
    view->run_javascript("document.querySelectorAll('input')[0].focus()"_string);
    wait_for_state([&](auto const& state) { return !state.is_enabled; });
    view->run_javascript("document.querySelectorAll('input')[2].focus()"_string);
    wait_for_state([&](auto const& state) { return state.is_enabled && state.input_mode == Web::HTML::InputMode::Email; });
    VERIFY(observed_state.text_before_cursor.is_empty());

    // A valid inputmode, in any case, overrides what the type suggests. An invalid one leaves it.
    view->load_html("<!DOCTYPE html><input inputmode=\"none\"><input type=\"url\" inputmode=\"NUMERIC\"><input type=\"url\" inputmode=\"bogus\"><div contenteditable inputmode=\"tel\">x</div>"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 12; });
    view->run_javascript("document.querySelectorAll('input')[0].focus()"_string);
    wait_for_state([&](auto const& state) { return state.is_enabled && state.input_mode == Web::HTML::InputMode::None; });
    view->run_javascript("document.querySelectorAll('input')[1].focus()"_string);
    wait_for_state([&](auto const& state) { return state.is_enabled && state.input_mode == Web::HTML::InputMode::Numeric; });
    view->run_javascript("document.querySelectorAll('input')[2].focus()"_string);
    wait_for_state([&](auto const& state) { return state.is_enabled && state.input_mode == Web::HTML::InputMode::URL; });
    view->run_javascript("document.querySelector('div').focus()"_string);
    wait_for_state([&](auto const& state) { return state.is_enabled && state.input_mode == Web::HTML::InputMode::Telephone; });

    // A change of the inputmode of the focused area pushes fresh state with no input event.
    view->run_javascript("document.querySelector('div').inputMode = 'none'"_string);
    wait_for_state([&](auto const& state) { return state.is_enabled && state.input_mode == Web::HTML::InputMode::None; });
    view->run_javascript("document.querySelector('div').removeAttribute('inputmode')"_string);
    wait_for_state([&](auto const& state) { return state.is_enabled && state.input_mode == Web::HTML::InputMode::Text; });

    // So does a change of whether the focused field is read-only.
    view->run_javascript("document.querySelectorAll('input')[1].focus()"_string);
    wait_for_state([&](auto const& state) { return state.is_enabled && state.input_mode == Web::HTML::InputMode::Numeric; });
    view->run_javascript("document.querySelectorAll('input')[1].readOnly = true"_string);
    wait_for_state([&](auto const& state) { return !state.is_enabled; });
    view->run_javascript("document.querySelectorAll('input')[1].readOnly = false"_string);
    wait_for_state([&](auto const& state) { return state.is_enabled; });

    outln("PASS: every input-method state change notified the view");
}
