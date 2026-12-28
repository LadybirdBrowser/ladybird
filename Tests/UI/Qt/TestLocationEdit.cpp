/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <UI/Qt/LocationEdit.h>
#include <UI/Qt/StringUtils.h>

#include <QAction>
#include <QApplication>
#include <QClipboard>
#include <QContextMenuEvent>
#include <QCoreApplication>
#include <QFocusEvent>
#include <QGraphicsEffect>
#include <QGuiApplication>
#include <QKeyEvent>
#include <QLabel>
#include <QListView>
#include <QMenu>
#include <QMouseEvent>
#include <QTimer>
#include <QToolButton>
#include <QVBoxLayout>
#include <QWidget>
#include <QtCore/qtestsupport_core.h>

namespace {

class TestSuggestionProvider final : public WebView::OmniboxSuggestionProvider {
public:
    AK_ALLOC_WITH_KMALLOC;

    virtual void query(WebView::AutocompleteQueryID query_id, String, size_t) override
    {
        if (defer_suggestions)
            return;
        Vector<WebView::AutocompleteSuggestion> suggestions;
        for (auto const& text : suggestion_texts) {
            WebView::AutocompleteSuggestion suggestion;
            suggestion.text = text;
            suggestions.append(move(suggestion));
        }
        on_suggestions(query_id, move(suggestions), WebView::AutocompleteResultKind::Final);
    }

    virtual void cancel() override { }

    bool defer_suggestions { false };
    Vector<String> suggestion_texts;
};

class FixedSuggestionProvider final : public WebView::OmniboxSuggestionProvider {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit FixedSuggestionProvider(Vector<WebView::AutocompleteSuggestion> suggestions)
        : m_suggestions(move(suggestions))
    {
    }

    virtual void query(WebView::AutocompleteQueryID query_id, String, size_t) override
    {
        on_suggestions(query_id, m_suggestions, WebView::AutocompleteResultKind::Final);
    }

    virtual void cancel() override { }

private:
    Vector<WebView::AutocompleteSuggestion> m_suggestions;
};

WebView::AutocompleteSuggestion suggestion(WebView::AutocompleteSuggestionSource source, StringView text)
{
    return {
        .source = source,
        .text = MUST(String::from_utf8(text)),
        .title = {},
        .subtitle = {},
        .favicon_png = {},
        .highlight_input = {},
        .can_be_automatically_selected = true,
        .can_be_inline_completed = source == WebView::AutocompleteSuggestionSource::History,
    };
}

void commit_text(Ladybird::LocationEdit& field, QString const& text)
{
    QInputMethodEvent event;
    event.setCommitString(text);
    QCoreApplication::sendEvent(&field, &event);
}

}

static Optional<URL::URL> url_of(WebView::OmniboxDestination const& destination)
{
    return destination.visit(
        [](auto const& destination) -> Optional<URL::URL> { return destination.url; },
        [](Empty) -> Optional<URL::URL> { return {}; });
}

TEST_CASE(return_before_suggestions_arrive_respects_the_search_engine_setting)
{
    auto settings = WebView::Settings::create_from_json(R"({"searchEngine":{"engine":null}})"sv);
    QWidget window;
    auto provider = make<TestSuggestionProvider>();
    provider->defer_suggestions = true;
    Ladybird::LocationEdit field(&window, settings, move(provider));
    window.show();
    window.activateWindow();

    auto submit = [&] {
        field.setFocus();
        QCoreApplication::processEvents();
        field.selectAll();
        commit_text(field, QStringLiteral("red panda"));
        QKeyEvent enter(QEvent::KeyPress, Qt::Key_Return, Qt::NoModifier);
        QCoreApplication::sendEvent(&field, &enter);
    };
    Optional<URL::URL> destination;
    field.on_navigation = [&](auto, auto const& resolved) { destination = url_of(resolved); };
    submit();
    EXPECT(destination.has_value() && destination->serialize() == "about:settings#search"sv);

    settings.apply_changes(R"({"searchEngine":{"engine":"Google"}})"sv);
    destination.clear();
    submit();
    auto const& engine = settings.search_engine_settings().engine;
    VERIFY(engine.has_value());
    EXPECT(destination.has_value() && destination->serialize() == engine->format_search_query_for_navigation("red panda"sv));
}

