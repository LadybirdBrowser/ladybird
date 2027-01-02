/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <UI/Qt/MacWindow.h>

#include <AK/ScopeGuard.h>
#include <AK/Vector.h>
#include <LibGfx/Color.h>
#include <LibGfx/Point.h>
#include <LibGfx/Size.h>
#include <QAbstractNativeEventFilter>
#include <QApplication>
#include <QColor>
#include <QCoreApplication>
#include <QCursor>
#include <QDialog>
#include <QDrag>
#include <QEnterEvent>
#include <QGuiApplication>
#include <QMargins>
#include <QMetaObject>
#include <QMouseEvent>
#include <QPointer>
#include <QTimer>
#include <QWheelEvent>
#include <QWidget>
#include <QWindow>
#include <UI/Qt/Application.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/WebContentView.h>
#include <qpa/qplatformwindow_p.h>
#include <qpa/qwindowsysteminterface.h>

#import <Cocoa/Cocoa.h>
#import <IOSurface/IOSurface.h>
#import <QuartzCore/QuartzCore.h>
#import <UI/Qt/DictionaryLookup.h>
#import <dlfcn.h>
#import <objc/runtime.h>

// This needs AppKit's types to be declared first.
#include <QtGui/private/qapplekeymapper_p.h>

@interface LadybirdWindowControlOffsetObserver : NSObject
{
    int m_x_offset;
    int m_y_offset;
    int m_slide_offset;
    NSButton* m_buttons[3];
    NSPoint m_target_origins[3];
    bool m_update_scheduled;
    bool m_is_applying_offset;
}

- (instancetype)initWithWindow:(NSWindow*)window xOffset:(int)x_offset yOffset:(int)y_offset;
- (void)applyWindowControlOffsets;
- (void)setSlideOffset:(int)slide_offset;
- (void)updateTargetOriginForButton:(NSButton*)button;
- (void)scheduleWindowControlOffsetUpdate:(NSButton*)button;
- (void)windowControlFrameDidChange:(NSNotification*)notification;
- (void)windowDidResize:(NSNotification*)notification;

@end

@implementation LadybirdWindowControlOffsetObserver

- (instancetype)initWithWindow:(NSWindow*)window xOffset:(int)x_offset yOffset:(int)y_offset
{
    self = [super init];
    if (!self)
        return nil;

    m_x_offset = x_offset;
    m_y_offset = y_offset;

    [NSNotificationCenter.defaultCenter addObserver:self selector:@selector(windowDidResize:) name:NSWindowDidResizeNotification object:window];

    // NB: Lay out the title bar now, so the controls are in their default place to offset them from, and move them
    //     right away. Before a window is first shown, this keeps it from ever appearing with its controls unmoved.
    [window.contentView.superview layoutSubtreeIfNeeded];

    constexpr NSWindowButton button_types[] = { NSWindowCloseButton, NSWindowMiniaturizeButton, NSWindowZoomButton };
    for (size_t i = 0; i < std::size(button_types); ++i) {
        auto* button = [window standardWindowButton:button_types[i]];
        m_buttons[i] = [button retain];
        button.postsFrameChangedNotifications = YES;
        [NSNotificationCenter.defaultCenter addObserver:self selector:@selector(windowControlFrameDidChange:) name:NSViewFrameDidChangeNotification object:button];
        [self updateTargetOriginForButton:button];
    }
    [self applyWindowControlOffsets];

    return self;
}

- (void)dealloc
{
    [NSNotificationCenter.defaultCenter removeObserver:self];
    for (auto* button : m_buttons)
        [button release];
    [super dealloc];
}

- (void)applyWindowControlOffsets
{
    m_is_applying_offset = true;
    for (size_t i = 0; i < std::size(m_buttons); ++i)
        [m_buttons[i] setFrameOrigin:NSMakePoint(m_target_origins[i].x + m_slide_offset, m_target_origins[i].y)];
    [m_buttons[0].superview updateTrackingAreas];
    m_is_applying_offset = false;
    m_update_scheduled = false;
}

- (void)setSlideOffset:(int)slide_offset
{
    if (m_slide_offset == slide_offset)
        return;
    m_slide_offset = slide_offset;
    [self applyWindowControlOffsets];
}

- (void)updateTargetOriginForButton:(NSButton*)button
{
    for (size_t i = 0; i < std::size(m_buttons); ++i) {
        if (m_buttons[i] != button)
            continue;

        auto origin = button.frame.origin;
        origin.x += m_x_offset;
        origin.y -= m_y_offset;
        m_target_origins[i] = origin;
        break;
    }
}

- (void)scheduleWindowControlOffsetUpdate:(NSButton*)button
{
    [self updateTargetOriginForButton:button];

    if (m_update_scheduled)
        return;

    // NB: AppKit ignores frame changes made while its titlebar layout is in progress.
    //     Apply the offset after that layout pass returns to the main event loop.
    m_update_scheduled = true;
    dispatch_async(dispatch_get_main_queue(), ^{
        [self applyWindowControlOffsets];
    });
}

- (void)windowControlFrameDidChange:(NSNotification*)notification
{
    if (m_is_applying_offset)
        return;
    [self scheduleWindowControlOffsetUpdate:notification.object];
}

- (void)windowDidResize:(NSNotification*)notification
{
    [self applyWindowControlOffsets];
}

@end

@interface LadybirdShadowView : NSView
@end

@implementation LadybirdShadowView

- (NSView*)hitTest:(NSPoint)point
{
    return nil;
}

@end

