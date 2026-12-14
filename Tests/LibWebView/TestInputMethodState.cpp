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

    // Composing into it creates the Text node; the pushed state reflects it.
    view->commit_text_from_input_method("あ"_utf16);
    wait_for_state([&](auto const& state) { return state.is_enabled && state.cursor_position == 1 && state.text_before_cursor == "あ"_utf16; });
    VERIFY(observed_state.is_enabled);
    VERIFY(observed_state.cursor_position == 1);
    VERIFY(observed_state.text_before_cursor == "あ"_utf16);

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