TEST_CASE(paste_and_go_without_a_search_engine_opens_search_settings)
{
    auto settings = WebView::Settings::create_from_json(R"({"searchEngine":{"engine":null}})"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<TestSuggestionProvider>());
    window.show();
    window.activateWindow();
    field.setFocus();
    QCoreApplication::processEvents();

    Optional<URL::URL> destination;
    field.on_navigation = [&](auto, auto const& resolved) { destination = url_of(resolved); };
    QGuiApplication::clipboard()->setText("red panda");
    QString const action_text = "Paste and Go to red panda";
    QTimer::singleShot(0, &window, [&] {
        auto* menu = qobject_cast<QMenu*>(QApplication::activePopupWidget());
        VERIFY(menu);
        menu->close();
        for (auto* action : menu->actions()) {
            if (action->text() == action_text)
                action->trigger();
        }
    });
    QContextMenuEvent event(QContextMenuEvent::Keyboard, QPoint(-1, -1), QPoint(-1, -1));
    QCoreApplication::sendEvent(&field, &event);
    EXPECT(destination.has_value() && destination->serialize() == "about:settings#search"sv);
}

TEST_CASE(zoom_indicator_hides_while_editing_or_when_the_url_is_hidden)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<TestSuggestionProvider>());
    window.show();
    window.activateWindow();
    QCoreApplication::processEvents();
    field.clearFocus();
    auto* zoom = new QAction("110%", &field);
    field.set_zoom_action(zoom);
    auto* zoom_button = field.findChild<QToolButton*>("LadybirdLocationZoomIndicator");
    VERIFY(zoom_button);
    EXPECT_EQ(zoom_button->height(), field.height());
    EXPECT(zoom_button->width() >= 46);
    EXPECT(zoom_button->accessibleName() == QStringLiteral("Page zoom, 110%"));
    EXPECT(zoom_button->isVisible());

    field.setFocus();
    EXPECT(field.hasFocus());
    EXPECT(zoom_button->isHidden());
    zoom->setText("120%");
    EXPECT(zoom_button->isHidden());

    field.clearFocus();
    EXPECT(zoom_button->isVisible());
    EXPECT(zoom_button->text() == QStringLiteral("120%"));

    field.set_url_is_hidden(true);
    EXPECT(!field.is_editing_location());
    EXPECT(zoom_button->isHidden());
    zoom->setText("130%");
    EXPECT(zoom_button->isHidden());

    field.set_url_is_hidden(false);
    EXPECT(zoom_button->isVisible());
    EXPECT(zoom_button->text() == QStringLiteral("130%"));
    EXPECT(zoom_button->accessibleName() == QStringLiteral("Page zoom, 130%"));
}

#ifdef AK_OS_MACOS
TEST_CASE(control_n_and_p_navigate_location_suggestions)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget host;
    QVBoxLayout layout(&host);
    auto provider = make<TestSuggestionProvider>();
    provider->suggestion_texts = { "asdf"_string, "asdf one"_string, "asdf two"_string };
    Ladybird::LocationEdit field(&host, settings, move(provider));
    field.set_suggestions_host(&host);
    auto* list = host.findChild<QListView*>();
    VERIFY(list);
    QFocusEvent focus { QEvent::FocusIn };
    QCoreApplication::sendEvent(&field, &focus);

    auto press = [&](Qt::Key key, Qt::KeyboardModifiers modifiers) {
        QKeyEvent event { QEvent::KeyPress, key, modifiers };
        QCoreApplication::sendEvent(&field, &event);
    };

    field.setText("text");
    field.setCursorPosition(2);
    press(Qt::Key_N, Qt::MetaModifier);
    EXPECT_EQ(field.cursorPosition(), 4);
    press(Qt::Key_P, Qt::MetaModifier);
    EXPECT_EQ(field.cursorPosition(), 0);
    EXPECT(field.text() == "text");

    field.selectAll();
    field.insert("asdf");
    EXPECT_EQ(list->currentIndex().row(), 0);
    press(Qt::Key_N, Qt::MetaModifier);
    EXPECT_EQ(list->currentIndex().row(), 1);
    EXPECT(field.text() == "asdf one");

    press(Qt::Key_N, Qt::ControlModifier);
    EXPECT_EQ(list->currentIndex().row(), 1);
    press(Qt::Key_P, Qt::ControlModifier);
    EXPECT_EQ(list->currentIndex().row(), 1);
    EXPECT(field.text() == "asdf one");

    press(Qt::Key_P, Qt::MetaModifier);
    EXPECT_EQ(list->currentIndex().row(), 0);
    EXPECT(field.text() == "asdf");
    press(Qt::Key_P, Qt::MetaModifier);
    EXPECT_EQ(list->currentIndex().row(), 2);
    EXPECT(field.text() == "asdf two");
}