namespace Ladybird {

static NSEvent* s_latest_window_drag_event;
static NSInteger s_last_pressure_stage;

static bool is_window_drag_on_gesture_enabled()
{
    return [[NSUserDefaults standardUserDefaults] boolForKey:@"NSWindowShouldDragOnGesture"];
}

static bool is_appkit_event_type(QByteArray const& event_type)
{
    return event_type == QByteArrayLiteral("NSEvent")
        || event_type == QByteArrayLiteral("mac_generic_NSEvent");
}

static bool is_window_drag_event(NSEvent* event)
{
    if (!event)
        return false;

    switch (event.type) {
    case NSEventTypeLeftMouseDown:
    case NSEventTypeLeftMouseDragged:
        return true;
    default:
        return false;
    }
}

static bool should_start_window_drag_for_gesture(NSEvent* event)
{
    if (!event || event.type != NSEventTypeLeftMouseDown)
        return false;

    if (!is_window_drag_on_gesture_enabled())
        return false;

    auto modifier_flags = event.modifierFlags & NSEventModifierFlagDeviceIndependentFlagsMask;
    if ((modifier_flags & (NSEventModifierFlagCommand | NSEventModifierFlagControl)) != (NSEventModifierFlagCommand | NSEventModifierFlagControl))
        return false;

    auto* window = event.window;
    if (!window || !window.isMovable || (window.styleMask & NSWindowStyleMaskFullScreen))
        return false;

    return true;
}

NSView* appkit_view_of(QWidget& widget)
{
    if (QGuiApplication::platformName() != "cocoa")
        return nil;
    auto* window = widget.windowHandle();
    if (!window || !window->handle())
        return nil;
    return reinterpret_cast<NSView*>(window->winId());
}

static NSPoint widget_position_to_ns_point(QWidget& widget, Gfx::IntPoint position)
{
    auto* view = appkit_view_of(widget);
    if (!view)
        return {};

    auto device_pixel_ratio = widget.devicePixelRatioF();
    auto point = NSMakePoint(position.x() / device_pixel_ratio, position.y() / device_pixel_ratio);
    if (![view isFlipped])
        point.y = NSHeight(view.bounds) - point.y;
    return point;
}

static Optional<QPointF> widget_point_at(QWidget& widget, NSPoint location_in_window)
{
    auto* view = appkit_view_of(widget);
    if (!view)
        return {};

    auto point = [view convertPoint:location_in_window fromView:nil];
    if (![view isFlipped])
        point.y = NSHeight(view.bounds) - point.y;
    return QPointF { point.x, point.y };
}

static Optional<Gfx::IntPoint> widget_position_at(QWidget& widget, NSPoint location_in_window)
{
    auto point = widget_point_at(widget, location_in_window);
    if (!point.has_value())
        return {};

    auto device_pixel_ratio = widget.devicePixelRatioF();
    return Gfx::IntPoint {
        static_cast<int>(point->x() * device_pixel_ratio),
        static_cast<int>(point->y() * device_pixel_ratio),
    };
}

static WebContentView* web_content_view_at(NSWindow* window, NSPoint location_in_window)
{
    auto* content_view = window.contentView;
    if (!content_view)
        return nullptr;

    auto point = [content_view convertPoint:location_in_window fromView:nil];
    for (auto* view = [content_view hitTest:point]; view; view = view.superview) {
        auto* widget = QWidget::find(reinterpret_cast<WId>(view));
        if (!widget)
            continue;
        if (auto* web_content_view = qobject_cast<WebContentView*>(widget))
            return web_content_view;
    }

    return nullptr;
}

static bool look_up_selected_text_at(NSWindow* window, NSPoint location_in_window)
{
    auto* view = web_content_view_at(window, location_in_window);
    if (!view)
        return false;

    auto position = widget_position_at(*view, location_in_window);
    if (!position.has_value())
        return false;

    return view->look_up_selected_text_at(*position);
}

static bool perform_force_click_look_up(NSEvent* event)
{
    if (!event || event.type != NSEventTypePressure)
        return false;

    auto stage = event.stage;
    auto should_look_up = s_last_pressure_stage == 1
        && stage == 2
        && [[NSUserDefaults standardUserDefaults] integerForKey:@"com.apple.trackpad.forceClick"] == 1;
    s_last_pressure_stage = stage;
    if (!should_look_up || !event.window)
        return false;
    return look_up_selected_text_at(event.window, event.locationInWindow);
}

static void (*s_original_quick_look_with_event)(id, SEL, NSEvent*);

// AppKit asks a view to show a definition with quickLookWithEvent: for the trackpad's Look Up tap and for
// Control-Command-D, the system's Look Up shortcut, which never reaches the event filter as a key event. Qt's views leave
// it to NSView. The word looked up is the one under the mouse pointer.
static void qt_view_quick_look_with_event(NSView* self, SEL selector, NSEvent* event)
{
    if (auto* window = self.window; window && look_up_selected_text_at(window, window.mouseLocationOutsideOfEventStream))
        return;
    s_original_quick_look_with_event(self, selector, event);
}

static void handle_quick_look_in_qt_views()
{
    auto* view_class = NSClassFromString(@"QNSView");
    if (!view_class)
        return;

    auto* selector = @selector(quickLookWithEvent:);
    auto* method = class_getInstanceMethod(view_class, selector);
    if (!method)
        return;

    s_original_quick_look_with_event = reinterpret_cast<void (*)(id, SEL, NSEvent*)>(method_getImplementation(method));
    // NB: Adding the method leaves NSView's own implementation alone, for the views that aren't Qt's.
    if (!class_addMethod(view_class, selector, reinterpret_cast<IMP>(qt_view_quick_look_with_event), method_getTypeEncoding(method)))
        method_setImplementation(method, reinterpret_cast<IMP>(qt_view_quick_look_with_event));
}

static bool background_windows_ignore_pointer()
{
    // NB: This is on by default.
    return !Application::has_settings() || Application::settings().config_variable_as_bool(WebView::ConfigVariableID::IgnorePointerInBackgroundWindows);
}

static QWidget* native_widget_at(NSWindow* window, NSPoint location_in_window)
{
    auto* content_view = window.contentView;
    if (!content_view)
        return nullptr;

    auto point = [content_view convertPoint:location_in_window fromView:nil];
    for (auto* view = [content_view hitTest:point]; view; view = view.superview) {
        if (auto* widget = QWidget::find(reinterpret_cast<WId>(view)))
            return widget;
    }
    return nullptr;
}

static QPointer<QWindow> s_window_under_mouse_while_inactive;

// Qt ignores mouse movement while Ladybird is inactive. Where windows in the background react to the pointer, Qt hears
// of the movement here, as it does of that over an active window.
static void pass_mouse_movement_to_qt_while_inactive(NSEvent* event)
{
    if (NSApp.active) {
        s_window_under_mouse_while_inactive = nullptr;
        return;
    }

    if (event.type == NSEventTypeMouseExited) {
        auto window = s_window_under_mouse_while_inactive;
        if (!window)
            return;
        auto* native_widget = QWidget::find(window->winId());
        if (native_widget && event.window != appkit_view_of(*native_widget).window)
            return;
        s_window_under_mouse_while_inactive = nullptr;
        QWindowSystemInterface::handleLeaveEvent(window);
        return;
    }

    if (event.type != NSEventTypeMouseMoved || !event.window)
        return;

    auto* native_widget = native_widget_at(event.window, event.locationInWindow);
    auto* window = native_widget ? native_widget->windowHandle() : nullptr;
    auto point = window ? widget_point_at(*native_widget, event.locationInWindow) : Optional<QPointF> {};
    if (!point.has_value())
        return;
    auto global_point = native_widget->mapToGlobal(*point);

    if (window != s_window_under_mouse_while_inactive) {
        QWindowSystemInterface::handleEnterLeaveEvent(window, s_window_under_mouse_while_inactive, *point, global_point);
        s_window_under_mouse_while_inactive = window;
    }
    auto modifiers = QAppleKeyMapper::fromCocoaModifiers(event.modifierFlags);
    QWindowSystemInterface::handleMouseEvent(window, *point, global_point, Qt::NoButton, Qt::NoButton, QEvent::MouseMove, modifiers);
}

static QPointer<WebContentView> s_view_following_mouse_while_inactive;

// Qt ignores mouse movement while Ladybird is inactive, so it is passed on here to a view that follows it anyway.
static void follow_mouse_while_inactive(NSEvent* event)
{
    if (!event)
        return;
    if (!background_windows_ignore_pointer()) {
        pass_mouse_movement_to_qt_while_inactive(event);
        return;
    }
    if (NSApp.active)
        return;

    if (event.type == NSEventTypeMouseExited) {
        auto view = s_view_following_mouse_while_inactive;
        if (!view || event.window != appkit_view_of(*view).window)
            return;
        s_view_following_mouse_while_inactive = nullptr;
        QEvent leave_event { QEvent::Leave };
        QCoreApplication::sendEvent(view, &leave_event);
        return;
    }

    if (event.type != NSEventTypeMouseMoved)
        return;

    auto* view = event.window ? web_content_view_at(event.window, event.locationInWindow) : nullptr;
    if (!view || !view->follows_mouse_while_inactive())
        return;
    auto point = widget_point_at(*view, event.locationInWindow);
    if (!point.has_value())
        return;

    s_view_following_mouse_while_inactive = view;
    QMouseEvent move_event { QEvent::MouseMove, *point, view->mapToGlobal(*point), Qt::NoButton, Qt::NoButton, Qt::NoModifier };
    QCoreApplication::sendEvent(view, &move_event);
}

// Popups, tool windows and the like are part of the window they belong to, and never in the background themselves.
static bool can_be_in_background(Qt::WindowType type)
{
    return type == Qt::Window || type == Qt::Dialog;
}

// AppKit asks this of the view under a press that brings its window forward. Only a press that moves the window does
// anything else.
static bool accepts_first_mouse(NSView* view, NSEvent* event)
{
    if (!event || event.type != NSEventTypeLeftMouseDown)
        return true;
    if (!background_windows_ignore_pointer())
        return true;
    auto* widget = QWidget::find(reinterpret_cast<WId>(view));
    if (!widget || !can_be_in_background(widget->window()->windowType()))
        return true;
    auto point = widget_point_at(*widget, event.locationInWindow);
    if (!point.has_value())
        return true;

    // Qt looks for the widget a press goes to from the top of the window, past native widgets that take no mouse events.
    auto* top_level = widget->window();
    auto position = widget->mapTo(top_level, point->toPoint());
    auto* pressed_widget = top_level->childAt(position);
    if (!pressed_widget)
        return left_press_moves_window(*top_level, position);
    return left_press_moves_window(*pressed_widget, pressed_widget->mapFrom(top_level, position));
}

static bool s_first_mouse_down_was_refused = false;

static void refuse_first_mouse_in_qt_views()
{
    auto view_class = NSClassFromString(@"QNSView");
    if (!view_class)
        return;
    auto selector = @selector(acceptsFirstMouse:);
    auto* method = class_getInstanceMethod(view_class, selector);
    if (!method)
        return;

    auto original_accepts_first_mouse = reinterpret_cast<BOOL (*)(id, SEL, NSEvent*)>(method_getImplementation(method));
    auto implementation = imp_implementationWithBlock(^BOOL(NSView* receiver, NSEvent* event) {
        if (!original_accepts_first_mouse(receiver, selector, event))
            return NO;
        if (accepts_first_mouse(receiver, event))
            return YES;
        s_first_mouse_down_was_refused = true;
        return NO;
    });
    method_setImplementation(method, implementation);
}

// AppKit still sends the drags and the release of a press it kept from a view, which Qt would take for a click's.
static bool is_rest_of_refused_first_click(NSEvent* event)
{
    if (!s_first_mouse_down_was_refused)
        return false;
    switch (event.type) {
    case NSEventTypeLeftMouseDown:
        s_first_mouse_down_was_refused = false;
        return false;
    case NSEventTypeLeftMouseDragged:
        return true;
    case NSEventTypeLeftMouseUp:
        s_first_mouse_down_was_refused = false;
        return true;
    default:
        return false;
    }
}

static bool is_in_background(QWindow const& window)
{
    auto const* top_level = &window;
    while (auto const* parent = top_level->parent())
        top_level = parent;
    return can_be_in_background(top_level->type()) && !top_level->isActive();
}

// Qt keeps the pointer from the windows of an inactive application only. A window behind another of Ladybird's is in
// the background too.
class LadybirdBackgroundWindowPointerFilter final : public QObject {
public:
    AK_ALLOC_WITH_KMALLOC;

