/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <UI/Qt/LocationEdit.h>

#include <QAction>
#include <QClipboard>
#include <QCoreApplication>
#include <QGuiApplication>
#include <QMouseEvent>
#include <QToolButton>
#include <QWidget>

namespace {

class EmptySuggestionProvider final : public WebView::OmniboxSuggestionProvider {
public:
    AK_ALLOC_WITH_KMALLOC;

    virtual void query(WebView::AutocompleteQueryID query_id, String, size_t) override
    {
        on_suggestions(query_id, {}, WebView::AutocompleteResultKind::Final);
    }

    virtual void cancel() override { }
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

TEST_CASE(zoom_indicator_hides_while_editing_or_when_the_url_is_hidden)
{
    auto settings = WebView::Settings::create_from_json(JsonObject {});
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<EmptySuggestionProvider>());
    window.show();
    window.activateWindow();
    QCoreApplication::processEvents();
    field.clearFocus();
    auto* zoom = new QAction("110%", &field);
    field.set_zoom_action(zoom);
    auto* zoom_button = field.findChild<QToolButton*>("LadybirdLocationZoomIndicator");
    VERIFY(zoom_button);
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
}

TEST_CASE(address_is_edited_decoded_and_copied_from_its_start_encoded)
{
    auto settings = WebView::Settings::create_from_json(JsonObject {});
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<EmptySuggestionProvider>());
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

TEST_CASE(selection_made_while_clicking_into_the_field_is_kept_in_the_edited_address)
{
    auto settings = WebView::Settings::create_from_json(JsonObject {});
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<EmptySuggestionProvider>());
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

TEST_CASE(host_that_starts_with_right_to_left_text_is_shown_with_its_scheme)
{
    auto settings = WebView::Settings::create_from_json(JsonObject {});
    QWidget window;
    Ladybird::LocationEdit field(&window, settings, make<EmptySuggestionProvider>());
    window.show();
    window.activateWindow();
    QCoreApplication::processEvents();
    field.clearFocus();
    field.set_shows_host_only(true);

    field.set_url(URL::Parser::basic_parse("https://www.example.com/path"sv));
    EXPECT(field.text() == QStringLiteral("example.com"));

    field.set_url(URL::Parser::basic_parse("https://xn--mgbh0fb.example.com/path"sv));
    EXPECT(field.text() == QStringLiteral("https://مثال.example.com/path"));
}

TEST_CASE(completion_with_characters_of_several_code_units_selects_only_the_completion)
{
    auto settings = WebView::Settings::create_from_json(JsonObject {});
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
    auto settings = WebView::Settings::create_from_json(JsonObject {});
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

    // The cursor is drawn after the text being composed, which is not part of the field's text.
    field.setCursorPosition(3);
    EXPECT(cursor_position_after_composed_text > field.inputMethodQuery(Qt::ImCursorRectangle).toRect().x());
}

TEST_CASE(previewed_suggestion_is_copied_as_its_serialized_url)
{
    auto settings = WebView::Settings::create_from_json(JsonObject {});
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
    auto settings = WebView::Settings::create_from_json(JsonObject {});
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
    auto settings = WebView::Settings::create_from_json(JsonObject {});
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
    auto settings = WebView::Settings::create_from_json(JsonObject {});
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