TEST_CASE(command_backspace_deletes_to_the_start_of_the_address)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<TestSuggestionProvider>());
    field.setText("hello world!");
    field.setCursorPosition(11);
    QKeyEvent backspace { QEvent::KeyPress, Qt::Key_Backspace, Qt::ControlModifier };
    QCoreApplication::sendEvent(&field, &backspace);
    EXPECT(field.text() == "!");
    EXPECT_EQ(field.cursorPosition(), 0);
    field.undo();
    EXPECT(field.text() == "hello world!");

    field.setCursorPosition(5);
    QKeyEvent forward_delete { QEvent::KeyPress, Qt::Key_Delete, Qt::ControlModifier };
    QCoreApplication::sendEvent(&field, &forward_delete);
    EXPECT(field.text() == "hello world!");

    field.setSelection(6, 5);
    QCoreApplication::sendEvent(&field, &backspace);
    EXPECT(field.text() == "hello !");
    field.setReadOnly(true);
    QCoreApplication::sendEvent(&field, &backspace);
    EXPECT(field.text() == "hello !");
}
#endif

TEST_CASE(address_is_edited_decoded_and_copied_from_its_start_encoded)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<TestSuggestionProvider>());
    window.show();
    window.activateWindow();
    QCoreApplication::processEvents();
    field.clearFocus();

    field.set_url(URL::Parser::basic_parse("https://www.example.com/stra%C3%9Fe?q=%E6%B1%89"sv));
    EXPECT(field.text() == QStringLiteral("example.com/straße?q=汉"));

    field.setFocus();
    QCoreApplication::processEvents();
    EXPECT(field.text() == QStringLiteral("https://www.example.com/straße?q=汉"));

    auto* clipboard = QGuiApplication::clipboard();
    field.selectAll();
    field.copy_selected_text();
    EXPECT(clipboard->text() == QStringLiteral("https://www.example.com/stra%C3%9Fe?q=%E6%B1%89"));

    field.setSelection(0, QStringLiteral("https://www.example.com/straße").length());
    field.copy_selected_text();
    EXPECT(clipboard->text() == QStringLiteral("https://www.example.com/stra%C3%9Fe"));

    field.setSelection(QStringLiteral("https://www.example.com/").length(), QStringLiteral("straße").length());
    field.copy_selected_text();
    EXPECT(clipboard->text() == QStringLiteral("straße"));

    field.selectAll();
    field.cut_selected_text();
    EXPECT(clipboard->text() == QStringLiteral("https://www.example.com/stra%C3%9Fe?q=%E6%B1%89"));
    EXPECT(field.text().isEmpty());

    field.paste();
    EXPECT(field.text() == QStringLiteral("https://www.example.com/stra%C3%9Fe?q=%E6%B1%89"));
    field.clearFocus();
    EXPECT(field.text() == QStringLiteral("example.com/straße?q=汉"));

    field.set_url(URL::Parser::basic_parse("https://example.com/%C3%A9/..notes"sv));
    field.setFocus();
    QCoreApplication::processEvents();
    field.setSelection(0, QStringLiteral("https://example.com/é").length());
    field.copy_selected_text();
    EXPECT(clipboard->text() == QStringLiteral("https://example.com/%C3%A9"));
    field.setSelection(0, QStringLiteral("https://example.com/é/..").length());
    field.copy_selected_text();
    EXPECT(clipboard->text() == QStringLiteral("https://example.com/é/.."));
}

TEST_CASE(address_is_larger_than_the_interface_font_only_on_windows)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<TestSuggestionProvider>());

    auto* completion_title = field.findChild<QLabel*>("LadybirdLocationCompletionTitle");
    VERIFY(completion_title);
    EXPECT_EQ(completion_title->font().pixelSize(), 12);

    auto address_size = field.font().pointSizeF();
    auto interface_size = QApplication::font().pointSizeF();
