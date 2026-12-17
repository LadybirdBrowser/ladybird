/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <LibTest/TestCase.h>
#include <UI/Qt/LocationEdit.h>

#include <QAction>
#include <QCoreApplication>
#include <QFocusEvent>
#include <QKeyEvent>
#include <QListView>
#include <QToolButton>
#include <QVBoxLayout>
#include <QWidget>

namespace {

class TestSuggestionProvider final : public WebView::OmniboxSuggestionProvider {
public:
    AK_ALLOC_WITH_KMALLOC;

    virtual void query(WebView::AutocompleteQueryID query_id, String, size_t) override
    {
        Vector<WebView::AutocompleteSuggestion> suggestions;
        for (auto const& text : suggestion_texts) {
            WebView::AutocompleteSuggestion suggestion;
            suggestion.text = text;
            suggestions.append(move(suggestion));
        }
        on_suggestions(query_id, move(suggestions), WebView::AutocompleteResultKind::Final);
    }

    virtual void cancel() override { }

    Vector<String> suggestion_texts;
};

}

TEST_CASE(zoom_indicator_hides_while_editing_or_when_the_url_is_hidden)
{
    auto settings = WebView::Settings::create_from_json(JsonObject {});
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

#ifdef AK_OS_MACOS
TEST_CASE(control_n_and_p_navigate_location_suggestions)
{
    auto settings = WebView::Settings::create_from_json(JsonObject {});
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
    auto settings = WebView::Settings::create_from_json(JsonObject {});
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