    LadybirdBackgroundWindowPointerFilter()
    {
        connect(qGuiApp, &QGuiApplication::focusWindowChanged, this, [] {
            if (!background_windows_ignore_pointer())
                return;
            leave_windows_in_background();
            enter_window_under_pointer();
        });
    }

    virtual bool eventFilter(QObject* watched, QEvent* event) override
    {
        if (event->type() != QEvent::Enter && event->type() != QEvent::Leave && event->type() != QEvent::MouseMove)
            return false;
        if (!watched->isWindowType())
            return false;
        // Qt has a window that the pointer leaves for a child window send the enter to the child's widgets itself.
        // The leave that tells a window it went to the background is not from the system.
        if (event->type() == QEvent::Leave && !event->spontaneous())
            return false;
        // A drag goes on over whatever it reaches.
        if (event->type() == QEvent::MouseMove && static_cast<QMouseEvent&>(*event).buttons() != Qt::NoButton)
            return false;
        return background_windows_ignore_pointer() && is_in_background(static_cast<QWindow&>(*watched));
    }

    static void leave_windows_in_background()
    {
        for (auto* top_level : QApplication::topLevelWidgets()) {
            auto* top_level_window = top_level->windowHandle();
            if (!top_level->underMouse() || !top_level_window || !is_in_background(*top_level_window))
                continue;

            // The widgets under the pointer are each other's ancestors. The window of the innermost native one hears
            // of the leave, and tells the rest.
            auto* window_to_leave = top_level_window;
            int depth_of_window_to_leave = 0;
            for (auto* widget : top_level->findChildren<QWidget*>()) {
                if (!widget->underMouse() || !widget->internalWinId() || widget->window() != top_level)
                    continue;
                int depth = 0;
                for (auto* ancestor = widget->parentWidget(); ancestor; ancestor = ancestor->parentWidget())
                    depth++;
                if (depth > depth_of_window_to_leave && widget->windowHandle()) {
                    window_to_leave = widget->windowHandle();
                    depth_of_window_to_leave = depth;
                }
            }

            QEvent leave_event { QEvent::Leave };
            QCoreApplication::sendEvent(window_to_leave, &leave_event);
        }
    }

private:
    // The pointer may rest over a window that comes forward, and no move follows to say that it is there.
    static void enter_window_under_pointer()
    {
        auto position = QCursor::pos();
        auto* widget = QApplication::widgetAt(position);
        if (!widget || widget->underMouse())
            return;
        auto* native_widget = widget->internalWinId() ? widget : widget->nativeParentWidget();
        auto* window = native_widget ? native_widget->windowHandle() : nullptr;
        if (!window || is_in_background(*window))
            return;

        QEnterEvent enter_event { native_widget->mapFromGlobal(QPointF { position }), native_widget->window()->mapFromGlobal(QPointF { position }), QPointF { position } };
        QCoreApplication::sendEvent(window, &enter_event);
    }
};

void appkit_background_window_pointer_setting_changed()
{
    if (background_windows_ignore_pointer())
        LadybirdBackgroundWindowPointerFilter::leave_windows_in_background();
}

// AppKit reports no more than whether a scroll event ends the fingers' part of a gesture, but the HID event behind it
// says whether momentum follows. The functions that read it are private, so they are looked up rather than linked.
static bool appkit_scroll_momentum_will_begin(NSEvent* event)
{
    using CopyIOHIDEventFunction = CFTypeRef (*)(CGEventRef);
    using GetScrollMomentumFunction = u8 (*)(CFTypeRef);
    static auto copy_iohid_event = reinterpret_cast<CopyIOHIDEventFunction>(dlsym(RTLD_DEFAULT, "CGEventCopyIOHIDEvent"));
    static auto get_scroll_momentum = reinterpret_cast<GetScrollMomentumFunction>(dlsym(RTLD_DEFAULT, "IOHIDEventGetScrollMomentum"));
    static constexpr u8 scroll_momentum_will_begin = 1 << 3;

    if (!copy_iohid_event || !get_scroll_momentum || !event.CGEvent)
        return false;
    auto iohid_event = copy_iohid_event(event.CGEvent);
    if (!iohid_event)
        return false;
    ScopeGuard release_iohid_event = [&] { CFRelease(iohid_event); };
    return (get_scroll_momentum(iohid_event) & scroll_momentum_will_begin) != 0;
}

struct RecordedAppKitScrollMomentumTransition {
    u64 timestamp_in_milliseconds { 0 };
    AppKitScrollMomentumTransition transition;
};
static Vector<RecordedAppKitScrollMomentumTransition> s_recorded_appkit_scroll_momentum_transitions;

// Qt delivers a wheel event after AppKit dispatched the scroll event it came from, and stamps it with that event's
// time in milliseconds.
static u64 qt_timestamp_for_appkit_event(NSEvent* event)
{
    return static_cast<u64>(event.timestamp * 1000);
}

static void record_appkit_scroll_momentum_transition(NSEvent* event)
{
    if (event.type != NSEventTypeScrollWheel)
        return;

    Optional<AppKitScrollMomentumTransition> transition;
    if (event.momentumPhase == NSEventPhaseBegan)
        transition = AppKitScrollMomentumTransition::Began;
    else if (event.phase == NSEventPhaseEnded && event.momentumPhase == NSEventPhaseNone && appkit_scroll_momentum_will_begin(event))
        transition = AppKitScrollMomentumTransition::WillBegin;
    if (!transition.has_value())
        return;

    static constexpr size_t maximum_recorded_transitions = 8;
    if (s_recorded_appkit_scroll_momentum_transitions.size() == maximum_recorded_transitions)
        s_recorded_appkit_scroll_momentum_transitions.remove(0);
    s_recorded_appkit_scroll_momentum_transitions.append({
        .timestamp_in_milliseconds = qt_timestamp_for_appkit_event(event),
        .transition = transition.value(),
    });
}

// Qt makes a ScrollEnd of the lift, unless it saw the momentum coming, and a ScrollBegin of the momentum's first event,
// unless it did. The fingers' last step can share the lift's millisecond, and takes neither.
static bool qt_wheel_event_is_made_of(QWheelEvent const& wheel_event, AppKitScrollMomentumTransition transition)
{
    switch (transition) {
    case AppKitScrollMomentumTransition::WillBegin:
        return wheel_event.phase() == Qt::ScrollEnd;
    case AppKitScrollMomentumTransition::Began:
        return wheel_event.phase() == Qt::ScrollBegin;
    }
    VERIFY_NOT_REACHED();
}

Optional<AppKitScrollMomentumTransition> take_appkit_scroll_momentum_transition_for(QWheelEvent const& wheel_event)
{
    // The transitions recorded before this one went to other windows, or were dropped by Qt.
    auto timestamp = static_cast<u64>(wheel_event.timestamp());
    while (!s_recorded_appkit_scroll_momentum_transitions.is_empty() && s_recorded_appkit_scroll_momentum_transitions.first().timestamp_in_milliseconds < timestamp)
        s_recorded_appkit_scroll_momentum_transitions.remove(0);
    for (size_t index = 0; index < s_recorded_appkit_scroll_momentum_transitions.size(); index++) {
        auto const& recorded = s_recorded_appkit_scroll_momentum_transitions[index];
        if (recorded.timestamp_in_milliseconds > timestamp)
            break;
        if (!qt_wheel_event_is_made_of(wheel_event, recorded.transition))
            continue;
        auto transition = recorded.transition;
        s_recorded_appkit_scroll_momentum_transitions.remove(index);
        return transition;
    }
    return {};
}

// AppKit can only track a swipe from a scroll event of fingers that are still on the touchpad. Qt delivers wheel events
// after AppKit dispatched them, and the page answers later still, so the event has to be kept until then. Each gesture
// is numbered, so that an answer that comes after another gesture began does not take that one over.
static NSEvent* s_latest_scroll_event_of_fingers = nil;
static u64 s_current_scroll_gesture = 0;
static u64 s_current_scroll_gesture_began_at = 0;

static void record_appkit_scroll_event_of_fingers(NSEvent* event)
{
    if (event.type != NSEventTypeScrollWheel)
        return;
    if (event.phase == NSEventPhaseBegan) {
        ++s_current_scroll_gesture;
        s_current_scroll_gesture_began_at = qt_timestamp_for_appkit_event(event);
    }
    bool fingers_are_scrolling = event.phase == NSEventPhaseBegan || event.phase == NSEventPhaseChanged;
    [s_latest_scroll_event_of_fingers release];
    s_latest_scroll_event_of_fingers = fingers_are_scrolling ? [event retain] : nil;
}

// AppKit may have dispatched the scroll events of the next gesture by the time Qt delivers a wheel event, so the wheel
// event's time tells which gesture it is of. Any gesture before the current one will not match a swipe to track.
u64 appkit_scroll_gesture_of(QWheelEvent const& wheel_event)
{
    if (static_cast<u64>(wheel_event.timestamp()) < s_current_scroll_gesture_began_at)
        return s_current_scroll_gesture - 1;
    return s_current_scroll_gesture;
}

void* latest_appkit_scroll_event_of_fingers_in(u64 gesture)
{
    return gesture == s_current_scroll_gesture ? s_latest_scroll_event_of_fingers : nil;
}

class LadybirdAppKitEventCaptureFilter final : public QAbstractNativeEventFilter {
public:
    AK_ALLOC_WITH_KMALLOC;

