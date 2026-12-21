/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <UI/Qt/MacWindow.h>

#include <QApplication>
#include <QWidget>

#import <AppKit/AppKit.h>

namespace Ladybird {

void make_appkit_window_first_responder(QWidget& widget)
{
    if (QGuiApplication::platformName() != "cocoa")
        return;
    auto* window_widget = widget.window();
    if (!window_widget)
        return;

    auto* view = appkit_view_of(*window_widget);
    if (!view)
        return;

    auto* window = view.window;
    if (!window)
        return;

    [window makeFirstResponder:view];
}

// Qt takes a popup's window as the focused one once a native view inside it becomes first responder. AppKit keeps the
// popup's parent as the key window meanwhile. So when the popup closes, AppKit has no change to report, and Qt is left
// without a focused window. The view of the key window takes first responder again, which Qt reports as its focus.
void give_qt_focus_to_key_appkit_window(QWidget& widget)
{
    auto* window_widget = widget.window();
    auto* view = window_widget ? appkit_view_of(*window_widget) : nil;
    if (!view || !view.window.isKeyWindow || QGuiApplication::focusWindow())
        return;
    [view.window makeFirstResponder:nil];
    [view.window makeFirstResponder:view];
}

// A window that is its own first responder passes key events on to the key equivalents of the menus, which Qt sends
// back to the window, until the stack overflows. So whenever a key event reaches a key window that's its own first
// responder while Qt's focus is in it, its view takes the keyboard back before AppKit dispatches the event.
void install_appkit_first_responder_repair()
{
    if (QGuiApplication::platformName() != "cocoa")
        return;
    [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown
                                          handler:^NSEvent*(NSEvent* event) {
                                              auto* window = NSApp.keyWindow;
                                              if (!window || window.firstResponder != window)
                                                  return event;
                                              auto* focus_widget = QApplication::focusWidget();
                                              auto* window_widget = focus_widget ? focus_widget->window() : nullptr;
                                              auto* view = window_widget ? appkit_view_of(*window_widget) : nil;
                                              if (view && view.window == window)
                                                  [window makeFirstResponder:view];
                                              return event;
                                          }];
}

}
