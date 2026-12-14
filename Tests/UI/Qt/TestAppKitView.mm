/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <UI/Qt/MacWindow.h>

#include <QApplication>
#include <QWidget>
#include <QWindow>

TEST_CASE(appkit_lookups_leave_a_destroyed_platform_window_alone)
{
    QApplication::setAttribute(Qt::AA_PluginApplication);
    qputenv("QT_QPA_PLATFORM", "cocoa");
    int argc = 1;
    char name[] = "TestAppKitView";
    char* argv[] = { name, nullptr };
    QApplication application(argc, argv);

    struct Widget : QWidget {
        using QWidget::create;
    } widget;
    widget.create();
    auto* window = widget.windowHandle();
    VERIFY(window && window->handle());
    EXPECT(Ladybird::appkit_view_of(widget));

    window->destroy();
    VERIFY(widget.windowHandle() == window && !window->handle());
    auto const id_after_destroy = widget.internalWinId();
    EXPECT(!Ladybird::appkit_view_of(widget));
    EXPECT(!Ladybird::appkit_display_id_for_window(widget).has_value());
    EXPECT(!Ladybird::appkit_window_screen_high_dynamic_range_headroom(widget).has_value());
    Ladybird::reapply_appkit_window_control_offsets(widget);
    EXPECT_EQ(widget.windowHandle(), window);
    EXPECT(!window->handle());
    EXPECT_EQ(widget.internalWinId(), id_after_destroy);
}