#if defined(AK_OS_WINDOWS)
    EXPECT(address_size > interface_size);
#else
    EXPECT_EQ(address_size, interface_size);
#endif
}

TEST_CASE(address_field_rings_keyboard_focus_only)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<TestSuggestionProvider>());
    window.show();
    window.activateWindow();
    QCoreApplication::processEvents();

    field.clearFocus();
    field.setFocus(Qt::MouseFocusReason);
    field.show_focus_ring_at_once();
    EXPECT(field.hasFocus());
    EXPECT(!field.graphicsEffect()->isEnabled());

    field.clearFocus();
    field.setFocus(Qt::TabFocusReason);
    field.show_focus_ring_at_once();
    EXPECT(field.graphicsEffect()->isEnabled());
}

TEST_CASE(selection_made_while_clicking_into_the_field_is_kept_in_the_edited_address)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<TestSuggestionProvider>());
    window.show();
    window.activateWindow();
    QCoreApplication::processEvents();
    field.clearFocus();

    auto select_while_clicking_into_the_field = [&](QString const& text) {
        field.clearFocus();
        field.setFocus(Qt::MouseFocusReason);
        field.setSelection(field.text().indexOf(text), text.length());

        QMouseEvent release { QEvent::MouseButtonRelease, QPointF { 1, 1 }, QPointF { 1, 1 }, Qt::LeftButton, Qt::NoButton, Qt::NoModifier };
        QCoreApplication::sendEvent(&field, &release);
    };

    field.set_url(URL::Parser::basic_parse("https://user@www.example.com/stra%C3%9Fe/%E6%B1%89"sv));
    EXPECT(field.text() == QStringLiteral("user@example.com/straße/汉"));

    select_while_clicking_into_the_field(QStringLiteral("straße/汉"));
    EXPECT(field.text() == QStringLiteral("https://user@www.example.com/straße/汉"));
    EXPECT(field.selectedText() == QStringLiteral("straße/汉"));

    select_while_clicking_into_the_field(QStringLiteral("user@example"));
    EXPECT(field.selectedText() == QStringLiteral("user@www.example"));

    select_while_clicking_into_the_field(QStringLiteral("example.com"));
    EXPECT(field.selectedText() == QStringLiteral("example.com"));
}

TEST_CASE(whole_address_is_copied_encoded_before_a_click_shows_it_in_full)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<TestSuggestionProvider>());
    window.show();
    window.activateWindow();
    QCoreApplication::processEvents();
    field.clearFocus();

    field.set_url(URL::Parser::basic_parse("https://www.example.com/stra%C3%9Fe?q=1"sv));
    field.setFocus(Qt::MouseFocusReason);
    EXPECT(field.text() == QStringLiteral("example.com/straße?q=1"));

    auto* clipboard = QGuiApplication::clipboard();
    field.selectAll();
    field.copy_selected_text();
    EXPECT(clipboard->text() == QStringLiteral("https://www.example.com/stra%C3%9Fe?q=1"));

    field.setSelection(0, QStringLiteral("example.com/straße").length());
    field.copy_selected_text();
    EXPECT(clipboard->text() == QStringLiteral("example.com/straße"));

    for (auto const& authority : { QStringLiteral("localhost:3000"), QStringLiteral("user:password@localhost:3000") }) {
        field.clearFocus();
        field.set_url(URL::Parser::basic_parse(MUST(String::formatted("http://{}/caf%C3%A9/menu", authority.toUtf8().constData()))));
        field.setFocus(Qt::MouseFocusReason);

        auto selected_text = authority + QStringLiteral("/café");
        field.setSelection(0, selected_text.length());
        field.copy_selected_text();
        EXPECT(clipboard->text() == selected_text);
    }
}

TEST_CASE(host_that_starts_with_right_to_left_text_is_shown_with_its_scheme)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<TestSuggestionProvider>());
    window.show();
    window.activateWindow();
    QCoreApplication::processEvents();
    field.clearFocus();
    field.set_shows_host_only(true);

    field.set_url(URL::Parser::basic_parse("https://www.example.com/path"sv));
    EXPECT(field.text() == QStringLiteral("example.com"));

    field.set_url(URL::Parser::basic_parse("https://xn--mgbh0fb.example.com/path?query#fragment"sv));
    EXPECT(field.text() == QStringLiteral("https://مثال.example.com"));

    field.setFocus(Qt::MouseFocusReason);
    field.setSelection(QStringLiteral("https://").length(), QStringLiteral("مثال").length());
    QMouseEvent release { QEvent::MouseButtonRelease, QPointF { 1, 1 }, QPointF { 1, 1 }, Qt::LeftButton, Qt::NoButton, Qt::NoModifier };
    QCoreApplication::sendEvent(&field, &release);
    EXPECT(field.text() == QStringLiteral("https://مثال.example.com/path?query#fragment"));
    EXPECT(field.selectedText() == QStringLiteral("مثال"));
}