    virtual bool nativeEventFilter(QByteArray const& event_type, void* message, qintptr*) override
    {
        if (!is_appkit_event_type(event_type))
            return false;

        auto* event = static_cast<NSEvent*>(message);
        follow_mouse_while_inactive(event);
        record_appkit_scroll_momentum_transition(event);
        record_appkit_scroll_event_of_fingers(event);

        if (is_rest_of_refused_first_click(event))
            return true;

        if (perform_force_click_look_up(event))
            return true;

        if (should_start_window_drag_for_gesture(event)) {
            [event.window performWindowDragWithEvent:event];
            return true;
        }

        if (!is_window_drag_event(event))
            return false;

        [s_latest_window_drag_event release];
        s_latest_window_drag_event = [event copy];
        return false;
    }
};

void install_appkit_event_capture()
{
    static auto* filter = new LadybirdAppKitEventCaptureFilter;
    static bool installed = false;
    if (installed)
        return;

    if (auto* application = QCoreApplication::instance()) {
        application->installNativeEventFilter(filter);
        application->installEventFilter(new LadybirdBackgroundWindowPointerFilter);
        handle_quick_look_in_qt_views();
        refuse_first_mouse_in_qt_views();
        installed = true;
    }
}

static NSWindow* appkit_window_for(QWidget& widget)
{
    return appkit_view_of(widget).window;
}

// A popup is a window of its own, placed by what it hangs from when it opens. Dragging that window by its title bar
// never reaches the popup as a press outside it, so the popup would stay open where it was while the window moved away.
// The popup's window is a child window of the window it hangs from while it is shown, so AppKit moves it along. On
// other platforms, starting to move a window is a press outside the popup, which closes it.
class LadybirdAppKitPopupAttachmentFilter final : public QObject {
public:
    AK_ALLOC_WITH_KMALLOC;

