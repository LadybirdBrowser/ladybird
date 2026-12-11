/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Optional.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <LibTest/TestCase.h>

#include <QApplication>
#include <QKeyEvent>
#include <QMouseEvent>
#include <QStackedWidget>
#include <UI/Qt/JavaScriptDialog.h>
#include <UI/Qt/PageCover.h>

namespace {

class InputRecordingWidget final : public QWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    int key_presses { 0 };
    int mouse_presses { 0 };

private:
    virtual void keyPressEvent(QKeyEvent*) override
    {
        ++key_presses;
    }

    virtual void mousePressEvent(QMouseEvent*) override
    {
        ++mouse_presses;
    }
};

void press_a_key(QWidget& widget)
{
    QKeyEvent press { QEvent::KeyPress, Qt::Key_A, Qt::NoModifier, "a" };
    QApplication::sendEvent(&widget, &press);
}

void press_the_mouse(QWidget& widget)
{
    QMouseEvent press { QEvent::MouseButtonPress, QPointF { 10, 10 }, widget.mapToGlobal(QPointF { 10, 10 }), Qt::LeftButton, Qt::LeftButton, Qt::NoModifier };
    QApplication::sendEvent(&widget, &press);
}

}

TEST_CASE(a_cover_fills_its_view_and_takes_the_input_meant_for_the_page)
{
    InputRecordingWidget web_view;
    web_view.resize(800, 600);
    web_view.show();

    Ladybird::PageCover cover(&web_view);
    EXPECT(!cover.isVisible());

    cover.set_covers_page(true);
    EXPECT(cover.covers_page());
    EXPECT(cover.isVisible());
    EXPECT(cover.geometry() == web_view.rect());

    web_view.resize(640, 480);
    QApplication::processEvents();
    EXPECT(cover.geometry() == web_view.rect());

    press_the_mouse(cover);
    press_a_key(cover);
    EXPECT_EQ(web_view.mouse_presses, 0);
    EXPECT_EQ(web_view.key_presses, 0);

    cover.set_covers_page(false);
    EXPECT(!cover.isVisible());
}

TEST_CASE(a_cover_takes_the_focus_of_the_page_and_gives_it_back)
{
    QWidget window;
    auto* web_view = new InputRecordingWidget;
    web_view->setParent(&window);
    web_view->setFocusPolicy(Qt::StrongFocus);
    web_view->resize(800, 600);
    window.resize(800, 600);
    window.show();
    web_view->setFocus();
    QApplication::processEvents();
    EXPECT(web_view->hasFocus());

    Ladybird::PageCover cover(web_view);
    cover.set_covers_page(true);
    EXPECT(cover.hasFocus());

    web_view->setFocus();
    QApplication::processEvents();
    EXPECT(cover.hasFocus());
    press_a_key(*QApplication::focusWidget());
    EXPECT_EQ(web_view->key_presses, 0);

    cover.set_covers_page(false);
    EXPECT(web_view->hasFocus());
}

TEST_CASE(a_cover_tells_its_color_again_when_the_palette_changes)
{
    QWidget web_view;
    web_view.resize(800, 600);
    web_view.show();

    Ladybird::PageCover cover(&web_view);
    Vector<bool> has_color;
    cover.on_cover_color_change = [&](Optional<QColor> color) { has_color.append(color.has_value()); };

    QEvent palette_change { QEvent::PaletteChange };
    QApplication::sendEvent(&cover, &palette_change);
    EXPECT(has_color.is_empty());

    cover.set_covers_page(true);
    EXPECT_EQ(has_color, (Vector { true }));
    QApplication::sendEvent(&cover, &palette_change);
    EXPECT_EQ(has_color, (Vector { true, true }));

    cover.set_covers_page(false);
    EXPECT_EQ(has_color, (Vector { true, true, false }));
}

TEST_CASE(a_cover_stays_under_the_dialogs_of_its_view_and_after_them)
{
    QStackedWidget tabs;
    auto* web_view = new QWidget(&tabs);
    auto* other_tab = new QWidget(&tabs);
    tabs.addWidget(web_view);
    tabs.addWidget(other_tab);
    tabs.resize(800, 600);
    tabs.show();

    Ladybird::JavaScriptDialog dialog(web_view);
    Ladybird::PageCover cover(web_view);
    cover.set_covers_page(true);

    dialog.show_authentication("https://example.com", "This site is asking you to sign in.");
    EXPECT(dialog.isVisible());
    auto const& children = web_view->children();
    EXPECT(children.indexOf(&cover) < children.indexOf(&dialog));

    dialog.dismiss();
    EXPECT(!dialog.isVisible());
    EXPECT(cover.isVisible());

    tabs.setCurrentWidget(other_tab);
    tabs.setCurrentWidget(web_view);
    EXPECT(cover.covers_page());
    EXPECT(cover.isVisible());

    dialog.show_authentication("https://example.com", "This site is asking you to sign in.");
    EXPECT(cover.isVisible());
    EXPECT(children.indexOf(&cover) < children.indexOf(&dialog));
    dialog.dismiss();
}