TEST_CASE(completion_with_characters_of_several_code_units_selects_only_the_completion)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<FixedSuggestionProvider>(Vector { suggestion(WebView::AutocompleteSuggestionSource::History, "https://example.com/%F0%9F%98%80"sv) }));
    window.show();
    window.activateWindow();
    field.setFocus();
    QCoreApplication::processEvents();

    commit_text(field, QStringLiteral("example.com/"));
    EXPECT(field.text() == QStringLiteral("example.com/😀"));
    EXPECT(field.selectedText() == QStringLiteral("😀"));
}

TEST_CASE(composition_is_kept_while_a_completion_is_on_display)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<FixedSuggestionProvider>(Vector { suggestion(WebView::AutocompleteSuggestionSource::History, "https://xn--wgv71a119e.jp/"sv) }));
    window.show();
    window.activateWindow();
    field.setFocus();
    QCoreApplication::processEvents();

    commit_text(field, QStringLiteral("日本語"));
    EXPECT(field.text() == QStringLiteral("日本語.jp"));
    EXPECT(field.selectedText() == QStringLiteral(".jp"));

    QInputMethodEvent composition(QStringLiteral("n"), {});
    QCoreApplication::sendEvent(&field, &composition);
    EXPECT(field.text() == QStringLiteral("日本語"));
    auto cursor_position_after_composed_text = field.inputMethodQuery(Qt::ImCursorRectangle).toRect().x();

    QInputMethodEvent cancellation;
    QCoreApplication::sendEvent(&field, &cancellation);
    EXPECT(field.text() == QStringLiteral("日本語.jp"));
    EXPECT(field.selectedText() == QStringLiteral(".jp"));

    // The cursor is drawn after the text being composed.
    field.setCursorPosition(3);
    EXPECT(cursor_position_after_composed_text > field.inputMethodQuery(Qt::ImCursorRectangle).toRect().x());
}

TEST_CASE(completion_is_shown_again_after_the_address_changes_during_a_composition)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<FixedSuggestionProvider>(Vector { suggestion(WebView::AutocompleteSuggestionSource::History, "https://example.com/"sv) }));
    window.show();
    window.activateWindow();
    field.setFocus();
    QCoreApplication::processEvents();

    QInputMethodEvent composition(QStringLiteral("n"), {});
    QCoreApplication::sendEvent(&field, &composition);
    field.set_url(URL::Parser::basic_parse("https://ladybird.org/"sv));
    EXPECT(field.text() == QStringLiteral("https://ladybird.org/"));

    field.selectAll();
    for (auto key : { Qt::Key_E, Qt::Key_X }) {
        QKeyEvent press(QEvent::KeyPress, key, Qt::NoModifier, QKeySequence(key).toString().toLower());
        QCoreApplication::sendEvent(&field, &press);
    }
    EXPECT(field.text() == QStringLiteral("example.com"));
    EXPECT(field.selectedText() == QStringLiteral("ample.com"));
}

TEST_CASE(address_set_during_a_composition_is_highlighted)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<TestSuggestionProvider>());
    window.show();
    window.activateWindow();
    field.setFocus();
    QCoreApplication::processEvents();

    auto url = URL::Parser::basic_parse("https://ladybird.org/"sv);
    field.set_url(url);
    auto highlighted_address = field.grab().toImage();

    field.set_url(URL::Parser::basic_parse("https://example.com/"sv));
    QInputMethodEvent composition(QStringLiteral("n"), {});
    QCoreApplication::sendEvent(&field, &composition);
    field.set_url(url);
    EXPECT(field.grab().toImage() == highlighted_address);
}

