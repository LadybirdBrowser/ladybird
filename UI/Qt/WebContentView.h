/*
 * Copyright (c) 2022-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#ifdef AK_OS_MACOS
#    include <UI/Qt/NativeTextEditingBindings.h>
#endif
#include <LibGfx/Cursor.h>
#include <LibGfx/Forward.h>
#include <LibGfx/GpuDeviceIdentity.h>
#include <LibGfx/Rect.h>
#include <LibURL/URL.h>
#include <LibWebCommon/Forward.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebCommon/UIEvents/KeyCode.h>
#include <LibWebView/AccessibilityTreeManager.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/WebCompatReport.h>
#include <UI/Qt/CompositorLayerPicker.h>
#include <UI/Qt/PageHost.h>
#include <UI/Qt/PageOverlays.h>
#include <UI/Qt/RemoteView.h>
#include <UI/Qt/ScreenshotSelectionOverlay.h>
#ifndef AK_OS_MACOS
#    include <UI/Qt/SwipeNavigation.h>
#endif

#include <LibWebCommon/Page/QueuedInputEvent.h>
#include <QColor>
#include <QCursor>
#include <QImage>
#include <QPixmap>
#include <QPointer>
#include <QTimer>
#include <QUrl>
#include <QVariant>
#include <memory>

#include <QWidget>

#include <QAccessible>
#if !defined(Q_OS_MACOS)
#    include "AccessibilityInterface.h"
#endif

class QKeyEvent;
class QNativeGestureEvent;
class QLabel;
class QMenu;
class QPushButton;
class QScreen;
class QShortcut;
class QSinglePointEvent;
class QCursor;

namespace Ladybird {

class WaylandPointerLock;

}

namespace Ladybird {

using WebContentViewBase = QWidget;

Web::UIEvents::KeyModifier get_modifiers_from_qt_keyboard_modifiers(Qt::KeyboardModifiers);
#if defined(AK_OS_MACOS)
inline constexpr auto hide_application_shortcut = Qt::CTRL | Qt::Key_H;
#endif

String extension_digit_shortcut(QKeyEvent const&);
Web::UIEvents::KeyModifier get_modifiers_from_qt_key_event(QKeyEvent const&);

class CrashOverlayUrlLabel;
class CrashReportReviewWidget;
class DataListPopup;
class FindInPageWidget;
class PageOverlay;
class ScreenshotViewer;
class SelectDropdown;

struct WebCompatReportCapture {
    WebView::WebCompatReport::Page page;
    QImage screenshot;
    NonnullRefPtr<Core::Promise<String>> page_dumps;
};

struct WebContentViewInitialState {
    WebView::IsPrivate is_private { WebView::IsPrivate::No };
    double maximum_frames_per_second { 60.0 };
    Optional<u64> display_id;
    Optional<float> high_dynamic_range_headroom;
    Optional<u64> owner_view_id;
    // The page host that the Hub makes the view in, which is the one that the view is added to afterwards.
    Optional<u64> id_of_page_host_in_hub;
    // The WebUI that the view loads first.
    Optional<String> web_ui_host {};
    bool is_tab { true };
    bool wait_for_window_report { false };
    Optional<u64> restore_extension_values_from {};
    Optional<Hub::TabToDuplicate> duplicate {};
};

class WebContentView final
    : public WebContentViewBase
    , public RemoteView
    , public QAccessible::ActivationObserver {
    Q_OBJECT
public:
    AK_ALLOC_WITH_KMALLOC;

    WebContentView(QWidget* window, Optional<u64> hub_view_id = {}, WebContentViewInitialState initial_state = {});
    virtual ~WebContentView() override;

    // Shows an image over the page, at a position in the view, where the window system can stack it above the page
    // itself. Returns false where it cannot, and Qt has to show the image some other way.
    bool show_image_over_page(ImageOverPage, QImage const&, QPoint position);
    void hide_image_over_page(ImageOverPage);

#ifndef AK_OS_MACOS
    bool is_swiping() const { return m_swipe_tracker.is_swiping(); }
    // Also keeps a gesture that the page has yet to answer for from turning into a swipe.
    void cancel_swipe();
#endif

    // Tells the pages which widget gets a key, from when it is pressed until it is released.
    static void did_press_key(QKeyEvent const&, QWidget& receiver);
    static void did_release_key(QKeyEvent const&);

    virtual void paintEvent(QPaintEvent*) override;
    virtual void resizeEvent(QResizeEvent*) override;
    virtual void enterEvent(QEnterEvent*) override;
    virtual void leaveEvent(QEvent* event) override;
    virtual void mouseMoveEvent(QMouseEvent*) override;
    virtual void mousePressEvent(QMouseEvent*) override;
    virtual void mouseReleaseEvent(QMouseEvent*) override;
    virtual void wheelEvent(QWheelEvent*) override;
    virtual void mouseDoubleClickEvent(QMouseEvent*) override;
    virtual void dragEnterEvent(QDragEnterEvent*) override;
    virtual void dragMoveEvent(QDragMoveEvent*) override;
    virtual void dragLeaveEvent(QDragLeaveEvent*) override;
    virtual void dropEvent(QDropEvent*) override;
    virtual void keyPressEvent(QKeyEvent* event) override;
    virtual void keyReleaseEvent(QKeyEvent* event) override;
    virtual void inputMethodEvent(QInputMethodEvent*) override;
    virtual QVariant inputMethodQuery(Qt::InputMethodQuery) const override;
    virtual void showEvent(QShowEvent*) override;
    virtual void hideEvent(QHideEvent*) override;
    virtual void focusInEvent(QFocusEvent*) override;
    virtual void focusOutEvent(QFocusEvent*) override;
    void update_page_focus();
    void update_input_panel();
    void show_input_panel_for_click();
    virtual bool event(QEvent*) override;

    // The page host that the view belongs to, which shows the view's page while it shows the view.
    PageHost* page_host() const { return m_page_host; }
    void set_page_host(Badge<PageHost>, PageHost* page_host) { m_page_host = page_host; }
    bool is_shown_by_page_host() const;
    PageWindowPresentation page_window_presentation() const { return overlays().page_window_presentation(); }
    // Gives the view a page host that shows nothing but the view.
    void show_in_page_host_of_its_own();

    void set_viewport_rect(Gfx::IntRect);
    void push_viewport_size();
    void set_device_pixel_ratio(double);
    void set_vertical_tab_overlay_insets(int left, int right);
    void set_bookmarks_bar_overlay_height(int);
    // How much the page is dimmed under a page dialog, from 0 to 1, where the page is presented above anything Qt paints
    // over it.
    void set_page_dim(qreal);
    qreal page_dim() const { return m_page_dim; }
    // The color that covers the page there, in place of a dim.
    void set_page_cover_color(Optional<QColor>);
    Optional<QColor> const& page_cover_color() const { return m_page_cover_color; }
    // A card that floats over the page, such as the find bar. Qt paints it above the page, so whatever presents the
    // page above Qt's painting steps aside while it shows.
    enum class FloatingSurfaceStay : u8 {
        Briefly,
        UntilDismissed,
    };
    void add_floating_surface(QWidget&, FloatingSurfaceStay = FloatingSurfaceStay::Briefly);
    void remove_floating_surface(QWidget&);
    // The address field's suggestions float over the page as such a card does, but outlive the view, as they belong to
    // the window.
    void set_suggestions_over_page(bool);
    void finish_window_move();
    void show_select_dropdown(Gfx::IntRect select_rect, float item_font_size, Vector<Web::HTML::SelectItem>, Optional<IPC::Reply<Optional<u32>>>);
    void close_select_dropdown();
    void close_select_dropdown_after_crash();
    void cancel_mouse_press();
    void leave_report_review();
    void review_web_compat_report(WebCompatReportCapture);
    void select_web_compat_report_screenshot(Function<void(QImage)> on_selected, Function<void()> on_close = {});
    void start_compositor_layer_picker(CompositorLayerPicker);
    void stop_compositor_layer_picker();

    Function<void(WebCompatReportCapture)> on_request_web_compat_report_review;
    Function<void(Function<void(QImage)> on_selected)> on_request_web_compat_report_screenshot;
    Function<void()> on_close_web_compat_report_tab;
    // The view locked or unlocked the pointer, which the user is told of.
    Function<void()> on_pointer_lock_notice;
    // The host of the page that has the pointer locked, empty for an opaque origin, while the view keeps it locked.
    Optional<QString> const& pointer_lock_host() const { return m_pointer_lock_host; }
    bool pointer_is_locked() const { return m_pointer_lock_host.has_value(); }
    // Set while a debugger has the page paused. The page takes no keys until it goes on, so they come here, except for the
    // shortcuts of the browser.
    Function<void(QKeyEvent const&)> on_key_press_while_paused;

    enum class PaletteMode {
        Default,
        Dark,
    };
    void update_palette(PaletteMode = PaletteMode::Default);
    bool has_frame_at_viewport_size() const;
    // Frames that the Compositor shows itself are only announced while something here wants to hear of them.
    void add_frame_notification_interest();
    void remove_frame_notification_interest();

#if !defined(Q_OS_MACOS)
    QAccessibleInterface* accessibility_interface_for_node(i64 node_id);
    // The node of an interface this view made, if it made that one.
    Optional<i64> accessibility_node_id_of(QAccessibleInterface const*) const;
#endif

    QPoint map_point_to_global_position(Gfx::IntPoint) const;

    // On macOS, Qt ignores mouse movement while Ladybird is inactive, so a view that should still follow it opts in.
    bool follows_mouse_while_inactive() const { return m_follows_mouse_while_inactive; }
    void set_follows_mouse_while_inactive(bool follows) { m_follows_mouse_while_inactive = follows; }

signals:
    void frame_presented();
    void crash_overlay_changed();
    void view_opened_on_retry();
    void image_overlay_needs_update();
    void urls_dropped(QList<QUrl> const&);

private:
    // ^RemoteView
    virtual void did_request_context_menu(WebView::ContextMenuRequest const&) override;
    virtual Optional<ScreenRects> screen_rects() const override;
    virtual void update_zoom() override;
    virtual void did_open_view() override;

    Web::DevicePixelSize viewport_size() const;

    struct Paintable {
        Gfx::SharedImageBuffer const* shared_image_buffer { nullptr };
        Gfx::IntSize bitmap_size;
        // The backing store's ID, or -1 for a frame kept from backing stores that are gone.
        i32 bitmap_id { -1 };
        // The page that the backing store belongs to.
        u64 page_id { 0 };
    };

    Optional<Paintable> current_paintable() const;
    // The pixels of a frame, which a frame that lives only in GPU memory has once they are read back from there.
    RefPtr<Gfx::Bitmap const> cpu_bitmap_of(Paintable const&) const;
    // The pixels of a frame for Qt to paint, which there is no need to read back while the page's window covers them.
    RefPtr<Gfx::Bitmap const> cpu_bitmap_to_paint(Paintable const&) const;
    QImage visible_snapshot() const;
    // What the view shows, which the Compositor takes where the view does not hold the frame itself.
    void take_visible_snapshot(Function<void(QImage)>);
    bool holds_displayed_frame() const;

    void update_viewport_size();
    void update_cursor(Gfx::Cursor cursor);
    void schedule_repaint();
    Web::DevicePixelPoint node_picker_position_for(QSinglePointEvent const&) const;

    // The platform may report a phase of a wheel event's gesture that Qt does not pass on.
    void enqueue_native_event(Web::MouseEvent::Type, QSinglePointEvent const& event, Optional<Web::ScrollGesturePhase> scroll_gesture_phase_the_platform_reports = {});
    void handle_pointer_leave();

    void enqueue_native_event(Web::DragEvent::Type, QDropEvent const& event);
    void finish_handling_drag_event(Web::DragEvent const&);

    void enqueue_native_event(Web::KeyEvent::Type, QKeyEvent const& event);
    bool is_rest_of_key_press_in_other_widget(QKeyEvent const&) const;
    void finish_handling_key_event(Web::KeyEvent const&);
    FindInPageWidget* visible_find_bar() const;

    // https://w3c.github.io/pointerlock/#dfn-pointer-lock-state
    void lock_pointer(QString host);
    void unlock_pointer();
    void give_up_pointer_lock();
    void enqueue_locked_pointer_event(Web::MouseEvent, QPointF movement);
    void send_locked_pointer_move(QPointF movement);
    void recenter_locked_cursor(QPointF cursor_position);
    static void warp_cursor(QPoint global_position);

    void watch_screen_geometry(QScreen&);

    void set_crash_overlay_visible(bool);
    void show_crash_report_review();

    void start_web_compat_report();
    ScreenshotSelectionOverlay& select_screenshot(QImage const& frame, ScreenshotSelectionOverlay::Purpose, Function<void()> on_close = {});
    void start_screenshot();
    QPointer<QWidget> show_transient_overlay(QWidget&);
    void close_transient_overlay(QWidget&, QPointer<QWidget> const& focus_to_restore);

    PageOverlays overlays() const;
    bool is_page_covered_by_overlay() const { return page_window_presentation() != PageWindowPresentation::Shown; }
    bool has_floating_surface_over_page() const;
    bool presents_from_cpu_memory_while_covered() const;

    virtual void accessibilityActiveChanged(bool active) override;
    void fetch_accessibility_tree();

#if !defined(Q_OS_MACOS)
    void notify_accessibility_focus_on_document_root();
    void announce_accessibility_focus();
#endif

    friend void install_accessibility(WebContentView*);
    friend void post_accessibility_focus_changed(WebContentView*, i64);

#if !defined(Q_OS_MACOS)
    void deregister_accessibility_interfaces();
    QHash<i64, AccessibilityInterface*> m_accessibility_elements;
    QHash<QAccessibleInterface const*, i64> m_accessibility_node_ids;
    AccessibilityInterface* take_accessibility_interface(i64 node_id);
    i64 m_caret_node_id { -1 };
    int m_caret_offset { -1 };
    friend class WebContentViewAccessible;
#endif

    // Takes the steps that follow each tree update: after a change, with the IDs of the nodes it removed.
    void did_update_accessibility_tree(Optional<Vector<i64>> removed_ids);
#if !defined(Q_OS_MACOS) && !defined(Q_OS_WIN)
    void announce_accessibility_objects_leaving(WebView::AccessibilityTreeDelta const&, WebView::AccessibilityTreeManager::NodeAfterChange const&,
        WebView::AccessibilityTreeManager::ParentAfterChange const&);
    void announce_accessibility_objects_arriving();
    Vector<i64> m_accessibility_objects_arriving;
    bool m_accessibility_focus_needs_new_identity { false };
#endif

    OwnPtr<WebView::AccessibilityTreeManager> m_accessibility_manager;
    bool m_posted_initial_accessibility_focus { false };
    // Set once this view has asked WebContent for the tree; from then on, WebContent pushes every change on its own.
    bool m_requested_accessibility_tree { false };
    // Set while the whole tree is on its way, after a change this view couldn't apply.
    bool m_accessibility_whole_tree_pending { false };
    // Set when an assistive technology turns up mid-page: The next tree to arrive reports the focus to it.
    bool m_report_accessibility_focus_with_next_tree { false };

    bool m_follows_mouse_while_inactive { false };

    Optional<ByteString> m_tooltip_text;
    QTimer m_tooltip_hover_timer;

    Gfx::IntSize m_viewport_size;
    bool m_viewport_push_pending { false };

    u64 m_last_click_timestamp { 0 };
    QPointF m_last_click_position;
    int m_click_count { 0 };

    bool m_focused_field_wants_input_panel { false };

    QPointer<DataListPopup> m_data_list_popup;
    QPointer<SelectDropdown> m_select_dropdown;
    u64 m_select_dropdown_crash_count { 0 };
    u64 m_select_dropdown_request_id { 0 };
    QPointer<QMenu> m_context_menu;

    PageOverlay* m_crash_overlay { nullptr };
    CrashOverlayUrlLabel* m_crash_overlay_url { nullptr };
    QLabel* m_crash_overlay_title { nullptr };
    QLabel* m_crash_overlay_message { nullptr };
    QPushButton* m_crash_overlay_reload_button { nullptr };
    QShortcut* m_crash_overlay_reload_shortcut { nullptr };
    QWidget* m_crash_report_container { nullptr };
    CrashReportReviewWidget* m_crash_report_review { nullptr };

    QPointer<ScreenshotSelectionOverlay> m_screenshot_selection_overlay;
    Optional<CompositorLayerPicker> m_compositor_layer_picker;
    bool m_swallows_mouse_release_after_compositor_layer_pick { false };
    size_t m_frame_notification_interest { 0 };
    QPointer<ScreenshotViewer> m_screenshot_viewer;
    struct FloatingSurface {
        QPointer<QWidget> surface;
        QPointer<QObject> watcher;
        FloatingSurfaceStay stay { FloatingSurfaceStay::Briefly };
    };
    Vector<FloatingSurface> m_floating_surfaces;
    bool m_suggestions_over_page { false };
    PageOverlay* m_web_compat_report_overlay { nullptr };

    bool handle_native_gesture_event(QNativeGestureEvent const&);

    // A pinch only tells where it began and ended apart from its steps.
    enum class NativeGestureState : u8 {
        None,
        Began,
        Zooming,
    };
    NativeGestureState m_native_gesture_state { NativeGestureState::None };

    Optional<Gfx::StandardCursor> m_scale_dependent_cursor;

    // While the page locks the pointer, the cursor is hidden, and the page hears how far the pointer moves, at the
    // position where it was locked.
    Optional<QString> m_pointer_lock_host;
    // Where the pointer was locked, in logical pixels of the view and of the screen.
    QPointF m_pointer_lock_position;
    QPointF m_pointer_lock_global_position;
    // The global position from which the next move of the pointer is measured, where the pointer was seen last.
    QPointF m_pointer_lock_reference_position;
    // Where the cursor was moved back to, until the move there, or one near there, arrives. The moves far from there that
    // arrive before it happened before the cursor was moved back.
    Optional<QPointF> m_pointer_lock_recentered_position;
    QCursor m_cursor_before_pointer_lock;
    Optional<Gfx::Cursor> m_cursor_requested_while_pointer_locked;
    OwnPtr<WaylandPointerLock> m_wayland_pointer_lock;
    // Tells a lock from the ones before it.
    u64 m_pointer_lock_number { 0 };

    // The page let go of the first step of this gesture, which no scroller could take, so the gesture may navigate.
    void track_scroll_gesture_as_swipe(Web::MouseEvent const&, u64 gesture);
    void end_scroll_gesture_for_swipe(Web::MouseEvent const&);

#ifdef AK_OS_MACOS
    NativeTextEditingBindings m_native_text_editing_bindings;

    void hold_cursor_for_pointer_lock();
    void release_cursor_from_pointer_lock();
    // Reports how far the pointer moves while the cursor is held in place for a pointer lock.
    void* m_pointer_lock_event_monitor { nullptr };

    // The end of a flick's fingers, held back while the momentum AppKit said would follow it has yet to begin.
    std::unique_ptr<QWheelEvent> m_wheel_end_awaiting_momentum;
    Qt::ScrollPhase m_last_wheel_event_phase { Qt::NoScrollPhase };
    quint64 m_last_wheel_event_timestamp { 0 };
#else
    bool take_wheel_event_for_swipe(QWheelEvent const&);

    SwipeTracker m_swipe_tracker;
    OwnPtr<SwipeIndicator> m_swipe_indicator;
#endif

#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    virtual bool eventFilter(QObject*, QEvent*) override;
    void watch_ancestors_for_moves();
    void place_native_view_again();
    Vector<QPointer<QWidget>> m_watched_ancestors;
#endif

    friend class PageHost;
    void did_change_whether_page_host_shows_view();
    PageHost* m_page_host { nullptr };
    qreal m_page_dim { 0 };
    Optional<QColor> m_page_cover_color;
    OwnPtr<PageHost> m_page_host_of_its_own;

#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    void update_whether_qt_paints_view();
    virtual QPaintEngine* paintEngine() const override;
    virtual void childEvent(QChildEvent*) override;
#endif

#ifdef LADYBIRD_QT_USE_VULKAN_WINDOW
    QRect rect_covered_by_page_window() const;

#    ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
    virtual void release_backing_store(u64 page_id, i32 bitmap_id) override;
    virtual void let_go_of_backing_stores() override;
    virtual void did_accept_presented_backing_store(i32, Gfx::IntRect damage_rect) override;

    Gfx::IntRect m_damage_since_page_surface_showed_a_frame;
#    endif

    // The pixels of the frame on screen, read back from GPU memory once for each frame that Qt paints itself.
    struct FrameReadFromGpu {
        Gfx::SharedImageBuffer const* shared_image_buffer { nullptr };
        RefPtr<Gfx::Bitmap const> bitmap;
    };
    mutable FrameReadFromGpu m_frame_read_from_gpu;

    int m_vertical_tab_overlay_left { 0 };
    int m_vertical_tab_overlay_right { 0 };
    int m_bookmarks_bar_overlay_height { 0 };
#endif
};

}
