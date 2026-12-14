/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <UI/Qt/MacWindow.h>
#include <UI/Qt/PageHost.h>
#include <UI/Qt/WebContentView.h>

#include <QChildEvent>
#include <QPointer>
#include <qpa/qwindowsysteminterface.h>

#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>

namespace Ladybird {

// NB: Qt moves the cursor by posting a synthetic mouse event, which macOS drops unless the user lets the browser control
//     the computer. A warp needs no such permission. It holds the cursor still for a moment, unless the mouse and the
//     cursor are joined again right after.
void WebContentView::warp_cursor(QPoint global_position)
{
    CGWarpMouseCursorPosition(CGPointMake(global_position.x(), global_position.y()));
    CGAssociateMouseAndMouseCursorPosition(true);
}

// NB: The cursor is detached from the mouse, so that it stays over the view however far the pointer moves, and AppKit
//     still reports how far the pointer moves, in points.
void WebContentView::hold_cursor_for_pointer_lock()
{
    if (m_pointer_lock_event_monitor)
        return;
    CGAssociateMouseAndMouseCursorPosition(false);
    QPointer<WebContentView> view = this;
    auto mask = NSEventMaskMouseMoved | NSEventMaskLeftMouseDragged | NSEventMaskRightMouseDragged | NSEventMaskOtherMouseDragged;
    id monitor = [NSEvent addLocalMonitorForEventsMatchingMask:mask
                                                       handler:^NSEvent*(NSEvent* event) {
                                                           if (event.deltaX == 0 && event.deltaY == 0)
                                                               return event;
                                                           // NB: The presses and releases that came before this move wait in Qt's queue, and go
                                                           //     to the page before it.
                                                           QWindowSystemInterface::flushWindowSystemEvents();
                                                           if (view && view->pointer_is_locked())
                                                               view->send_locked_pointer_move({ event.deltaX, event.deltaY });
                                                           return event;
                                                       }];
    m_pointer_lock_event_monitor = [monitor retain];
}

void WebContentView::release_cursor_from_pointer_lock()
{
    if (!m_pointer_lock_event_monitor)
        return;
    id monitor = static_cast<id>(m_pointer_lock_event_monitor);
    m_pointer_lock_event_monitor = nullptr;
    [NSEvent removeMonitor:monitor];
    [monitor release];
    CGAssociateMouseAndMouseCursorPosition(true);
}

void WebContentView::track_scroll_gesture_as_swipe(Web::MouseEvent const& wheel_event, u64 appkit_gesture)
{
    auto* scroll_event = static_cast<NSEvent*>(latest_appkit_scroll_event_of_fingers_in(appkit_gesture));
    if (!scroll_event || !NSEvent.isSwipeTrackingFromScrollEventsEnabled)
        return;

    // The step the page answered for says which way the swipe goes, as the fingers may have turned around since.
    bool swipes_back = wheel_event.wheel_delta_x < 0;
    if (swipes_back ? !can_navigate_back() : !can_navigate_forward())
        return;

    // AppKit keeps the rest of the gesture's scroll events to itself, so nothing else ends the gesture for the
    // compositor.
    auto gesture_end = wheel_event.clone_without_browser_data();
    gesture_end.wheel_delta_x = 0;
    gesture_end.wheel_delta_y = 0;
    gesture_end.wheel_tick_120ths_x = 0;
    gesture_end.wheel_tick_120ths_y = 0;
    gesture_end.scroll_gesture_phase = Web::ScrollGesturePhase::Ended;
    enqueue_input_event(AK::move(gesture_end));

    // The swipe navigates if the indicator is all the way in when the fingers lift, rather than when AppKit finds that
    // it succeeded, which it does for a quick flick however short it is and not for a slow swipe that went far enough.
    // The indicator follows how far the fingers moved either way since it last stopped at either end, so it starts
    // going back out as soon as the fingers turn around.
    static constexpr qreal gesture_amount_to_navigate = 0.3;

    QPointer<WebContentView> view = this;
    __block bool fingers_lifted = false;
    __block qreal progress = 0;
    __block qreal last_gesture_amount = 0;
    [scroll_event trackSwipeEventWithOptions:NSEventSwipeTrackingLockDirection | NSEventSwipeTrackingClampGestureAmount
                    dampenAmountThresholdMin:swipes_back ? 0 : -1
                                         max:swipes_back ? 1 : 0
                                usingHandler:^(CGFloat gesture_amount, NSEventPhase phase, BOOL is_complete, BOOL*) {
                                    if (!view || fingers_lifted)
                                        return;
                                    auto* page_host = view->is_shown_by_page_host() ? view->page_host() : nullptr;
                                    auto gesture_amount_moved = AK::abs(gesture_amount) - last_gesture_amount;
                                    last_gesture_amount = AK::abs(gesture_amount);
                                    progress = clamp(progress + gesture_amount_moved / gesture_amount_to_navigate, 0., 1.);
                                    if (phase != NSEventPhaseEnded && phase != NSEventPhaseCancelled && !is_complete) {
                                        if (page_host)
                                            page_host->show_swipe_indicator(swipes_back, progress);
                                        return;
                                    }
                                    fingers_lifted = true;
                                    if (progress == 1) {
                                        if (page_host)
                                            page_host->confirm_swipe_indicator();
                                        view->traverse_the_history_by_delta(swipes_back ? -1 : 1);
                                    } else if (page_host) {
                                        page_host->hide_swipe_indicator(swipes_back);
                                    }
                                }];
}

// The page layer lies under the view's native view, so the view shows nothing of its own while that layer shows its
// page. The view paints on screen then, so Qt neither paints it into the window's backing store nor copies it into a
// backing store of the view's own native view: on every step of a window resize, that is a fill and a copy of the whole
// view into freshly allocated surfaces. Once made, that backing store of the native view stays for as long as the view,
// and what Qt last painted into it would lie over the page, so the layer that shows it is transparent meanwhile. Qt
// paints the view only while the page layer does not show its page: while its page host shows another view, and while
// an overlay, which Qt paints into the view, hides the layer.
void WebContentView::update_whether_qt_paints_view()
{
    bool page_layer_shows_page_of_view = is_shown_by_page_host() && m_page_host->page_layer_covers_widget();
    if (auto* layer_that_qt_paints_view_into = static_cast<CALayer*>(appkit_content_layer(*this))) {
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        layer_that_qt_paints_view_into.opacity = page_layer_shows_page_of_view ? 0 : 1;
        [CATransaction commit];
    }
    if (testAttribute(Qt::WA_PaintOnScreen) == page_layer_shows_page_of_view)
        return;
    setAttribute(Qt::WA_PaintOnScreen, page_layer_shows_page_of_view);
    // What Qt last painted of the view is from before the layer showed its page. Painting now puts the view as it is
    // into the same window update in which the layer stops showing it.
    if (!page_layer_shows_page_of_view)
        repaint();
}

// The view paints nothing on screen. QWidget's own version returns no engine either, but warns.
QPaintEngine* WebContentView::paintEngine() const
{
    return nullptr;
}

// Qt gives each child of a widget that paints on screen a native view of its own, which would stack the overlays and
// the dialog above the page layer, showing whatever lies under them in the window's backing store. They stay painted
// into this view's native view instead, as while Qt paints the view. A child that wants a native view asks for one in
// its own constructor, after this.
void WebContentView::childEvent(QChildEvent* event)
{
    WebContentViewBase::childEvent(event);
    if (!event->added() || !testAttribute(Qt::WA_PaintOnScreen) || !event->child()->isWidgetType())
        return;
    auto* child = static_cast<QWidget*>(event->child());
    if (!child->isWindow() && !child->testAttribute(Qt::WA_WState_Created))
        child->setAttribute(Qt::WA_NativeWindow, false);
}

}