TEST_CASE(typed_text_is_kept_when_the_url_changes_until_the_field_loses_focus)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<TestSuggestionProvider>());
    window.show();
    window.activateWindow();
    auto secure_url = URL::Parser::basic_parse("https://ladybird.org/"sv);
    auto insecure_url = URL::Parser::basic_parse("http://example.com/"sv);
    field.set_url(insecure_url);
    auto displayed_insecure_url = field.text();
    field.set_url(secure_url);
    auto displayed_secure_url = field.text();
    auto shows_not_secure = [&] { return field.site_settings_button().property("notSecure").toBool(); };
    auto type = [&] {
        field.setFocus();
        QCoreApplication::processEvents();
        field.selectAll();
        commit_text(field, QStringLiteral("typed"));
    };

    type();
    field.set_url(insecure_url);
    EXPECT(field.text() == QStringLiteral("typed"));
    EXPECT_EQ(field.cursorPosition(), 5);
    field.clearFocus();
    EXPECT(field.text() == displayed_insecure_url);
    EXPECT(shows_not_secure());

    type();
    field.set_url(secure_url);
    QKeyEvent escape(QEvent::KeyPress, Qt::Key_Escape, Qt::NoModifier);
    QCoreApplication::sendEvent(&field, &escape);
    EXPECT(!field.hasFocus());
    EXPECT(field.text() == displayed_secure_url);
    EXPECT(!shows_not_secure());

    type();
    field.park_editing_session();
    field.clearFocus();
    field.set_url(insecure_url);
    field.setFocus();
    QCoreApplication::processEvents();
    EXPECT(field.text() == QStringLiteral("typed"));
    field.clearFocus();
    EXPECT(field.text() == displayed_insecure_url);

    field.set_url(secure_url);
    EXPECT(field.text() == displayed_secure_url);

    type();
    field.clearFocus();
    EXPECT(field.text() == QStringLiteral("typed"));
    field.setFocus();
    QCoreApplication::processEvents();
    field.set_url(insecure_url);
    EXPECT(field.text() == QStringLiteral("typed"));
    field.clearFocus();
    EXPECT(field.text() == displayed_insecure_url);

    type();
    field.undo();
    EXPECT(field.text() == QStringLiteral("http://example.com/"));
    field.set_url(secure_url);
    EXPECT(field.text() == QStringLiteral("https://ladybird.org/"));

    field.selectAll();
    commit_text(field, QStringLiteral("http://example.com/"));
    field.set_url(insecure_url);
    field.set_url(URL::Parser::basic_parse("https://example.org/"sv));
    EXPECT(field.text() == QStringLiteral("http://example.com/"));
    field.clearFocus();
    EXPECT(field.text() == QStringLiteral("example.org"));
}

TEST_CASE(typed_text_is_kept_while_another_window_is_active)
{
    enum class URLChange {
        BeforeTheSwitch,
        WhileTheOtherWindowIsActive,
        AfterTheSwitchBack,
    };
    auto settings = WebView::Settings::create_from_json("{}"sv);
    auto old_url = URL::Parser::basic_parse("https://ladybird.org/"sv);
    auto new_url = URL::Parser::basic_parse("https://example.com/"sv);

    for (auto url_change : { URLChange::BeforeTheSwitch, URLChange::WhileTheOtherWindowIsActive, URLChange::AfterTheSwitchBack }) {
        for (auto is_edited : { true, false }) {
            for (auto user_returns_to_field : { true, false }) {
                auto expect_text = [&](QString const& actual, char const* expected, char const* when) {
                    if (actual == QLatin1StringView(expected))
                        return;
                    FAIL(ByteString::formatted("change {}, edited {}, returns {}, {}: shows {} rather than {}", to_underlying(url_change), is_edited,
                        user_returns_to_field, when, ak_byte_string_from_qstring(actual), expected));
                };

                QWidget window;
                Ladybird::LocationEdit field(&window, settings, make<TestSuggestionProvider>());
                QWidget page(&window);
                page.setFocusPolicy(Qt::StrongFocus);
                QWidget other_window;
                auto activate = [](QWidget& widget) {
                    widget.activateWindow();
                    VERIFY(QTest::qWaitFor([&] { return widget.isActiveWindow(); }));
                    QCoreApplication::processEvents();
                };
                window.show();
                other_window.show();
                activate(window);
                field.set_url(old_url);
                field.setFocus();
                QCoreApplication::processEvents();
                if (is_edited) {
                    field.selectAll();
                    commit_text(field, QStringLiteral("typed"));
                }

                if (url_change == URLChange::BeforeTheSwitch)
                    field.set_url(new_url);
                activate(other_window);
                EXPECT(!field.hasFocus());
                if (url_change == URLChange::WhileTheOtherWindowIsActive)
                    field.set_url(new_url);
                auto const* url_at_switch = url_change == URLChange::AfterTheSwitchBack ? "ladybird.org" : "example.com";
                expect_text(field.text(), is_edited ? "typed" : url_at_switch, "in the inactive window");

                if (!user_returns_to_field)
                    page.setFocus();
                activate(window);
                EXPECT_EQ(field.hasFocus(), user_returns_to_field);
                if (url_change == URLChange::AfterTheSwitchBack)
                    field.set_url(new_url);
                if (user_returns_to_field) {
                    expect_text(field.text(), is_edited ? "typed" : "https://example.com/", "back in the field");
                    page.setFocus();
                    QCoreApplication::processEvents();
                }
                expect_text(field.text(), "example.com", "with the focus on the page");
            }
        }
    }
}

