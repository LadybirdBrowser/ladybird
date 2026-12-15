/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <UI/Qt/PasskeyPopover.h>

#include <QApplication>
#include <QElapsedTimer>

using Ladybird::PasskeyPopover;

static void wait_until(Function<bool()> condition)
{
    QElapsedTimer timer;
    timer.start();
    while (!condition() && timer.elapsed() < 2000)
        QApplication::processEvents(QEventLoop::AllEvents, 10);
}

TEST_CASE(a_prompt_closed_for_another_window_comes_back_if_that_window_is_not_activated)
{
    QWidget window;
    window.show();
    window.activateWindow();
    wait_until([&] { return window.isActiveWindow(); });

    PasskeyPopover popover(&window);
    auto is_answered = false;
    popover.show_choice(WebView::PasskeyChoiceKind::Account, "example.com", { "Passkey"_utf16 }, [&](auto) { is_answered = true; });
    EXPECT(popover.isVisible());
    popover.close_for_other_window();
    EXPECT(!popover.isVisible());

    // The offscreen platform does not give the focus back to the window as a popup closes.
    window.activateWindow();
    wait_until([&] { return popover.isVisible(); });
    EXPECT(popover.isVisible());
    EXPECT(!is_answered);
    popover.dismiss();
}
