/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibMain/Main.h>
#include <LibTest/TestSuite.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/HubWindow.h>

#include <QCoreApplication>
#include <QPointer>
#include <QTemporaryDir>
#include <QWidget>

namespace Test {

#ifdef AK_OS_MACOS
void check_vertical_text_cursor(QCursor const&);
#endif

// Tests that follow would otherwise run beside the windows that a test leaves open, and beside their page processes.
inline void close_windows_left_open()
{
    QList<QPointer<QWidget>> windows;
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (is<Ladybird::HubWindow>(*widget))
            windows.append(widget);
    }
    for (auto const& window : windows)
        delete window.data();
}

inline ErrorOr<int> run_browser_tests(Main::Arguments arguments, Span<StringView> argument_strings)
{
    QTemporaryDir directory;
    VERIFY(directory.isValid());
    qputenv("XDG_DATA_HOME", directory.path().toUtf8());
    qputenv("XDG_CACHE_HOME", directory.path().toUtf8());
    qputenv("QT_QPA_PLATFORM", "offscreen");
    QCoreApplication::setAttribute(Qt::AA_DontCreateNativeWidgetSiblings);

    Main::Arguments browser_arguments { 1, arguments.argv, argument_strings };
#if defined(LADYBIRD_BINARY_PATH)
    auto application = TRY(Ladybird::Application::create(browser_arguments, LADYBIRD_BINARY_PATH));
#else
    auto application = TRY(Ladybird::Application::create(browser_arguments));
#endif

    TestSuite::the().set_cleanup_after_each_test(close_windows_left_open);
    auto result = TestSuite::the().main(arguments.argv[0], arguments.strings);
    TestSuite::release();
    return result != 0;
}

}