TEST_CASE(text_typed_before_the_field_has_a_url_is_kept)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<TestSuggestionProvider>());
    QWidget other_window;
    window.show();
    other_window.show();
    window.activateWindow();
    VERIFY(QTest::qWaitFor([&] { return window.isActiveWindow(); }));
    field.setFocus();
    QCoreApplication::processEvents();
    commit_text(field, QStringLiteral("typed"));
    field.clearFocus();
    EXPECT(field.text() == QStringLiteral("typed"));

    field.setFocus();
    QCoreApplication::processEvents();
    field.selectAll();
    commit_text(field, QStringLiteral("typed again"));
    other_window.activateWindow();
    VERIFY(QTest::qWaitFor([&] { return other_window.isActiveWindow(); }));
    EXPECT(field.text() == QStringLiteral("typed again"));
    field.set_url(URL::Parser::basic_parse("https://ladybird.org/"sv));
    EXPECT(field.text() == QStringLiteral("typed again"));

    window.activateWindow();
    VERIFY(QTest::qWaitFor([&] { return window.isActiveWindow(); }));
    QCoreApplication::processEvents();
    EXPECT(field.text() == QStringLiteral("typed again"));
    field.clearFocus();
    EXPECT(field.text() == QStringLiteral("ladybird.org"));
}

TEST_CASE(completed_text_is_kept_when_the_url_changes)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<FixedSuggestionProvider>(Vector { suggestion(WebView::AutocompleteSuggestionSource::History, "https://example.com/"sv) }));
    window.show();
    window.activateWindow();
    field.set_url(URL::Parser::basic_parse("https://example.com/"sv));
    field.setFocus();
    QCoreApplication::processEvents();
    field.selectAll();
    commit_text(field, QStringLiteral("ex"));
    EXPECT(field.text() == QStringLiteral("example.com"));

    field.set_url(URL::Parser::basic_parse("https://ladybird.org/"sv));
    EXPECT(field.text() == QStringLiteral("example.com"));
    EXPECT(field.selectedText() == QStringLiteral("ample.com"));
}

TEST_CASE(text_typed_into_a_new_tab_is_kept_when_its_first_page_loads)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<TestSuggestionProvider>());
    window.show();
    window.activateWindow();
    field.set_url_is_hidden(true);
    field.setFocus();
    QCoreApplication::processEvents();
    commit_text(field, QStringLiteral("typed"));
    field.set_url(URL::Parser::basic_parse("https://ladybird.org/"sv));
    EXPECT(field.text() == QStringLiteral("typed"));
    field.clearFocus();
    EXPECT(field.text() == QStringLiteral("typed"));
}

TEST_CASE(selected_url_stays_selected_when_it_changes)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<TestSuggestionProvider>());
    window.show();
    window.activateWindow();
    field.set_url(URL::Parser::basic_parse("https://ladybird.org/"sv));
    field.setFocus();
    QCoreApplication::processEvents();
    field.selectAll();

    field.set_url(URL::Parser::basic_parse("https://example.com/"sv));
    EXPECT(field.text() == QStringLiteral("https://example.com/"));
    EXPECT(field.selectedText() == field.text());

    field.park_editing_session();
    field.clearFocus();
    field.set_url(URL::Parser::basic_parse("https://ladybird.org/"sv));
    field.setFocus();
    QCoreApplication::processEvents();
    EXPECT(field.text() == QStringLiteral("https://ladybird.org/"));
    EXPECT(field.selectedText() == field.text());
}

