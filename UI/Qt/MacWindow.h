/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/Platform.h>
#include <AK/Types.h>
#include <LibGfx/Forward.h>
#include <LibWebView/Forward.h>

#include <QColor>
#include <Qt>

class QDialog;
class QDrag;
class QMargins;
class QTimer;
class QWheelEvent;
class QWidget;

#if defined(AK_OS_MACOS) && defined(__OBJC__)
@class NSView;
#endif

namespace Ladybird {

#if defined(AK_OS_MACOS)
// The CGDirectDisplayID of the screen the widget's window is on.
Optional<u64> appkit_display_id_for_window(QWidget&);
// Whether the screen the widget's window is on can show content brighter than SDR white, at its brightest setting.
Optional<float> appkit_window_screen_high_dynamic_range_headroom(QWidget&);
Function<void()> observe_appkit_screen_parameters_changes(QTimer&);
void hide_appkit_window_title(QWidget&);
void make_appkit_window_resizable(QWidget&);
void keep_appkit_window_visible_while_inactive(QWidget&);
// For windows that animate their own showing and hiding.
void disable_appkit_window_animations(QWidget&);
// For dialogs that draw all of their own background. Opens the dialog as a sheet, without the background AppKit gives
// every sheet.
void open_appkit_sheet_without_background(QDialog&);
void show_appkit_link_cursor(bool is_over_link);
int appkit_window_corner_radius();
void ensure_appkit_window_is_exposed(QWidget&);
void set_appkit_window_content_aspect_ratio(QWidget&, Gfx::IntSize);
// The Core Animation layer that shows the widget's own surface, or null if the widget has no native window.
void* appkit_content_layer(QWidget&);
void offset_appkit_window_controls(QWidget&, int x_offset, int y_offset);
// AppKit puts the window controls back in their default place when the window title changes; this moves them back
// to their offset right away, before the next frame is drawn.
void reapply_appkit_window_control_offsets(QWidget&);
// Moves the window controls along with a sidebar that slides past the window's left edge, from where their offset puts them.
void slide_appkit_window_controls(QWidget&, int x_offset);
void install_appkit_event_capture();
// A window in the background that the pointer was let into stops reacting to it once the setting keeps it out.
void appkit_background_window_pointer_setting_changed();
// Popups, such as popovers and menus, move along with the window they hang from, and cannot be moved on their own.
void install_appkit_popup_attachment();
// What AppKit says of a flick's momentum at the scroll event a wheel event came from, which Qt does not pass on.
enum class AppKitScrollMomentumTransition {
    // The fingers lifted, and the momentum of the flick they made is about to begin.
    WillBegin,
    Began,
};
Optional<AppKitScrollMomentumTransition> take_appkit_scroll_momentum_transition_for(QWheelEvent const&);
u64 appkit_scroll_gesture_of(QWheelEvent const&);
void* latest_appkit_scroll_event_of_fingers_in(u64 gesture);
#    ifdef __OBJC__
NSView* appkit_view_of(QWidget&);
#    endif
void make_appkit_window_first_responder(QWidget&);
void give_qt_focus_to_key_appkit_window(QWidget&);
void install_appkit_first_responder_repair();
// Rounds the corners of a native child widget's view, which shows what is below it through them, and outlines it.
void round_appkit_view_corners(QWidget&, qreal radius, QColor const& border_color);
// The opacity of a native view embedded in another window, which has no window opacity of its own.
void set_appkit_view_opacity(QWidget&, qreal opacity);
// Clips a native view to rounded bottom corners, for a sheet that hangs from what is above it.
void round_appkit_view_bottom_corners(QWidget&, qreal radius);
// The focus ring around a focused surface: a line right outside its edge, inside a wider, softer ring.
struct AppKitViewFocusRing {
    QColor edge_color;
    QColor ring_color;
    qreal ring_width { 0 };
};
// A shadow right below a native view, in a plain view of its own. It is no Qt window, as Qt on macOS takes a child
// window to be under the mouse even when it is transparent for input, and keeps the mouse from what is below it.
class AppKitViewShadow {
    AK_MAKE_NONCOPYABLE(AppKitViewShadow);
    AK_MAKE_NONMOVABLE(AppKitViewShadow);

public:
    AppKitViewShadow();
    ~AppKitViewShadow();

    // The shadow is clipped to the given room around the view.
    // The shadow view also draws the focus ring, if any, as it lies outside the view too.
    void follow(QWidget&, QMargins const& room, qreal corner_radius, qreal blur_radius, qreal y_offset, QColor const& shadow_color, QColor const& fill_color, Optional<AppKitViewFocusRing> const& = {});
    void hide();
    void set_opacity(qreal);

private:
    void* m_view { nullptr };
    void* m_caster { nullptr };
    void* m_focus_edge { nullptr };
    void* m_focus_ring { nullptr };
};
// Shows the given height of a window's top from snapshots of its surface, taken after each repaint of that surface.
// The window server never reads a snapshot while it is being painted.
class AppKitWindowChromeSnapshots {
    AK_MAKE_NONCOPYABLE(AppKitWindowChromeSnapshots);
    AK_MAKE_NONMOVABLE(AppKitWindowChromeSnapshots);

public:
    AppKitWindowChromeSnapshots(QWidget& window, Function<int()> chrome_height);
    ~AppKitWindowChromeSnapshots();

private:
    void update();

    QWidget& m_window;
    Function<int()> m_chrome_height;
    void* m_layer { nullptr };
    Array<void*, 2> m_run_loop_observers {};
    void* m_shown_surface { nullptr };
    void* m_spare_surface { nullptr };
    u32 m_window_surface_id { 0 };
    u32 m_window_surface_seed { 0 };
    size_t m_height { 0 };
};
bool start_appkit_window_drag(QWidget&);
// AppKit brings a window to the front once it has left full screen, so a window that opened meanwhile is raised again.
void raise_window_after_fullscreen_exit(QWidget& window, QWidget& window_leaving_fullscreen);
Qt::DropAction execute_appkit_tab_drag(QWidget&, QDrag&);
void show_appkit_dictionary_lookup(QWidget&, WebView::DictionaryLookup const&, Gfx::IntPoint);
#endif

}