    virtual bool eventFilter(QObject* watched, QEvent* event) override
    {
        if (event->type() != QEvent::Show && event->type() != QEvent::Hide)
            return false;
        if (!watched->isWidgetType())
            return false;
        auto& popup = static_cast<QWidget&>(*watched);
        if (popup.windowType() != Qt::Popup || !popup.parentWidget())
            return false;

        if (event->type() == QEvent::Hide) {
            auto* popup_window = appkit_window_for(popup);
            if (auto* parent_window = popup_window.parentWindow)
                [parent_window removeChildWindow:popup_window];
            return false;
        }

        // Qt sends the Show event before applying the popup's geometry to its native window. Attaching it during
        // that event can expose the window with its initial geometry.
        // The menus that every window shares have a parent that is never shown. Its window would appear along with a
        // child window that is pressed, so such a menu hangs from the popup that opened it.
        // NB: Qt sends the Show event before the popup becomes the active one.
        QPointer<QWidget> anchor = popup.parentWidget()->window();
        if (!anchor->isVisible())
            anchor = QApplication::activePopupWidget();

        auto attach_popup = [&popup, anchor] {
            if (!popup.isVisible() || !anchor || !anchor->isVisible())
                return;
            auto* popup_window = appkit_window_for(popup);
            if (!popup_window)
                return;

            // A window can be dragged by its content with a gesture, which would take the popup away from its anchor.
            popup_window.movable = NO;

            auto* parent_window = appkit_window_for(*anchor);
            if (!parent_window || parent_window == popup_window || popup_window.parentWindow == parent_window)
                return;

            if (auto* previous_parent_window = popup_window.parentWindow)
                [previous_parent_window removeChildWindow:popup_window];
            [parent_window addChildWindow:popup_window ordered:NSWindowAbove];
        };

        QMetaObject::invokeMethod(&popup, attach_popup, Qt::QueuedConnection);
        return false;
    }
};

void install_appkit_popup_attachment()
{
    static bool installed = false;
    if (installed)
        return;
    if (auto* application = QCoreApplication::instance()) {
        application->installEventFilter(new LadybirdAppKitPopupAttachmentFilter);
        installed = true;
    }
}

static NSScreen* appkit_screen_of_window(QWidget& widget)
{
    auto* window_widget = widget.window();
    auto* window = window_widget ? appkit_window_for(*window_widget) : nil;
    if (!window)
        return nil;
    auto* screen = window.screen;
    return screen ? screen : NSScreen.mainScreen;
}

Optional<float> appkit_window_screen_high_dynamic_range_headroom(QWidget& widget)
{
    auto* screen = appkit_screen_of_window(widget);
    if (screen == nil || screen.maximumPotentialExtendedDynamicRangeColorComponentValue <= 1.0)
        return {};
    return max(1.f, static_cast<float>(screen.maximumExtendedDynamicRangeColorComponentValue));
}

Function<void()> observe_appkit_screen_parameters_changes(QTimer& timer)
{
    timer.setSingleShot(true);
    QPointer<QTimer> receiver(&timer);
    auto observer = [NSNotificationCenter.defaultCenter addObserverForName:NSApplicationDidChangeScreenParametersNotification
                                                                    object:NSApp
                                                                     queue:NSOperationQueue.mainQueue
                                                                usingBlock:^(NSNotification*) {
                                                                    if (receiver && !receiver->isActive())
                                                                        receiver->start(0);
                                                                }];
    return [observer] { [NSNotificationCenter.defaultCenter removeObserver:observer]; };
}

Optional<u64> appkit_display_id_for_window(QWidget& widget)
{
    auto* screen = appkit_screen_of_window(widget);
    if (screen == nil)
        return {};

    NSNumber* screen_number = screen.deviceDescription[@"NSScreenNumber"];
    if (screen_number == nil)
        return {};
    return static_cast<u64>(screen_number.unsignedLongLongValue);
}

void hide_appkit_window_title(QWidget& widget)
{
    auto* view = appkit_view_of(widget);
    if (!view)
        return;

    auto* window = view.window;
    if (!window)
        return;

    window.titleVisibility = NSWindowTitleHidden;
}

void make_appkit_window_resizable(QWidget& widget)
{
    auto* view = appkit_view_of(widget);
    if (!view || !view.window)
        return;
    view.window.styleMask |= NSWindowStyleMaskResizable;
}

void keep_appkit_window_visible_while_inactive(QWidget& widget)
{
    auto* view = appkit_view_of(widget);
    if (!view || !view.window)
        return;
    view.window.hidesOnDeactivate = NO;
}

void disable_appkit_window_animations(QWidget& widget)
{
    if (QGuiApplication::platformName() != "cocoa")
        return;
    auto* view = appkit_view_of(widget);
    if (!view || !view.window)
        return;
    view.window.animationBehavior = NSWindowAnimationBehaviorNone;
}

void open_appkit_sheet_without_background(QDialog& dialog)
{
    // AppKit puts a visual effect view behind the content of a sheet, even if the window is borderless and clear. It is
    // there by the time this notification is sent, which is before the sheet animates in. Opening the dialog returns
    // only after that animation, so hiding the view then would let it show for a moment.
    id observer = [NSNotificationCenter.defaultCenter addObserverForName:NSWindowWillBeginSheetNotification
                                                                  object:nil
                                                                   queue:nil
                                                              usingBlock:^(NSNotification*) {
                                                                  auto* window = appkit_window_for(dialog);
                                                                  if (!window.isSheet)
                                                                      return;
                                                                  // The browser can open a dialog by itself, which must
                                                                  // not keep the user from quitting or logging out.
                                                                  window.preventsApplicationTerminationWhenModal = NO;
                                                                  for (NSView* view in window.contentView.superview.subviews) {
                                                                      if ([view isKindOfClass:NSVisualEffectView.class])
                                                                          view.hidden = YES;
                                                                  }
                                                              }];
    ScopeGuard remove_observer = [&] { [NSNotificationCenter.defaultCenter removeObserver:observer]; };
    dialog.open();
}

// Qt shows a cursor that a widget sets right away only in the key window. A popup never becomes the key window, so the
// pointing hand over its links would only show once the pointer leaves the popup and comes back.
void show_appkit_link_cursor(bool is_over_link)
{
    if (QGuiApplication::platformName() != "cocoa")
        return;
    if (is_over_link)
        [NSCursor.pointingHandCursor set];
    else
        [NSCursor.arrowCursor set];
}

// A window's corners have a radius of 10 points up to macOS 15, and Ladybird's windows have one of 15 points from macOS 26
// on.
int appkit_window_corner_radius()
{
    return NSProcessInfo.processInfo.operatingSystemVersion.majorVersion >= 26 ? 15 : 10;
}

void ensure_appkit_window_is_exposed(QWidget& widget)
{
    auto* window = widget.windowHandle();
    if (!widget.isVisible() || !window || !window->isVisible() || window->isExposed())
        return;

    // Qt restores a native view's exposed state from its content layer's display callback. A view whose backing layer
    // is already clean can remain unexposed after being shown or raised, causing Qt to route hover events below it.
    // Display the content layer directly: marking the NSView as needing display can leave that callback uncalled.
    auto* layer = static_cast<CALayer*>(appkit_content_layer(widget));
    [layer setNeedsDisplay];
    [layer displayIfNeeded];
}

void set_appkit_window_content_aspect_ratio(QWidget& widget, Gfx::IntSize aspect_ratio)
{
    auto* view = appkit_view_of(widget);
    if (!view || !view.window)
        return;
    view.window.contentAspectRatio = NSMakeSize(aspect_ratio.width(), aspect_ratio.height());
}

static char s_window_control_offset_observer_key;

void offset_appkit_window_controls(QWidget& widget, int x_offset, int y_offset)
{
    auto* view = appkit_view_of(widget);
    if (!view)
        return;

    auto* window = view.window;
    if (!window)
        return;
    if (objc_getAssociatedObject(window, &s_window_control_offset_observer_key))
        return;

    auto* observer = [[LadybirdWindowControlOffsetObserver alloc] initWithWindow:window xOffset:x_offset yOffset:y_offset];
    objc_setAssociatedObject(window, &s_window_control_offset_observer_key, observer, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    [observer release];
}

void reapply_appkit_window_control_offsets(QWidget& widget)
{
    auto* window = appkit_window_for(widget);
    if (!window)
        return;

    LadybirdWindowControlOffsetObserver* observer = objc_getAssociatedObject(window, &s_window_control_offset_observer_key);
    [observer applyWindowControlOffsets];
}

void slide_appkit_window_controls(QWidget& widget, int x_offset)
{
    auto* window = appkit_window_for(widget);
    if (!window)
        return;

    LadybirdWindowControlOffsetObserver* observer = objc_getAssociatedObject(window, &s_window_control_offset_observer_key);
    [observer setSlideOffset:x_offset];
}

bool start_appkit_window_drag(QWidget& widget)
{
    auto* window_widget = widget.window();
    if (!window_widget)
        return false;

    auto* view = appkit_view_of(*window_widget);
    if (!view)
        return false;

    auto* window = view.window;
    if (!window)
        return false;

    auto* current_event = NSApp.currentEvent;
    auto current_event_is_valid = is_window_drag_event(current_event);
    auto current_event_window_matches = current_event_is_valid && current_event.window == window;

    auto* event = current_event_window_matches ? current_event : s_latest_window_drag_event;
    if (!is_window_drag_event(event) || event.window != window)
        return false;

    [window performWindowDragWithEvent:event];
    return true;
}

void raise_window_after_fullscreen_exit(QWidget& window, QWidget& window_leaving_fullscreen)
{
    if (QGuiApplication::platformName() != "cocoa")
        return;
    auto* leaving_window = appkit_window_for(window_leaving_fullscreen);
    if (!leaving_window)
        return;

    QPointer raised_window = &window;
    __block id observer = nil;
    observer = [[NSNotificationCenter.defaultCenter addObserverForName:NSWindowDidExitFullScreenNotification
                                                                object:leaving_window
                                                                 queue:nil
                                                            usingBlock:^(NSNotification*) {
                                                                [NSNotificationCenter.defaultCenter removeObserver:observer];
                                                                [observer autorelease];
                                                                if (raised_window && raised_window->isActiveWindow())
                                                                    raised_window->raise();
                                                            }] retain];
}

Qt::DropAction execute_appkit_tab_drag(QWidget& widget, QDrag& drag)
{
    if (QGuiApplication::platformName() != "cocoa")
        return drag.exec(Qt::MoveAction, Qt::MoveAction);

    auto* view = appkit_view_of(*widget.window());
    auto* window = view.window;
    if (!window)
        return drag.exec(Qt::MoveAction, Qt::MoveAction);

    // Qt's Cocoa backend calls this synchronous AppKit API with slideBack:YES. Dropping outside a tab strip is
    // rejected by AppKit, so exec() waits for the slide-back animation before we can create the detached window.
    // Override only the source window's class, and restore it as soon as this tab drag finishes.
    auto window_class = object_getClass(window);
    auto* selector = @selector(dragImage:at:offset:event:pasteboard:source:slideBack:);
    auto* method = class_getInstanceMethod(window_class, selector);
    if (!method)
        return drag.exec(Qt::MoveAction, Qt::MoveAction);

    // Add an override if the method is inherited, so we don't replace NSWindow's implementation globally.
    class_addMethod(window_class, selector, method_getImplementation(method), method_getTypeEncoding(method));
    method = class_getInstanceMethod(window_class, selector);

    auto original_implementation = method_getImplementation(method);
    auto original_drag_image = reinterpret_cast<void (*)(id, SEL, NSImage*, NSPoint, NSSize, NSEvent*, NSPasteboard*, id, BOOL)>(original_implementation);
    auto implementation = imp_implementationWithBlock(^(NSWindow* receiver, NSImage* image, NSPoint location, NSSize offset, NSEvent* event, NSPasteboard* pasteboard, id source, BOOL slide_back) {
        original_drag_image(receiver, selector, image, location, offset, event, pasteboard, source, receiver == window ? NO : slide_back);
    });
    method_setImplementation(method, implementation);
    ScopeGuard restore_implementation = [&]() {
        method_setImplementation(method, original_implementation);
        imp_removeBlock(implementation);
    };

    return drag.exec(Qt::MoveAction, Qt::MoveAction);
}

void show_appkit_dictionary_lookup(QWidget& widget, WebView::DictionaryLookup const& lookup, Gfx::IntPoint position)
{
    auto* view = appkit_view_of(widget);
    show_dictionary_lookup(view, lookup, widget_position_to_ns_point(widget, position));
}

void* appkit_content_layer(QWidget& widget)
{
    auto* window_handle = widget.windowHandle();
    if (!window_handle || !window_handle->handle())
        return nullptr;
    auto* cocoa_window = window_handle->nativeInterface<QNativeInterface::Private::QCocoaWindow>();
    return cocoa_window ? cocoa_window->contentLayer() : nullptr;
}

static IOSurfaceRef create_chrome_snapshot_surface(IOSurfaceRef window_surface, size_t height)
{
    auto* properties = @{
        (__bridge NSString*)kIOSurfaceWidth : @(IOSurfaceGetWidth(window_surface)),
        (__bridge NSString*)kIOSurfaceHeight : @(height),
        (__bridge NSString*)kIOSurfaceBytesPerRow : @(IOSurfaceGetBytesPerRow(window_surface)),
        (__bridge NSString*)kIOSurfaceBytesPerElement : @(IOSurfaceGetBytesPerElement(window_surface)),
        (__bridge NSString*)kIOSurfacePixelFormat : @(IOSurfaceGetPixelFormat(window_surface)),
    };
    auto* surface = IOSurfaceCreate((__bridge CFDictionaryRef)properties);
    if (!surface)
        return nullptr;

    auto color_space_key = CFSTR("IOSurfaceColorSpace");
    if (auto color_space = IOSurfaceCopyValue(window_surface, color_space_key)) {
        IOSurfaceSetValue(surface, color_space_key, color_space);
        CFRelease(color_space);
    }
    return surface;
}

static bool copy_top_rows_of_surface(IOSurfaceRef from, IOSurfaceRef to, size_t height)
{
    if (IOSurfaceLock(from, kIOSurfaceLockReadOnly, nullptr) != kIOReturnSuccess)
        return false;
    auto locked_to = IOSurfaceLock(to, 0, nullptr) == kIOReturnSuccess;
    if (locked_to) {
        memcpy(IOSurfaceGetBaseAddress(to), IOSurfaceGetBaseAddress(from), min(IOSurfaceGetBytesPerRow(from), IOSurfaceGetBytesPerRow(to)) * height);
        IOSurfaceUnlock(to, 0, nullptr);
    }
    IOSurfaceUnlock(from, kIOSurfaceLockReadOnly, nullptr);
    return locked_to;
}

AppKitWindowChromeSnapshots::AppKitWindowChromeSnapshots(QWidget& window, Function<int()> chrome_height)
    : m_window(window)
    , m_chrome_height(move(chrome_height))
{
    auto* layer = [[CALayer alloc] init];
    layer.opaque = YES;
    m_layer = layer;

    // NB: Core Animation commits at order 2000000, so a repaint normally reaches the screen in one commit with its
    //     snapshot. Core Animation can also ask Qt for a repaint during that commit. Only the second observer then
    //     sees the repaint before the run loop sleeps.
    static constexpr Array<CFIndex, 2> orders { 1999999, 2000001 };
    for (size_t i = 0; i < orders.size(); ++i) {
        auto* observer = CFRunLoopObserverCreateWithHandler(kCFAllocatorDefault, kCFRunLoopBeforeWaiting | kCFRunLoopExit, true, orders[i], ^(CFRunLoopObserverRef, CFRunLoopActivity) {
            update();
        });
        CFRunLoopAddObserver(CFRunLoopGetMain(), observer, kCFRunLoopCommonModes);
        m_run_loop_observers[i] = observer;
    }
}

AppKitWindowChromeSnapshots::~AppKitWindowChromeSnapshots()
{
    for (auto* observer : m_run_loop_observers) {
        CFRunLoopObserverInvalidate(static_cast<CFRunLoopObserverRef>(observer));
        CFRelease(observer);
    }
    auto* layer = static_cast<CALayer*>(m_layer);
    [layer removeFromSuperlayer];
    [layer release];
    for (auto* surface : { m_shown_surface, m_spare_surface }) {
        if (surface)
            CFRelease(surface);
    }
}

void AppKitWindowChromeSnapshots::update()
{
    auto* window_layer = static_cast<CALayer*>(appkit_content_layer(m_window));
    id contents = window_layer.contents;
    if (!contents || CFGetTypeID((__bridge CFTypeRef)contents) != IOSurfaceGetTypeID())
        return;

    // NB: Qt does not always set the layer's contents after a repaint, as the layer already has the one surface it
    //     paints into. The surface's seed changes with each repaint.
    auto* window_surface = (__bridge IOSurfaceRef)contents;
    auto window_surface_id = IOSurfaceGetID(window_surface);
    auto window_surface_seed = IOSurfaceGetSeed(window_surface);
    auto scale = window_layer.contentsScale;
    auto height = min(static_cast<size_t>(max(m_chrome_height(), 0) * scale), IOSurfaceGetHeight(window_surface));
    if (window_surface_id == m_window_surface_id && window_surface_seed == m_window_surface_seed && height == m_height)
        return;

    auto* layer = static_cast<CALayer*>(m_layer);
    if (height > 0) {
        // NB: The window server may still be reading the spare surface, and a surface in use is never written to.
        auto* surface = static_cast<IOSurfaceRef>(m_spare_surface);
        if (!surface || IOSurfaceGetWidth(surface) != IOSurfaceGetWidth(window_surface) || IOSurfaceGetHeight(surface) != height || IOSurfaceIsInUse(surface)) {
            if (surface)
                CFRelease(surface);
            m_spare_surface = surface = create_chrome_snapshot_surface(window_surface, height);
        }
        if (!surface || !copy_top_rows_of_surface(window_surface, surface, height))
            return;
        swap(m_shown_surface, m_spare_surface);
    }
    m_window_surface_id = window_surface_id;
    m_window_surface_seed = window_surface_seed;
    m_height = height;

    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    if (layer.superlayer != window_layer)
        [window_layer addSublayer:layer];
    layer.hidden = height == 0;
    layer.frame = CGRectMake(0, 0, IOSurfaceGetWidth(window_surface) / scale, height / scale);
    layer.contentsScale = scale;
    layer.contents = height > 0 ? (__bridge id)m_shown_surface : nil;

    // NB: Qt skips its flush for a surface that is on screen, so this tells the window server of the repaint instead.
    //     The layer can hold the only reference to the surface, as when Qt has let go of it for a new one, so the
    //     surface is kept alive while the layer lets go of it and takes it back.
    CFRetain((__bridge CFTypeRef)contents);
    window_layer.contents = nil;
    window_layer.contents = contents;
    CFRelease((__bridge CFTypeRef)contents);
    [CATransaction commit];

    appkit_view_of(m_window).window.viewsNeedDisplay = YES;
}

void round_appkit_view_corners(QWidget& widget, qreal radius, QColor const& border_color)
{
    auto* view = appkit_view_of(widget);
    if (!view)
        return;
    view.wantsLayer = YES;
    auto* layer = view.layer;
    layer.cornerRadius = radius;
    layer.cornerCurve = kCACornerCurveContinuous;
    layer.masksToBounds = YES;
    layer.borderWidth = 1;
    auto* color = CGColorCreateSRGB(border_color.redF(), border_color.greenF(), border_color.blueF(), border_color.alphaF());
    layer.borderColor = color;
    CGColorRelease(color);
}

void round_appkit_view_bottom_corners(QWidget& widget, qreal radius)
{
    if (QGuiApplication::platformName() != "cocoa")
        return;
    auto* view = appkit_view_of(widget);
    if (!view)
        return;
    view.wantsLayer = YES;
    auto* layer = view.layer;
    layer.cornerRadius = radius;
    layer.cornerCurve = kCACornerCurveContinuous;
    // NB: Qt's views are flipped, so the bottom of the view is at its layer's largest y.
    layer.maskedCorners = view.isFlipped ? (kCALayerMinXMaxYCorner | kCALayerMaxXMaxYCorner) : (kCALayerMinXMinYCorner | kCALayerMaxXMinYCorner);
    layer.masksToBounds = YES;
}

AppKitViewShadow::AppKitViewShadow()
{
    auto* view = [[LadybirdShadowView alloc] initWithFrame:NSZeroRect];
    view.wantsLayer = YES;
    view.layer.masksToBounds = YES;
    view.hidden = YES;
    auto* caster = [[CALayer alloc] init];
    [view.layer addSublayer:caster];
    auto* focus_edge = [[CALayer alloc] init];
    auto* focus_ring = [[CALayer alloc] init];
    for (CALayer* layer in @[ focus_edge, focus_ring ]) {
        layer.cornerCurve = kCACornerCurveContinuous;
        layer.hidden = YES;
        [view.layer addSublayer:layer];
    }
    m_view = view;
    m_caster = caster;
    m_focus_edge = focus_edge;
    m_focus_ring = focus_ring;
}

AppKitViewShadow::~AppKitViewShadow()
{
    auto* view = static_cast<NSView*>(m_view);
    [view removeFromSuperview];
    [view release];
    [static_cast<CALayer*>(m_caster) release];
    [static_cast<CALayer*>(m_focus_edge) release];
    [static_cast<CALayer*>(m_focus_ring) release];
}

void AppKitViewShadow::follow(QWidget& widget, QMargins const& room, qreal corner_radius, qreal blur_radius, qreal y_offset, QColor const& shadow_color, QColor const& fill_color, Optional<AppKitViewFocusRing> const& focus_ring)
{
    if (QGuiApplication::platformName() != "cocoa")
        return;
    auto* surface = appkit_view_of(widget);
    if (!surface || !surface.superview)
        return;
    auto* view = static_cast<NSView*>(m_view);
    auto* caster = static_cast<CALayer*>(m_caster);

    [CATransaction begin];
    [CATransaction setDisableActions:YES];

    auto surface_frame = surface.frame;
    auto room_at_origin = surface.superview.isFlipped ? room.top() : room.bottom();
    view.frame = NSMakeRect(surface_frame.origin.x - room.left(), surface_frame.origin.y - room_at_origin,
        surface_frame.size.width + room.left() + room.right(), surface_frame.size.height + room.top() + room.bottom());
    [surface.superview addSubview:view positioned:NSWindowBelow relativeTo:surface];
    view.hidden = NO;

    // NB: This view is not flipped, unlike Qt's, so the bottom of the room comes first and a shadow falls to lower y.
    auto caster_frame = CGRectMake(room.left(), room.bottom(), surface_frame.size.width, surface_frame.size.height);
    caster.frame = caster_frame;
    caster.cornerRadius = corner_radius;
    auto* fill = CGColorCreateSRGB(fill_color.redF(), fill_color.greenF(), fill_color.blueF(), fill_color.alphaF());
    caster.backgroundColor = fill;
    CGColorRelease(fill);
    auto* shadow = CGColorCreateSRGB(shadow_color.redF(), shadow_color.greenF(), shadow_color.blueF(), shadow_color.alphaF());
    caster.shadowColor = shadow;
    CGColorRelease(shadow);
    caster.shadowOpacity = 1;
    caster.shadowRadius = blur_radius;
    caster.shadowOffset = CGSizeMake(0, -y_offset);
    auto* shadow_path = CGPathCreateWithRoundedRect(CGRectMake(0, 0, caster_frame.size.width, caster_frame.size.height), corner_radius, corner_radius, nullptr);
    caster.shadowPath = shadow_path;
    CGPathRelease(shadow_path);

    // NB: Both parts of the ring are borders, around the surface that covers what is inside them.
    auto* focus_edge = static_cast<CALayer*>(m_focus_edge);
    auto* focus_ring_layer = static_cast<CALayer*>(m_focus_ring);
    focus_edge.hidden = !focus_ring.has_value();
    focus_ring_layer.hidden = !focus_ring.has_value();
    if (focus_ring.has_value()) {
        auto set_ring_part = [&](CALayer* layer, qreal outset, qreal width, QColor const& color) {
            layer.frame = CGRectInset(caster_frame, -outset, -outset);
            layer.cornerRadius = corner_radius + outset;
            layer.borderWidth = width;
            auto* border_color = CGColorCreateSRGB(color.redF(), color.greenF(), color.blueF(), color.alphaF());
            layer.borderColor = border_color;
            CGColorRelease(border_color);
        };
        set_ring_part(focus_edge, 1, 1, focus_ring->edge_color);
        set_ring_part(focus_ring_layer, 1 + focus_ring->ring_width, focus_ring->ring_width, focus_ring->ring_color);
    }

    [CATransaction commit];
}

void AppKitViewShadow::hide()
{
    static_cast<NSView*>(m_view).hidden = YES;
}

void AppKitViewShadow::set_opacity(qreal opacity)
{
    static_cast<NSView*>(m_view).alphaValue = opacity;
}

void set_appkit_view_opacity(QWidget& widget, qreal opacity)
{
    if (QGuiApplication::platformName() != "cocoa")
        return;
    auto* view = appkit_view_of(widget);
    if (!view)
        return;
    view.alphaValue = opacity;
}

}