TEST_CASE(previewed_suggestion_is_copied_as_its_serialized_url)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<FixedSuggestionProvider>(Vector {
                                                        suggestion(WebView::AutocompleteSuggestionSource::Search, "q"sv),
                                                        suggestion(WebView::AutocompleteSuggestionSource::History, "https://xn--bcher-kva.de/stra%C3%9Fe"sv),
                                                    }));
    window.show();
    window.activateWindow();
    field.setFocus();
    QCoreApplication::processEvents();

    commit_text(field, QStringLiteral("q"));
    QKeyEvent down(QEvent::KeyPress, Qt::Key_Down, Qt::NoModifier);
    QCoreApplication::sendEvent(&field, &down);
    EXPECT(field.text() == QStringLiteral("https://bücher.de/straße"));

    field.copy_selected_text();
    EXPECT(QGuiApplication::clipboard()->text() == QStringLiteral("https://xn--bcher-kva.de/stra%C3%9Fe"));
}

TEST_CASE(previewed_suggestion_that_reads_like_the_page_address_is_copied_as_its_serialized_url)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<FixedSuggestionProvider>(Vector {
                                                        suggestion(WebView::AutocompleteSuggestionSource::Search, "q"sv),
                                                        suggestion(WebView::AutocompleteSuggestionSource::History, "https://example.com/%C3%A9"sv),
                                                    }));
    field.set_url(URL::Parser::basic_parse("https://example.com/%c3%a9"sv));
    window.show();
    window.activateWindow();
    field.setFocus();
    QCoreApplication::processEvents();

    field.selectAll();
    commit_text(field, QStringLiteral("q"));
    QKeyEvent down(QEvent::KeyPress, Qt::Key_Down, Qt::NoModifier);
    QCoreApplication::sendEvent(&field, &down);
    EXPECT(field.text() == QStringLiteral("https://example.com/é"));

    field.selectAll();
    field.copy_selected_text();
    EXPECT(QGuiApplication::clipboard()->text() == QStringLiteral("https://example.com/%C3%A9"));
}

TEST_CASE(previewed_search_suggestion_is_copied_as_it_is_shown)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<FixedSuggestionProvider>(Vector {
                                                        suggestion(WebView::AutocompleteSuggestionSource::Search, "q"sv),
                                                        suggestion(WebView::AutocompleteSuggestionSource::Search, "http://example.com/café"sv),
                                                    }));
    window.show();
    window.activateWindow();
    field.setFocus();
    QCoreApplication::processEvents();

    commit_text(field, QStringLiteral("q"));
    QKeyEvent down(QEvent::KeyPress, Qt::Key_Down, Qt::NoModifier);
    QCoreApplication::sendEvent(&field, &down);
    EXPECT(field.text() == QStringLiteral("http://example.com/café"));

    field.selectAll();
    field.copy_selected_text();
    EXPECT(QGuiApplication::clipboard()->text() == QStringLiteral("http://example.com/café"));
}

TEST_CASE(previewed_search_suggestion_that_reads_like_the_page_address_is_copied_as_it_is_shown)
{
    auto settings = WebView::Settings::create_from_json("{}"sv);
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<FixedSuggestionProvider>(Vector {
                                                        suggestion(WebView::AutocompleteSuggestionSource::Search, "q"sv),
                                                        suggestion(WebView::AutocompleteSuggestionSource::Search, "http://example.com/café"sv),
                                                    }));
    field.set_url(URL::Parser::basic_parse("http://example.com/caf%C3%A9"sv));
    window.show();
    window.activateWindow();
    field.setFocus();
    QCoreApplication::processEvents();

    field.selectAll();
    commit_text(field, QStringLiteral("q"));
    QKeyEvent down(QEvent::KeyPress, Qt::Key_Down, Qt::NoModifier);
    QCoreApplication::sendEvent(&field, &down);
    EXPECT(field.text() == QStringLiteral("http://example.com/café"));

    field.selectAll();
    field.copy_selected_text();
    EXPECT(QGuiApplication::clipboard()->text() == QStringLiteral("http://example.com/café"));
}
