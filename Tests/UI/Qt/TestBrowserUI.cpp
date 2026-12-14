/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMain/Main.h>
#include <LibTest/TestSuite.h>
#include <LibURL/URL.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/BookmarkStore.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/StringUtils.h>

#include <QAction>
#include <QKeyEvent>
#include <QKeySequence>
#include <QMenu>
#include <QMouseEvent>
#include <QTemporaryDir>
#include <QtCore/qtestsupport_core.h>

using namespace Ladybird;

ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
    QTemporaryDir directory;
    VERIFY(directory.isValid());
    qputenv("XDG_DATA_HOME", directory.path().toUtf8());
    qputenv("XDG_CACHE_HOME", directory.path().toUtf8());
    qputenv("QT_QPA_PLATFORM", "offscreen");
    QCoreApplication::setAttribute(Qt::AA_DontCreateNativeWidgetSiblings);

    Array argument_strings { arguments.strings[0], "--test-mode"sv };
    Main::Arguments browser_arguments { 1, arguments.argv, argument_strings };
#if defined(LADYBIRD_BINARY_PATH)
    auto application = TRY(Application::create(browser_arguments, LADYBIRD_BINARY_PATH));
#else
    auto application = TRY(Application::create(browser_arguments));
#endif

    auto result = Test::TestSuite::the().main(arguments.argv[0], arguments.strings);
    Test::TestSuite::release();
    return result != 0;
}

TEST_CASE(new_tab_from_tab_menu_focuses_the_address_bar)
{
    auto& window = Application::the().new_window({ URL::about_blank(), URL::about_blank() });
    window.activate_tab(1);

    auto* new_tab_action = window.tab_at(0)->context_menu()->actions().first();
    new_tab_action->trigger();

    EXPECT_EQ(window.tab_count(), 3);
    EXPECT_EQ(window.current_tab(), window.tab_at(1));
    EXPECT_EQ(window.focusWidget(), &window.current_tab()->location_edit());
    EXPECT(window.current_tab()->url_is_hidden());
}

TEST_CASE(web_content_does_not_override_tab_selection_shortcuts)
{
    BrowserWindow window({ URL::about_blank() });
    auto check_shortcuts = [&](Qt::KeyboardModifier modifier) {
        for (int key = Qt::Key_1; key <= Qt::Key_9; ++key) {
            QKeyEvent shortcut(QEvent::ShortcutOverride, key, modifier);
            QApplication::sendEvent(&window.view(), &shortcut);
            if (shortcut.isAccepted())
                FAIL(ByteString::formatted("Web content overrode {}", QKeySequence(shortcut.keyCombination()).toString()));
        }
    };
    check_shortcuts(Qt::ControlModifier);
#if !defined(AK_OS_MACOS) && !defined(AK_OS_WINDOWS)
    check_shortcuts(Qt::AltModifier);
#endif
}

TEST_CASE(middle_click_opens_a_bookmark_in_the_clicked_window)
{
    Application::settings().set_appearance({ .show_bookmarks_bar = WebView::ShowBookmarksBar::Always });
    Application::bookmark_store().add_bookmark(URL::about_blank(), "Example"_string, {});

    auto& window = Application::the().new_window({ URL::about_blank() });
    auto& other_window = Application::the().new_window({ URL::about_blank() });
    VERIFY(Application::the().active_window_if_any() == &other_window);

    auto& bar = window.bookmarks_bar();
    auto* button = bar.widgetForAction(bar.actions().last());
    VERIFY(button);

    auto center = button->rect().center();
    QMouseEvent press(QEvent::MouseButtonPress, center, button->mapToGlobal(center), Qt::MiddleButton, Qt::MiddleButton, Qt::NoModifier);
    QApplication::sendEvent(button, &press);
    EXPECT(QTest::qWaitFor([&] { return window.tab_count() + other_window.tab_count() == 3; }));
    EXPECT_EQ(window.tab_count(), 2);
    EXPECT_EQ(other_window.tab_count(), 1);
}
