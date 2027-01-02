/*
 * Copyright (c) 2022-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2024-2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/Array.h>
#include <AK/Assertions.h>
#include <AK/ByteBuffer.h>
#include <AK/Format.h>
#include <AK/GenericShorthands.h>
#include <AK/HashMap.h>
#include <AK/LexicalPath.h>
#include <AK/NeverDestroyed.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/QuickSort.h>
#include <AK/ScopeGuard.h>
#include <AK/Types.h>
#include <AK/kmalloc.h>
#include <LibCore/ConfigFile.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Promise.h>
#include <LibCore/Resource.h>
#include <LibCore/Timer.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ImageFormats/PNGWriter.h>
#include <LibGfx/Palette.h>
#include <LibGfx/Rect.h>
#include <LibGfx/SystemTheme.h>
#include <LibIPC/Limits.h>
#include <LibWebCommon/CSS/SystemColor.h>
#include <LibWebCommon/UIEvents/KeyCode.h>
#include <LibWebCommon/UIEvents/MouseButton.h>
#include <LibWebCommon/UIEvents/PhysicalKey.h>
#include <LibWebView/Application.h>
#include <LibWebView/CrashReport.h>
#include <LibWebView/ExtensionActions.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebCompatReport.h>
#include <LibWebView/WebContentClient.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/ContextMenus.h>
#include <UI/Qt/CrashReportReviewWidget.h>
#include <UI/Qt/DevToolsPane.h>
#include <UI/Qt/FindInPageWidget.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/Icon.h>
#include <UI/Qt/ReportReview.h>
#include <UI/Qt/ScreenshotViewer.h>
#include <UI/Qt/WebCompatReportReview.h>
#ifdef AK_OS_MACOS
#    include <Carbon/Carbon.h>
#    include <UI/Qt/MacWindow.h>
#endif
#include <UI/Qt/InputMethodUtils.h>
#include <UI/Qt/Menu.h>
#include <UI/Qt/PlainText.h>
#include <UI/Qt/PlatformColors.h>
#include <UI/Qt/SelectDropdown.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/SystemAppearance.h>
#include <UI/Qt/Theme.h>
#include <UI/Qt/VerticalTextCursor.h>
#include <UI/Qt/WaylandPointerLock.h>
#include <UI/Qt/WebContentView.h>
#include <UI/Qt/WheelInput.h>

#if defined(Q_OS_MACOS)
#    include "WebContentViewAccessibility.h"
#else
#    include "AccessibilityInterface.h"
#endif

#if defined(AK_OS_WINDOWS)
#    include <UI/Qt/TouchpadGesturesWindows.h>
#endif

#include <QAction>
#include <QApplication>
#include <QCursor>
#include <QEvent>
#include <QGuiApplication>
#include <QHBoxLayout>
#include <QHash>
#include <QInputDevice>
#include <QInputMethod>
#include <QKeySequence>
#include <QLabel>
#include <QMainWindow>
#include <QMenuBar>
#include <QMimeData>
#include <QMouseEvent>
#include <QNativeGestureEvent>
#include <QPaintEvent>
#include <QPainter>
#include <QPainterPath>

#include <QPalette>
#include <QPixmap>
#include <QPointer>
#include <QPushButton>
#include <QScrollArea>
#include <QScrollBar>
#include <QShortcut>
#include <QStyleHints>
#include <QTextEdit>
#include <QTimer>
#include <QVBoxLayout>
#include <QWheelEvent>
#include <QWindow>

#if defined(AK_OS_MACOS) && __has_include(<QtGui/private/qkeymapper_p.h>)
#    define LADYBIRD_QT_HAS_KEY_MAPPER
#    include <QtGui/private/qkeymapper_p.h>
#elif defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#endif

template<>
constexpr bool AllocatedWithSystemAllocator<QKeyEvent> = true;

namespace Ladybird {

// The system preference for websites is independent of the browser's own appearance.
static bool websites_prefer_dark()
{
    auto const& appearance = Application::settings().appearance();
    switch (appearance.website_color_scheme) {
    case WebView::ThemePreference::System:
        return SystemAppearance::the().prefers_dark();
    case WebView::ThemePreference::Light:
        return false;
    case WebView::ThemePreference::Dark:
        return true;
    }
    VERIFY_NOT_REACHED();
}

static Core::AnonymousBuffer make_system_theme_from_qt_palette(QWidget&, WebContentView::PaletteMode);
static Optional<RemoteView::ScreenRects> screen_rects_from_qt();

struct ScrollGestureData : Web::BrowserInputData {
    explicit ScrollGestureData(u64 gesture)
        : gesture(gesture)
    {
    }

    u64 gesture { 0 };
};

WebContentView::WebContentView(QWidget* window, Optional<u64> hub_view_id, WebContentViewInitialState initial_state)
    : WebContentViewBase(window)
    , RemoteView(*this, hub_view_id,
          {
              .is_private = initial_state.is_private,
              .device_pixel_ratio = devicePixelRatio(),
              .maximum_frames_per_second = initial_state.maximum_frames_per_second,
              .display_id = initial_state.display_id,
              .high_dynamic_range_headroom = initial_state.high_dynamic_range_headroom,
              .system_theme = make_system_theme_from_qt_palette(*this, PaletteMode::Default),
              .screen_rects = screen_rects_from_qt(),
              .owner_view_id = initial_state.owner_view_id,
              .page_host_id = initial_state.id_of_page_host_in_hub,
              .websites_prefer_dark = websites_prefer_dark(),
              .web_ui_host = initial_state.web_ui_host,
              .is_tab = initial_state.is_tab,
              .wait_for_window_report = initial_state.wait_for_window_report,
              .restore_extension_values_from = initial_state.restore_extension_values_from,
              .duplicate = initial_state.duplicate,
          })
{
#if defined(LADYBIRD_QT_USE_IOSURFACE_LAYER)
    // The page is shown by a layer that the view's page host puts under this widget's own native view, and Qt paints the
    // widget only while that layer does not show the page (see update_whether_qt_paints_view()).
    setAttribute(Qt::WA_DontCreateNativeAncestors);
    setAttribute(Qt::WA_NativeWindow);
    setAttribute(Qt::WA_OpaquePaintEvent);
    setAttribute(Qt::WA_NoSystemBackground);
#endif

    setAttribute(Qt::WA_InputMethodEnabled, true);

    // Push-based IME state (ViewImplementation::set_input_method_state) must nudge Qt to re-query inputMethodQuery().
    // Without that, the platform IME keeps the stale first-keystroke caret and surrounding text — and composition stops
    // after one character.
    on_input_method_state_change = [this] {
        updateMicroFocus();
        update_input_panel();
    };

    setMouseTracking(true);
    setAcceptDrops(true);

    setFocusPolicy(Qt::FocusPolicy::StrongFocus);

#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    on_page_background_color_change = [this](Gfx::Color) {
        if (is_shown_by_page_host())
            m_page_host->update_page_layer_background_color();
    };
#endif

    QObject::connect(qGuiApp, &QGuiApplication::screenRemoved, this, [this](QScreen*) {
        update_screen_rects();
    });

    QObject::connect(qGuiApp, &QGuiApplication::screenAdded, this, [this](QScreen* screen) {
        watch_screen_geometry(*screen);
        update_screen_rects();
    });

    for (auto* screen : QGuiApplication::screens())
        watch_screen_geometry(*screen);

    auto update_palette_soon = [this] {
        QTimer::singleShot(0, this, [this] {
            update_palette();
            schedule_repaint();
        });
    };
    QObject::connect(&SystemAppearance::the(), &SystemAppearance::interface_appearance_changed, this, update_palette_soon);
    QObject::connect(&SystemAppearance::the(), &SystemAppearance::changed, this, update_palette_soon);

    m_tooltip_hover_timer.setSingleShot(true);

    QObject::connect(&m_tooltip_hover_timer, &QTimer::timeout, this, [this] {
        if (m_tooltip_text.has_value())
            show_tooltip(QCursor::pos(), qstring_from_ak_string(m_tooltip_text.value()), *this);
    });

    // NB: The Hub made this view without knowing what the UI knows about the screens and its theme.
    if (hub_view_id.has_value()) {
        update_palette();
        update_screen_rects();
    }

    m_accessibility_manager = make<WebView::AccessibilityTreeManager>();

#if defined(Q_OS_MACOS)
    if (QGuiApplication::platformName() == "cocoa")
        createWinId();
    install_accessibility(this);
#else
    static bool accessibility_factory_installed = false;
    if (!accessibility_factory_installed) {
        QAccessible::installFactory(accessibility_factory);
        accessibility_factory_installed = true;
    }
#endif

    // A navigation listener rather than on_load_finish: Tab installs its own on_load_finish handler on the view right
    // after constructing it, which would replace one set here and leave the accessibility tree never requested.
    NavigationListener navigation_listener;
    navigation_listener.on_load_finish = [this](auto const&) {
        // Reset the document-root focus gate so that *each* page navigation posts a fresh accessibility focus event on
        // the newly-loaded document. Otherwise, without this reset, only the *first* page load (often an empty default
        // page) would trigger the gate — and subsequent user-initiated navigations (type URL, Enter) would never let
        // Orca know that a new document is ready for browse-mode navigation. macOS gates its load announcement on the
        // same flag, so it needs the per-navigation reset too.
        m_posted_initial_accessibility_focus = false;
        m_report_accessibility_focus_with_next_tree = false;
        // Fetch the new page's tree only for an assistive technology: Qt's accessibility is active once one is running
        // (on Linux, AT-SPI's org.a11y.Status reports IsEnabled or ScreenReaderEnabled, which Gecko's a11y::
        // ShouldA11yBeEnabled() checks too) or has queried a window (-[QNSView activateQtAccessibility] on macOS, and a
        // request for a window's UI Automation provider on Windows). One that turns up later gets the tree from
        // accessibilityActiveChanged().
        if (!QAccessible::isActive())
            return;
        // Once asked for the tree, WebContent sends every change to it, a new document's whole tree included, and sends
        // the changes still waiting ahead of the load finishing (PageClient::page_did_finish_loading()). So the tree held
        // is the loaded document's already: Announce the load from it rather than have the whole tree built and sent
        // again.
        if (m_requested_accessibility_tree) {
            if (!m_accessibility_whole_tree_pending)
                did_update_accessibility_tree(Vector<i64> {});
            return;
        }
        fetch_accessibility_tree();
    };
    add_navigation_listener(AK::move(navigation_listener));
    QAccessible::installActivationObserver(this);

    on_accessibility_tree_received = [this](u64 sequence, auto const& tree) {
        auto nodes = tree.decode();
        if (nodes.is_error()) {
            dbgln("Unable to decode the accessibility tree: {}", nodes.error());
            return;
        }
        m_accessibility_whole_tree_pending = false;
#if defined(Q_OS_MACOS)
        auto changes = text_control_changes(*m_accessibility_manager, nodes.value());
#endif
        m_accessibility_manager->update_tree(nodes.release_value(), sequence);
        did_update_accessibility_tree({});
#if defined(Q_OS_MACOS)
        post_text_control_changes(this, changes);
#endif
    };

    on_accessibility_tree_changed = [this](u64 base_sequence, u64 sequence, auto const& encoded_delta) {
        // Once the whole tree has been asked for, every change before it arrives is to a tree this view doesn't hold.
        if (m_accessibility_whole_tree_pending)
            return;
        auto delta = encoded_delta.decode();
#if defined(Q_OS_MACOS)
        Vector<TextControlChange> changes;
        if (!delta.is_error())
            changes = text_control_changes(*m_accessibility_manager, delta.value().changed_nodes);
#endif
        auto removed_ids = delta.is_error() ? Optional<Vector<i64>> {} : m_accessibility_manager->apply_delta(delta.value(), base_sequence, sequence);
        if (!removed_ids.has_value()) {
            // A change to a tree this view doesn't hold (one it dropped while it didn't display the tab, e.g.), or one
            // that doesn't fit the tree it holds: Start over from the whole tree.
            m_accessibility_whole_tree_pending = true;
            request_accessibility_tree();
            return;
        }
#if !defined(Q_OS_MACOS) && !defined(Q_OS_WIN)
        announce_accessibility_objects_arriving();
#endif
        did_update_accessibility_tree(removed_ids.release_value());
#if defined(Q_OS_MACOS)
        post_text_control_changes(this, changes);
#endif
    };

    on_accessibility_focus_changed = [this](i64 node_id) {
        if (m_accessibility_manager->is_empty())
            return;
        m_accessibility_manager->set_focused_node(node_id);
#if defined(Q_OS_MACOS)
        Ladybird::post_accessibility_focus_changed(this, node_id);
#else
        // Focus leaving every element lands on the document root, as in Gecko, WebKit, and Blink. Post that the way the
        // load-time focus is posted, so a hidden tab's page can't pull Orca to its root.
        if (auto const* root = m_accessibility_manager->root(); root && node_id == root->id) {
            notify_accessibility_focus_on_document_root();
            return;
        }
        // A hidden tab's element focus stays quiet too: its page can still call focus() (from a timer, e.g.), and
        // posting that would pull Orca into a tab the user isn't looking at, through an interface hideEvent() had
        // deregistered. The tree keeps the focus, and focusInEvent() re-announces it once the tab is back.
#    if defined(Q_OS_WIN)
        if (!hasFocus())
            return;
#    else
        if (!isVisible())
            return;
#    endif
        auto* iface = accessibility_interface_for_node(node_id);
        if (iface) {
            QAccessibleEvent focus_event(iface, QAccessible::Focus);
            QAccessible::updateAccessibility(&focus_event);
        }
#endif
    };

#if !defined(Q_OS_MACOS) && !defined(Q_OS_WIN)
    m_accessibility_manager->before_applying_delta = [this](auto const& delta, auto const& node_after, auto const& parent_after) {
        announce_accessibility_objects_leaving(delta, node_after, parent_after);
    };
#endif

#if defined(Q_OS_MACOS)
    m_accessibility_manager->on_live_region_changed = [](auto text, auto live_value) {
        Ladybird::post_accessibility_announcement(text, live_value);
    };
#elif defined(Q_OS_WIN)
    m_accessibility_manager->on_live_region_changed = [this](auto text, auto live_value) {
        if (text.is_empty() || !isVisible())
            return;
        QAccessibleAnnouncementEvent event(this, qstring_from_ak_string(text));
        event.setPoliteness(live_value == "assertive"sv ? QAccessible::AnnouncementPoliteness::Assertive : QAccessible::AnnouncementPoliteness::Polite);
        QAccessible::updateAccessibility(&event);
    };
#endif

    on_ready_to_paint = [this]() {
        if (m_screenshot_selection_overlay)
            m_screenshot_selection_overlay->page_did_paint();

        // Nothing of the page shows while an overlay covers it, which repaints the page once it goes away.
        if (!is_page_covered_by_overlay()) {
            schedule_repaint();
        }
        if (m_frame_notification_interest)
            emit frame_presented();
    };

    on_cursor_change = [this](auto cursor) {
        // NB: The cursor stays hidden while the pointer is locked, and shows what the page asked for afterwards.
        if (pointer_is_locked()) {
            m_cursor_requested_while_pointer_locked = cursor;
            return;
        }
        update_cursor(cursor);
    };

    on_pointer_lock_change = [this](bool locked, String const& host) {
        if (locked)
            lock_pointer(qstring_from_ak_string(host));
        else
            unlock_pointer();
    };

    on_crash_overlay_state_change = [this](bool active) {
        if (active)
            close_select_dropdown_after_crash();
        set_crash_overlay_visible(active);
        emit crash_overlay_changed();
    };
    if (crash_overlay_active())
        set_crash_overlay_visible(true);

    on_crash_report_saved = [this] {
        show_crash_report_review();
    };

    on_request_website_issue_report = [this] {
        start_web_compat_report();
    };

    on_request_screenshot = [this] {
        start_screenshot();
    };

#ifdef AK_OS_MACOS
    on_request_dictionary_lookup = [this](auto const& lookup, auto position) {
        show_appkit_dictionary_lookup(*this, lookup, position);
    };
#endif

    on_finish_handling_mouse_event = [this](Web::MouseEvent const& event, Web::EventResult result) {
        if (result == Web::EventResult::NothingToScroll && event.browser_data)
            track_scroll_gesture_as_swipe(event, as<ScrollGestureData>(*event.browser_data).gesture);
        if (event.type == Web::MouseEvent::Type::MouseUp && event.button == Web::UIEvents::MouseButton::Primary && result != Web::EventResult::Dropped)
            show_input_panel_for_click();
    };

    on_enter_tooltip_area = [this](auto const& tooltip) {
        m_tooltip_text = tooltip;
    };

    on_leave_tooltip_area = [this]() {
        m_tooltip_text.clear();
    };

    on_finish_handling_key_event = [this](auto const& event) {
        finish_handling_key_event(event);
    };

    on_finish_handling_drag_event = [this](auto const& event) {
        finish_handling_drag_event(event);
    };

    m_select_dropdown = new SelectDropdown(this);

    on_show_validation_message = [this](Gfx::IntPoint position, Utf16String const& message) {
        if (isVisible() && this->window()->isActiveWindow())
            show_tooltip(map_point_to_global_position(position), qstring_from_utf16_string(message), *this);
    };

    on_request_select_dropdown = [this](Gfx::IntRect select_rect, float item_font_size, Vector<Web::HTML::SelectItem> items, auto reply) {
        reply.on_cancelled([this] { close_select_dropdown(); });
        ++m_select_dropdown_request_id;
        show_select_dropdown(select_rect, item_font_size, AK::move(items), AK::move(reply));
    };

    on_update_select_dropdown = [this](Gfx::IntRect select_rect, float item_font_size, Vector<Web::HTML::SelectItem> items) {
        show_select_dropdown(select_rect, item_font_size, AK::move(items), {});
    };
}

// Without a reply, the items are new ones for the menu that is open.
void WebContentView::show_select_dropdown(Gfx::IntRect select_rect, float item_font_size, Vector<Web::HTML::SelectItem> items, Optional<IPC::Reply<Optional<u32>>> reply)
{
    if (!items.is_empty() && items.first().has<Web::HTML::DataListSuggestion>()) {
        if (!m_data_list_popup)
            m_data_list_popup = new DataListPopup(this);
        if (reply.has_value())
            m_data_list_popup->on_closed = [reply = reply.release_value()](u64, Optional<u32> const& choice) { reply(choice); };
        auto position = mapToGlobal(QPointF(select_rect.x(), select_rect.y()) / device_pixel_ratio());
        auto size = QSizeF(select_rect.width(), select_rect.height()) / device_pixel_ratio();
        m_data_list_popup->open(m_select_dropdown_request_id, QRectF(position, size).toAlignedRect(), items);
        return;
    }
    // NB: Showing the dropdown runs a nested event loop, which may destroy this view along with this callback. So it
    //     runs with nothing of the request on the stack.
    QTimer::singleShot(0, m_select_dropdown, [this, request_id = m_select_dropdown_request_id, select_rect, item_font_size, items = AK::move(items), reply = AK::move(reply), crash_count = m_select_dropdown_crash_count]() mutable {
        // NB: A request from a page that crashed since doesn't open.
        if (crash_count != m_select_dropdown_crash_count)
            return;
        // The user can have closed the menu before its new items came.
        if (!reply.has_value() && !m_select_dropdown->is_open())
            return;
        // NB: The view has a native window of its own, which Qt refuses as the transient parent of a popup. The
        //     dropdown opens from the top-level window instead, which can change when the tab moves to another one.
        if (m_select_dropdown->parentWidget() != this->window())
            m_select_dropdown->setParent(this->window(), m_select_dropdown->windowFlags());
        auto top_left = map_point_to_global_position(select_rect.top_left());
        auto bottom_left = map_point_to_global_position(select_rect.bottom_left());
        auto size = QSize(qRound(select_rect.width() / device_pixel_ratio()), bottom_left.y() - top_left.y());
        if (reply.has_value()) {
            m_select_dropdown->on_closed = [request_id, reply = reply.release_value()](u64 id, Optional<u32> const& choice) {
                if (id == request_id)
                    reply(choice);
            };
        }
        m_select_dropdown->open(request_id, { top_left, size }, item_font_size, items);
    });
}

void WebContentView::close_select_dropdown()
{
    if (m_data_list_popup) {
        m_data_list_popup->close_without_reporting();
        m_data_list_popup->on_closed = nullptr;
    }
    // NB: The close comes after any request still queued above, so it closes the menu that request shows.
    QTimer::singleShot(0, m_select_dropdown, [this] {
        m_select_dropdown->close_without_reporting();
        m_select_dropdown->on_closed = nullptr;
    });
}

WebContentView::~WebContentView()
{
#if defined(Q_OS_MACOS)
    // An assistive technology can still hold elements of this view's accessibility tree, which goes away with it.
    uninstall_accessibility(this);
    release_cursor_from_pointer_lock();
#else
    // NB: The indicator takes itself off the page through this view.
    m_swipe_indicator = nullptr;
#endif

#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
    // NB: The page can outlive the view, and must get back the backing store that the compositor of the desktop holds
    //     for as long as a page surface shows the view's last frame.
    if (auto paintable = current_paintable(); paintable.has_value() && paintable->bitmap_id >= 0)
        PageHost::keeps_backing_store_until_desktop_compositor_releases_it(paintable->page_id, paintable->bitmap_id);
#endif
    m_page_host_of_its_own = nullptr;
    if (m_page_host)
        m_page_host->remove_view(*this);

    // NB: The dropdown can belong to the top-level window, which outlives the view.
    delete m_select_dropdown;

    QAccessible::removeActivationObserver(this);

#if !defined(Q_OS_MACOS)
    // A view can be destroyed without a hide event, so deregister the accessibility interfaces here too.
    deregister_accessibility_interfaces();
#endif
}

void WebContentView::finish_window_move()
{
    // NB: The dropdown moves to the new top-level window too, because the old one can close and delete it.
    if (m_select_dropdown->parentWidget() != window())
        m_select_dropdown->setParent(window(), m_select_dropdown->windowFlags());
}

static Web::UIEvents::MouseButton get_button_from_qt_mouse_button(Qt::MouseButton button)
{
    if (button == Qt::MouseButton::LeftButton)
        return Web::UIEvents::MouseButton::Primary;
    if (button == Qt::MouseButton::RightButton)
        return Web::UIEvents::MouseButton::Secondary;
    if (button == Qt::MouseButton::MiddleButton)
        return Web::UIEvents::MouseButton::Middle;
    if (button == Qt::MouseButton::BackButton)
        return Web::UIEvents::MouseButton::Backward;
    if (button == Qt::MouseButton::ForwardButton)
        return Web::UIEvents::MouseButton::Forward;
    return Web::UIEvents::MouseButton::None;
}

static Web::UIEvents::MouseButton get_buttons_from_qt_mouse_buttons(Qt::MouseButtons buttons)
{
    auto result = Web::UIEvents::MouseButton::None;
    if (buttons.testFlag(Qt::MouseButton::LeftButton))
        result |= Web::UIEvents::MouseButton::Primary;
    if (buttons.testFlag(Qt::MouseButton::RightButton))
        result |= Web::UIEvents::MouseButton::Secondary;
    if (buttons.testFlag(Qt::MouseButton::MiddleButton))
        result |= Web::UIEvents::MouseButton::Middle;
    if (buttons.testFlag(Qt::MouseButton::BackButton))
        result |= Web::UIEvents::MouseButton::Backward;
    if (buttons.testFlag(Qt::MouseButton::ForwardButton))
        result |= Web::UIEvents::MouseButton::Forward;
    return result;
}

Web::UIEvents::KeyModifier get_modifiers_from_qt_keyboard_modifiers(Qt::KeyboardModifiers modifiers)
{
    auto result = Web::UIEvents::KeyModifier::Mod_None;
    if (modifiers.testFlag(Qt::AltModifier))
        result |= Web::UIEvents::KeyModifier::Mod_Alt;
    if (modifiers.testFlag(Qt::ShiftModifier))
        result |= Web::UIEvents::KeyModifier::Mod_Shift;
#if defined(AK_OS_MACOS)
    if (modifiers.testFlag(Qt::ControlModifier))
        result |= Web::UIEvents::KeyModifier::Mod_Super;
    if (modifiers.testFlag(Qt::MetaModifier))
        result |= Web::UIEvents::KeyModifier::Mod_Ctrl;
#else
    if (modifiers.testFlag(Qt::ControlModifier))
        result |= Web::UIEvents::KeyModifier::Mod_Ctrl;
    if (modifiers.testFlag(Qt::MetaModifier))
        result |= Web::UIEvents::KeyModifier::Mod_Super;
#endif
    return result;
}

static bool is_keypad_key(QKeyEvent const& event)
{
#ifdef AK_OS_MACOS
    // AppKit also sets the numeric-pad flag on the standalone arrow keys.
    static constexpr auto keypad_keys = to_array<u32>({
        kVK_ANSI_Keypad0,
        kVK_ANSI_Keypad1,
        kVK_ANSI_Keypad2,
        kVK_ANSI_Keypad3,
        kVK_ANSI_Keypad4,
        kVK_ANSI_Keypad5,
        kVK_ANSI_Keypad6,
        kVK_ANSI_Keypad7,
        kVK_ANSI_Keypad8,
        kVK_ANSI_Keypad9,
        kVK_ANSI_KeypadPlus,
        kVK_ANSI_KeypadMinus,
        kVK_ANSI_KeypadMultiply,
        kVK_ANSI_KeypadDivide,
        kVK_ANSI_KeypadEquals,
        kVK_ANSI_KeypadDecimal,
        kVK_JIS_KeypadComma,
        kVK_ANSI_KeypadEnter,
    });
    return keypad_keys.contains_slow(event.nativeVirtualKey());
#else
    return event.modifiers().testFlag(Qt::KeypadModifier);
#endif
}

Web::UIEvents::KeyModifier get_modifiers_from_qt_key_event(QKeyEvent const& event)
{
    auto modifiers = get_modifiers_from_qt_keyboard_modifiers(event.modifiers());
    if (is_keypad_key(event))
        modifiers |= Web::UIEvents::KeyModifier::Mod_Keypad;
    return modifiers;
}

static Web::ScrollGesturePhase scroll_gesture_phase_from_qt_event(QWheelEvent const& wheel_event)
{
    switch (wheel_event.phase()) {
    case Qt::ScrollBegin:
    case Qt::ScrollUpdate:
        return Web::ScrollGesturePhase::Ongoing;
    case Qt::ScrollMomentum:
        return Web::ScrollGesturePhase::Momentum;
    case Qt::ScrollEnd:
        return Web::ScrollGesturePhase::Ended;
    case Qt::NoScrollPhase:
        break;
    }
    return Web::ScrollGesturePhase::None;
}

static Web::UIEvents::KeyCode get_keycode_from_qt_key(Qt::Key key)
{
    struct Mapping {
        constexpr Mapping(Qt::Key q, Web::UIEvents::KeyCode s)
            : qt_key(q)
            , serenity_key(s)
        {
        }

        Qt::Key qt_key;
        Web::UIEvents::KeyCode serenity_key;
    };

    // FIXME: Qt does not differentiate between left-and-right modifier keys. Unfortunately, it seems like we would have
    //        to inspect event.nativeScanCode() / event.nativeVirtualKey() to do so, which has platform-dependent values.
    //        For now, we default to left keys.

    // https://doc.qt.io/qt-6/qt.html#Key-enum
    static constexpr Mapping mappings[] = {
        { Qt::Key_0, Web::UIEvents::Key_0 },
        { Qt::Key_1, Web::UIEvents::Key_1 },
        { Qt::Key_2, Web::UIEvents::Key_2 },
        { Qt::Key_3, Web::UIEvents::Key_3 },
        { Qt::Key_4, Web::UIEvents::Key_4 },
        { Qt::Key_5, Web::UIEvents::Key_5 },
        { Qt::Key_6, Web::UIEvents::Key_6 },
        { Qt::Key_7, Web::UIEvents::Key_7 },
        { Qt::Key_8, Web::UIEvents::Key_8 },
        { Qt::Key_9, Web::UIEvents::Key_9 },
        { Qt::Key_A, Web::UIEvents::Key_A },
        { Qt::Key_Alt, Web::UIEvents::Key_LeftAlt },
        { Qt::Key_AltGr, Web::UIEvents::Key_AltGr },
        { Qt::Key_Ampersand, Web::UIEvents::Key_Ampersand },
        { Qt::Key_Apostrophe, Web::UIEvents::Key_Apostrophe },
        { Qt::Key_AsciiCircum, Web::UIEvents::Key_Circumflex },
        { Qt::Key_AsciiTilde, Web::UIEvents::Key_Tilde },
        { Qt::Key_Asterisk, Web::UIEvents::Key_Asterisk },
        { Qt::Key_At, Web::UIEvents::Key_AtSign },
        { Qt::Key_B, Web::UIEvents::Key_B },
        { Qt::Key_Backslash, Web::UIEvents::Key_Backslash },
        { Qt::Key_Backspace, Web::UIEvents::Key_Backspace },
        { Qt::Key_Bar, Web::UIEvents::Key_Pipe },
        { Qt::Key_BraceLeft, Web::UIEvents::Key_LeftBrace },
        { Qt::Key_BraceRight, Web::UIEvents::Key_RightBrace },
        { Qt::Key_BracketLeft, Web::UIEvents::Key_LeftBracket },
        { Qt::Key_BracketRight, Web::UIEvents::Key_RightBracket },
        { Qt::Key_C, Web::UIEvents::Key_C },
        { Qt::Key_CapsLock, Web::UIEvents::Key_CapsLock },
        { Qt::Key_Colon, Web::UIEvents::Key_Colon },
        { Qt::Key_Comma, Web::UIEvents::Key_Comma },
        { Qt::Key_Control, Web::UIEvents::Key_LeftControl },
        { Qt::Key_Copy, Web::UIEvents::Key_Copy },
        { Qt::Key_Cut, Web::UIEvents::Key_Cut },
        { Qt::Key_D, Web::UIEvents::Key_D },
        { Qt::Key_Delete, Web::UIEvents::Key_Delete },
        { Qt::Key_Dollar, Web::UIEvents::Key_Dollar },
        { Qt::Key_Down, Web::UIEvents::Key_Down },
        { Qt::Key_E, Web::UIEvents::Key_E },
        { Qt::Key_End, Web::UIEvents::Key_End },
        { Qt::Key_Equal, Web::UIEvents::Key_Equal },
        { Qt::Key_Enter, Web::UIEvents::Key_Return },
        { Qt::Key_Escape, Web::UIEvents::Key_Escape },
        { Qt::Key_Exclam, Web::UIEvents::Key_ExclamationPoint },
        { Qt::Key_exclamdown, Web::UIEvents::Key_ExclamationPoint },
        { Qt::Key_F, Web::UIEvents::Key_F },
        { Qt::Key_F1, Web::UIEvents::Key_F1 },
        { Qt::Key_F10, Web::UIEvents::Key_F10 },
        { Qt::Key_F11, Web::UIEvents::Key_F11 },
        { Qt::Key_F12, Web::UIEvents::Key_F12 },
        { Qt::Key_F13, Web::UIEvents::Key_F13 },
        { Qt::Key_F14, Web::UIEvents::Key_F14 },
        { Qt::Key_F15, Web::UIEvents::Key_F15 },
        { Qt::Key_F16, Web::UIEvents::Key_F16 },
        { Qt::Key_F17, Web::UIEvents::Key_F17 },
        { Qt::Key_F18, Web::UIEvents::Key_F18 },
        { Qt::Key_F19, Web::UIEvents::Key_F19 },
        { Qt::Key_F2, Web::UIEvents::Key_F2 },
        { Qt::Key_F3, Web::UIEvents::Key_F3 },
        { Qt::Key_F4, Web::UIEvents::Key_F4 },
        { Qt::Key_F5, Web::UIEvents::Key_F5 },
        { Qt::Key_F6, Web::UIEvents::Key_F6 },
        { Qt::Key_F7, Web::UIEvents::Key_F7 },
        { Qt::Key_F8, Web::UIEvents::Key_F8 },
        { Qt::Key_F9, Web::UIEvents::Key_F9 },
        { Qt::Key_G, Web::UIEvents::Key_G },
        { Qt::Key_Greater, Web::UIEvents::Key_GreaterThan },
        { Qt::Key_H, Web::UIEvents::Key_H },
        { Qt::Key_Home, Web::UIEvents::Key_Home },
        { Qt::Key_I, Web::UIEvents::Key_I },
        { Qt::Key_Insert, Web::UIEvents::Key_Insert },
        { Qt::Key_J, Web::UIEvents::Key_J },
        { Qt::Key_K, Web::UIEvents::Key_K },
        { Qt::Key_L, Web::UIEvents::Key_L },
        { Qt::Key_Left, Web::UIEvents::Key_Left },
        { Qt::Key_Less, Web::UIEvents::Key_LessThan },
        { Qt::Key_M, Web::UIEvents::Key_M },
        { Qt::Key_MediaNext, Web::UIEvents::Key_NextTrack },
        { Qt::Key_MediaPlay, Web::UIEvents::Key_PlayPause },
        { Qt::Key_MediaPrevious, Web::UIEvents::Key_PreviousTrack },
        { Qt::Key_MediaStop, Web::UIEvents::Key_Stop },
        { Qt::Key_MediaTogglePlayPause, Web::UIEvents::Key_PlayPause },
        { Qt::Key_Menu, Web::UIEvents::Key_Menu },
        { Qt::Key_Meta, Web::UIEvents::Key_LeftSuper },
        { Qt::Key_Minus, Web::UIEvents::Key_Minus },
        { Qt::Key_N, Web::UIEvents::Key_N },
        { Qt::Key_NumberSign, Web::UIEvents::Key_Hashtag },
        { Qt::Key_NumLock, Web::UIEvents::Key_NumLock },
        { Qt::Key_O, Web::UIEvents::Key_O },
        { Qt::Key_P, Web::UIEvents::Key_P },
        { Qt::Key_PageDown, Web::UIEvents::Key_PageDown },
        { Qt::Key_PageUp, Web::UIEvents::Key_PageUp },
        { Qt::Key_ParenLeft, Web::UIEvents::Key_LeftParen },
        { Qt::Key_ParenRight, Web::UIEvents::Key_RightParen },
        { Qt::Key_Paste, Web::UIEvents::Key_Paste },
        { Qt::Key_Pause, Web::UIEvents::Key_PauseBreak },
        { Qt::Key_Percent, Web::UIEvents::Key_Percent },
        { Qt::Key_Period, Web::UIEvents::Key_Period },
        { Qt::Key_Plus, Web::UIEvents::Key_Plus },
        { Qt::Key_Print, Web::UIEvents::Key_PrintScreen },
        { Qt::Key_Q, Web::UIEvents::Key_Q },
        { Qt::Key_Question, Web::UIEvents::Key_QuestionMark },
        { Qt::Key_QuoteDbl, Web::UIEvents::Key_DoubleQuote },
        { Qt::Key_QuoteLeft, Web::UIEvents::Key_Backtick },
        { Qt::Key_R, Web::UIEvents::Key_R },
        { Qt::Key_Return, Web::UIEvents::Key_Return },
        { Qt::Key_Right, Web::UIEvents::Key_Right },
        { Qt::Key_S, Web::UIEvents::Key_S },
        { Qt::Key_ScrollLock, Web::UIEvents::Key_ScrollLock },
        { Qt::Key_Semicolon, Web::UIEvents::Key_Semicolon },
        { Qt::Key_Shift, Web::UIEvents::Key_LeftShift },
        { Qt::Key_Slash, Web::UIEvents::Key_Slash },
        { Qt::Key_Space, Web::UIEvents::Key_Space },
        { Qt::Key_Super_L, Web::UIEvents::Key_LeftSuper },
        { Qt::Key_Super_R, Web::UIEvents::Key_RightSuper },
        { Qt::Key_SysReq, Web::UIEvents::Key_SysRq },
        { Qt::Key_T, Web::UIEvents::Key_T },
        { Qt::Key_Tab, Web::UIEvents::Key_Tab },
        { Qt::Key_U, Web::UIEvents::Key_U },
        { Qt::Key_Underscore, Web::UIEvents::Key_Underscore },
        { Qt::Key_Up, Web::UIEvents::Key_Up },
        { Qt::Key_V, Web::UIEvents::Key_V },
        { Qt::Key_W, Web::UIEvents::Key_W },
        { Qt::Key_X, Web::UIEvents::Key_X },
        { Qt::Key_Y, Web::UIEvents::Key_Y },
        { Qt::Key_Z, Web::UIEvents::Key_Z },
    };

    for (auto const& mapping : mappings) {
        if (key == mapping.qt_key)
            return mapping.serenity_key;
    }
    return Web::UIEvents::Key_Invalid;
}

static Web::UIEvents::KeyCode get_keycode_from_qt_key_event(QKeyEvent const& event)
{

#if defined(AK_OS_MACOS)
    // Qt reports the Command key as Key_Control and the Control key as Key_Meta on macOS, just as it swaps their
    // modifiers (see get_modifiers_from_qt_keyboard_modifiers()), so swap them back.
    if (event.key() == Qt::Key_Control)
        return Web::UIEvents::Key_LeftSuper;
    if (event.key() == Qt::Key_Meta)
        return Web::UIEvents::Key_LeftControl;
#endif

    return get_keycode_from_qt_key(static_cast<Qt::Key>(event.key()));
}

static bool is_menu_bar_mnemonic(QKeyEvent const& event, QWidget const& window)
{
    if (event.modifiers() != Qt::AltModifier)
        return false;

    auto const* main_window = qobject_cast<QMainWindow const*>(&window);
    auto const* menu_bar = main_window ? qobject_cast<QMenuBar const*>(main_window->menuWidget()) : nullptr;
    if (!menu_bar || !menu_bar->isVisible() || menu_bar->isNativeMenuBar())
        return false;

    auto const shortcut = QKeySequence(event.keyCombination());

    return any_of(menu_bar->actions(), [&](auto const* action) {
        return action->isVisible() && action->isEnabled() && QKeySequence::mnemonic(action->text()) == shortcut;
    });
}

static bool is_browser_reserved_shortcut(QKeyEvent const& event, QWidget const& window)
{
    // Browser chrome shortcuts that manage tabs, windows, focus, or chrome visibility should not wait for
    // WebContent to decide whether the page wants to suppress them.
    if (event.matches(QKeySequence::StandardKey::Close)
        || event.matches(QKeySequence::StandardKey::New)
        || event.matches(QKeySequence::StandardKey::Quit)
        || is_menu_bar_mnemonic(event, window)) {
        return true;
    }

    auto const modifiers = event.modifiers() & (Qt::ControlModifier | Qt::ShiftModifier | Qt::AltModifier | Qt::MetaModifier);
    auto const key = event.key();

    if (modifiers == Qt::ControlModifier && key == Qt::Key_T)
        return true;
    if (modifiers == (Qt::ControlModifier | Qt::ShiftModifier) && key == Qt::Key_T)
        return true;
    if (modifiers == (Qt::ControlModifier | Qt::ShiftModifier) && key == Qt::Key_N)
        return true;
    if (modifiers == (Qt::ControlModifier | Qt::ShiftModifier) && key == Qt::Key_B)
        return true;

    if (modifiers == Qt::ControlModifier && (key == Qt::Key_L || key == Qt::Key_Tab || key == Qt::Key_PageDown))
        return true;

    if (modifiers == (Qt::ControlModifier | Qt::ShiftModifier) && (key == Qt::Key_Tab || key == Qt::Key_Backtab))
        return true;

    if (key >= Qt::Key_1 && key <= Qt::Key_9) {
        if (modifiers == Qt::ControlModifier)
            return true;
#if !defined(AK_OS_MACOS) && !defined(AK_OS_WINDOWS)
        if (modifiers == Qt::AltModifier)
            return true;
#endif
    }

#if defined(AK_OS_MACOS)
    if (QKeyCombination(modifiers, static_cast<Qt::Key>(key)) == hide_application_shortcut)
        return true;

    if (modifiers == Qt::MetaModifier && key == Qt::Key_Tab)
        return true;

    if (modifiers == (Qt::MetaModifier | Qt::ShiftModifier) && (key == Qt::Key_Tab || key == Qt::Key_Backtab))
        return true;

    if (modifiers == (Qt::ControlModifier | Qt::ShiftModifier) && (key == Qt::Key_BracketLeft || key == Qt::Key_BracketRight))
        return true;
#else
    if (modifiers == Qt::ControlModifier && key == Qt::Key_F4)
        return true;
#endif

    if (modifiers == Qt::ControlModifier && key == Qt::Key_PageUp)
        return true;

    // F6 moves focus between the chrome and the page, and the sidebar shows or hides with its own shortcut.
    if (modifiers == Qt::NoModifier && key == Qt::Key_F6)
        return true;
#if defined(AK_OS_MACOS)
    if (modifiers == (Qt::ControlModifier | Qt::AltModifier) && key == Qt::Key_S)
        return true;
#else
    if (modifiers == (Qt::ControlModifier | Qt::ShiftModifier) && key == Qt::Key_S)
        return true;
#endif

    return false;
}

FindInPageWidget* WebContentView::visible_find_bar() const
{
    for (auto const& floating : m_floating_surfaces) {
        if (auto* bar = qobject_cast<FindInPageWidget*>(floating.surface.data()); bar && bar->isVisible())
            return bar;
    }
    return nullptr;
}

// What a key types can change while it is held, such as when Shift is released before it, but its native code does not.
static i64 held_key_id(QKeyEvent const& event)
{
    // An event that did not come from a keyboard has no native code. The ID is negative, to be unlike any native code.
    if (event.nativeScanCode() == 0)
        return -static_cast<i64>(event.key());
#if defined(AK_OS_MACOS)
    // Qt gives every key the same scan code on macOS, where the virtual key stands for the key itself.
    return event.nativeVirtualKey();
#else
    return event.nativeScanCode();
#endif
}

static HashMap<i64, QPointer<QWidget>>& widgets_that_got_held_keys()
{
    static NeverDestroyed<HashMap<i64, QPointer<QWidget>>> widgets;
    return *widgets;
}

void WebContentView::did_press_key(QKeyEvent const& event, QWidget& receiver)
{
    widgets_that_got_held_keys().set(held_key_id(event), &receiver);
}

void WebContentView::did_release_key(QKeyEvent const& event)
{
    widgets_that_got_held_keys().remove(held_key_id(event));
}

// A key can close a dialog or a popup as it is pressed, which gives the focus back to the page while the key is still
// held. The page then ignores the rest of that key press, as it would act on a key that was meant for the dialog.
// A release without any known press still counts, since an input method can take just the press for itself. So does Tab,
// which moves the focus into the page and goes on through it while it is held.
bool WebContentView::is_rest_of_key_press_in_other_widget(QKeyEvent const& event) const
{
    if (event.type() == QEvent::KeyPress && !event.isAutoRepeat())
        return false;
    if (first_is_one_of(event.key(), Qt::Key_Tab, Qt::Key_Backtab))
        return false;
    auto widget = widgets_that_got_held_keys().get(held_key_id(event));
    return widget.has_value() && *widget != this;
}

void WebContentView::keyPressEvent(QKeyEvent* event)
{
    if (is_rest_of_key_press_in_other_widget(*event)) {
        event->accept();
        return;
    }
    if (!event->isAutoRepeat())
        did_press_key(*event, *this);

    // NB: Escape is the default unlock gesture of a locked pointer, which the view takes ahead of the shortcuts below.
    if (pointer_is_locked() && event->key() == Qt::Key_Escape) {
        enqueue_native_event(Web::KeyEvent::Type::KeyDown, *event);
        event->accept();
        return;
    }

    if (on_key_press_while_paused) {
        on_key_press_while_paused(*event);
        event->accept();
        return;
    }

    if (m_compositor_layer_picker.has_value()) {
        if (event->key() == Qt::Key_Escape) {
            auto picker = m_compositor_layer_picker.release_value();
            unsetCursor();
            picker.on_cancel();
        }
        event->accept();
        return;
    }

    if (is_node_picker_active()) {
        if (event->key() == Qt::Key_Escape)
            node_picker_cancel();
        event->accept();
        return;
    }

    if (event->key() == Qt::Key_Escape && event->modifiers() == Qt::NoModifier && is_loading() && !visible_find_bar()) {
        stop_loading();
        event->accept();
        return;
    }

    if (m_screenshot_selection_overlay)
        m_screenshot_selection_overlay->page_did_scroll();
    enqueue_native_event(Web::KeyEvent::Type::KeyDown, *event);
}

void WebContentView::keyReleaseEvent(QKeyEvent* event)
{
    if (is_rest_of_key_press_in_other_widget(*event)) {
        event->accept();
        return;
    }

    if (m_compositor_layer_picker.has_value() || is_node_picker_active()) {
        event->accept();
        return;
    }

    enqueue_native_event(Web::KeyEvent::Type::KeyUp, *event);
}

void WebContentView::inputMethodEvent(QInputMethodEvent* event)
{
    if (is_node_picker_active()) {
        event->accept();
        return;
    }

    if (!event->commitString().isEmpty() || event->replacementLength() != 0)
        commit_text_from_input_method(utf16_string_from_qstring(event->commitString()), event->replacementStart(), event->replacementLength());

    set_marked_text_from_input_method(utf16_string_from_qstring(event->preeditString()));
    event->accept();
}

QVariant WebContentView::inputMethodQuery(Qt::InputMethodQuery query) const
{
    if (auto result = input_method_query_for_state(input_method_state(), query, device_pixel_ratio()); result.isValid())
        return result;
    return WebContentViewBase::inputMethodQuery(query);
}

void WebContentView::enterEvent(QEnterEvent* event)
{
    WebContentViewBase::enterEvent(event);
    // A pointer that enters a child, such as an overlay covering the page, enters this view too.
    if (childAt(event->position().toPoint()))
        return;
    // Synthesize a move event when the content is entered so that the window being focused on macOS triggers a hover
    // change.
    QMouseEvent move_event { QEvent::MouseMove, event->position(), event->globalPosition(), Qt::NoButton, QGuiApplication::mouseButtons(), QGuiApplication::keyboardModifiers() };
    mouseMoveEvent(&move_event);
}

void WebContentView::leaveEvent(QEvent* event)
{
    // NB: A locked pointer does not leave, even as the cursor is moved back to the middle of the view.
    if (pointer_is_locked()) {
        WebContentViewBase::leaveEvent(event);
        return;
    }
    handle_pointer_leave();
    WebContentViewBase::leaveEvent(event);
}

void WebContentView::handle_pointer_leave()
{
    if (m_compositor_layer_picker.has_value()) {
        m_compositor_layer_picker->on_leave();
        return;
    }

    if (is_node_picker_active()) {
        clear_node_picker();
        return;
    }

    static QMouseEvent mouse_event { QEvent::Type::Leave, {}, {}, Qt::MouseButton::NoButton, Qt::MouseButton::NoButton, Qt::KeyboardModifier::NoModifier };
    enqueue_native_event(Web::MouseEvent::Type::MouseLeave, mouse_event);
}

void WebContentView::cancel_mouse_press()
{
    static QMouseEvent mouse_event { QEvent::Type::MouseButtonRelease, {}, {}, Qt::MouseButton::NoButton, Qt::MouseButton::NoButton, Qt::KeyboardModifier::NoModifier };
    enqueue_native_event(Web::MouseEvent::Type::MouseCancel, mouse_event);
}

static bool cursor_can_be_moved()
{
    // NB: Wayland does not let a client move the cursor.
    static bool const is_wayland = QGuiApplication::platformName().startsWith(QStringLiteral("wayland"));
    return !is_wayland;
}

void WebContentView::lock_pointer(QString host)
{
    if (pointer_is_locked())
        return;
    // NB: A view that lost the focus while the page asked for the lock does not take the pointer.
    if (!hasFocus()) {
        exit_pointer_lock();
        return;
    }

    m_pointer_lock_host = AK::move(host);
    ++m_pointer_lock_number;
    m_pointer_lock_global_position = QCursor::pos();
    m_pointer_lock_position = mapFromGlobal(m_pointer_lock_global_position);
    m_pointer_lock_reference_position = m_pointer_lock_global_position;
    m_pointer_lock_recentered_position = {};
    m_cursor_before_pointer_lock = cursor();
    m_cursor_requested_while_pointer_locked = {};
    // NB: A tooltip that the last move before the lock asked for does not show up while the pointer is locked.
    m_tooltip_hover_timer.stop();
    hide_tooltip();
    setCursor(Qt::BlankCursor);

    if (auto* window = this->window()->windowHandle()) {
        m_wayland_pointer_lock = WaylandPointerLock::create(
            *window,
            [this] { did_capture_pointer(); },
            [this](double dx, double dy) { send_locked_pointer_move({ dx, dy }); },
            [this] {
                // NB: The compositor ended the lock, as when the window lost focus. The lock is destroyed after the
                //     event that told of it, unless it ended already.
                QTimer::singleShot(0, this, [this, lock_number = m_pointer_lock_number] {
                    if (pointer_is_locked() && m_pointer_lock_number == lock_number)
                        give_up_pointer_lock();
                });
            });
    }
    // NB: A Wayland compositor that cannot lock the pointer leaves nothing to keep it in the view.
    if (!m_wayland_pointer_lock && !cursor_can_be_moved()) {
        give_up_pointer_lock();
        return;
    }
    // NB: The presses, releases and wheel turns of the locked pointer come to the view wherever the cursor is, as one
    //     the Wayland compositor holds in place over the toolbar or the toast would otherwise go to them.
    grabMouse();
    // NB: A Wayland compositor tells when it holds the pointer. Elsewhere the view holds it now: the cursor is moved back
    //     to the middle of the view once it moves far from there, so that it never reaches the edge of the screen. On
    //     macOS the cursor then stays where it is, over the view, and AppKit reports how far the pointer moves.
    if (!m_wayland_pointer_lock) {
        recenter_locked_cursor(m_pointer_lock_global_position);
#if defined(Q_OS_MACOS)
        hold_cursor_for_pointer_lock();
#endif
        did_capture_pointer();
    }
    if (on_pointer_lock_notice)
        on_pointer_lock_notice();
}

// NB: The cursor lands on a whole device pixel, which can be a fraction of a logical pixel away from where it was sent.
static bool is_where_the_cursor_was_moved(QPointF position, QPointF target)
{
    return (position - target).manhattanLength() <= 1;
}

// NB: The cursor cannot leave the screen, so it goes to the middle of the part of the view that the screen shows. It goes
//     there only once it is far from there, so that a move near the middle is one that the pointer made after the move
//     back, and a move near where the cursor was is one that the pointer made before it.
void WebContentView::recenter_locked_cursor(QPointF cursor_position)
{
    auto visible_rect = QRect(mapToGlobal(QPoint(0, 0)), size());
    if (auto* screen = this->screen())
        visible_rect = visible_rect.intersected(screen->geometry());
    if (visible_rect.isEmpty())
        return;
    auto center = visible_rect.center();
    auto distance_from_center = cursor_position - QPointF(center);
    auto recentering_distance = min(visible_rect.width(), visible_rect.height()) / 4.0;
    if (max(AK::abs(distance_from_center.x()), AK::abs(distance_from_center.y())) < recentering_distance)
        return;
    warp_cursor(center);
    m_pointer_lock_recentered_position = QPointF(center);
}

#ifndef AK_OS_MACOS
void WebContentView::warp_cursor(QPoint global_position)
{
    QCursor::setPos(global_position);
}
#endif

void WebContentView::unlock_pointer()
{
    if (!pointer_is_locked())
        return;
    m_pointer_lock_host = {};
    m_wayland_pointer_lock = nullptr;
#if defined(Q_OS_MACOS)
    release_cursor_from_pointer_lock();
#endif
    if (mouseGrabber() == this)
        releaseMouse();

    // https://w3c.github.io/pointerlock/#dfn-exit-pointer-lock
    // The system mouse cursor must be displayed again and positioned at cursor position.
    if (cursor_can_be_moved())
        warp_cursor(m_pointer_lock_global_position.toPoint());
    setCursor(m_cursor_before_pointer_lock);
    if (auto cursor = m_cursor_requested_while_pointer_locked; cursor.has_value()) {
        m_cursor_requested_while_pointer_locked = {};
        update_cursor(cursor.release_value());
    }
    if (on_pointer_lock_notice)
        on_pointer_lock_notice();
}

// NB: The view lets go of the pointer at once, as when it loses the focus, and the page hears of it later.
void WebContentView::give_up_pointer_lock()
{
    unlock_pointer();
    exit_pointer_lock();
}

// NB: A locked pointer stays where it was locked, and its events tell how far it moved, in logical pixels of the screen.
void WebContentView::enqueue_locked_pointer_event(Web::MouseEvent event, QPointF movement)
{
    auto device_pixel_ratio = this->device_pixel_ratio();
    event.position = { m_pointer_lock_position.x() * device_pixel_ratio, m_pointer_lock_position.y() * device_pixel_ratio };
    event.screen_position = { m_pointer_lock_global_position.x() * device_pixel_ratio, m_pointer_lock_global_position.y() * device_pixel_ratio };
    event.locked_pointer_movement = Gfx::FloatPoint { movement.x() * device_pixel_ratio, movement.y() * device_pixel_ratio };
    enqueue_input_event(AK::move(event));
}

void WebContentView::send_locked_pointer_move(QPointF movement)
{
    auto buttons = get_buttons_from_qt_mouse_buttons(QGuiApplication::mouseButtons());
    auto modifiers = get_modifiers_from_qt_keyboard_modifiers(QGuiApplication::keyboardModifiers());
    enqueue_locked_pointer_event(Web::MouseEvent { Web::MouseEvent::Type::MouseMove, {}, {}, Web::UIEvents::MouseButton::None, buttons, modifiers, 0, 0, 0, 0, Web::WheelDeltaPrecision::Discrete, Web::ScrollGesturePhase::None, 0, nullptr }, movement);
}

void WebContentView::mouseMoveEvent(QMouseEvent* event)
{
    if (pointer_is_locked()) {
        // NB: The Wayland lock reports the relative motion itself, also before the compositor engages the lock, so the
        //     moves of the cursor until then are not counted twice.
        //     On macOS, the cursor is held in place, and AppKit reports the relative motion.
#if defined(Q_OS_MACOS)
        bool const motion_is_reported_by_platform = true;
#else
        bool const motion_is_reported_by_platform = m_wayland_pointer_lock != nullptr;
#endif
        if (motion_is_reported_by_platform) {
            event->accept();
            return;
        }
        auto global_position = event->globalPosition();
        if (m_pointer_lock_recentered_position.has_value()) {
            auto recentered_position = *m_pointer_lock_recentered_position;
            // NB: The move of the cursor back to the middle arrives after the moves that the pointer made before it, which
            //     are measured from where the pointer was. The move back is not one of the pointer's.
            if (is_where_the_cursor_was_moved(global_position, recentered_position)) {
                m_pointer_lock_recentered_position = {};
                m_pointer_lock_reference_position = global_position;
                event->accept();
                return;
            }
            // NB: The platform can fold the move back into the moves that the pointer made after it, as X11 folds moves
            //     that come in faster than they are handled, and Windows reports only where the cursor is now. A move
            //     nearer the middle than where the pointer was seen last is one of those, measured from the middle, see
            //     recenter_locked_cursor().
            if ((global_position - recentered_position).manhattanLength() < (global_position - m_pointer_lock_reference_position).manhattanLength()) {
                m_pointer_lock_recentered_position = {};
                m_pointer_lock_reference_position = recentered_position;
            }
        }
        auto delta = global_position - m_pointer_lock_reference_position;
        m_pointer_lock_reference_position = global_position;
        if (!delta.isNull()) {
            send_locked_pointer_move(delta);
            // NB: The cursor is moved back again once the last move back arrived.
            if (mouseGrabber() == this && !m_pointer_lock_recentered_position.has_value())
                recenter_locked_cursor(global_position);
        }
        event->accept();
        return;
    }

    if (m_compositor_layer_picker.has_value()) {
        auto position = node_picker_position_for(*event);
        m_compositor_layer_picker->on_hover({ position.x().value(), position.y().value() });
        event->accept();
        return;
    }

    if (is_node_picker_active()) {
        node_picker_hover(node_picker_position_for(*event));
        event->accept();
        return;
    }

    hide_tooltip();
    m_tooltip_hover_timer.start(600);

    enqueue_native_event(Web::MouseEvent::Type::MouseMove, *event);
    WebContentViewBase::mouseMoveEvent(event);
}

void WebContentView::mousePressEvent(QMouseEvent* event)
{
    if (m_compositor_layer_picker.has_value()) {
        if (event->button() == Qt::MouseButton::LeftButton) {
            auto position = node_picker_position_for(*event);
            auto picker = m_compositor_layer_picker.release_value();
            unsetCursor();
            m_swallows_mouse_release_after_compositor_layer_pick = true;
            picker.on_pick({ position.x().value(), position.y().value() });
        }
        event->accept();
        return;
    }

    if (is_node_picker_active()) {
        if (event->button() == Qt::MouseButton::LeftButton) {
            auto position = node_picker_position_for(*event);
            if (event->modifiers().testFlag(Qt::ControlModifier))
                node_picker_preview(position);
            else
                node_picker_pick(position);
        }
        event->accept();
        return;
    }

    auto elapsed = event->timestamp() - m_last_click_timestamp;
    // NB: A locked pointer stays where it was locked, however far the hidden cursor moves between two presses.
    auto position = pointer_is_locked() ? m_pointer_lock_position : event->position();
    auto distance = (position - m_last_click_position).manhattanLength();

    if (elapsed < static_cast<u64>(QApplication::doubleClickInterval()) && distance < QApplication::startDragDistance()) {
        ++m_click_count;
        if (m_click_count < 1)
            m_click_count = 1;
    } else {
        m_click_count = 1;
    }
    m_last_click_timestamp = event->timestamp();
    m_last_click_position = position;

    enqueue_native_event(Web::MouseEvent::Type::MouseDown, *event);
}

void WebContentView::mouseReleaseEvent(QMouseEvent* event)
{
    if (m_swallows_mouse_release_after_compositor_layer_pick) {
        m_swallows_mouse_release_after_compositor_layer_pick = false;
        event->accept();
        return;
    }

    if (m_compositor_layer_picker.has_value() || is_node_picker_active()) {
        event->accept();
        return;
    }

    enqueue_native_event(Web::MouseEvent::Type::MouseUp, *event);
}

void WebContentView::wheelEvent(QWheelEvent* event)
{
    if (is_node_picker_active()) {
#ifndef AK_OS_MACOS
        // The swipe would not hear of the lift of the fingers.
        cancel_swipe();
#endif
        event->accept();
        return;
    }

    // The momentum that remains of a scroll on a touchpad goes on moving the page by a pixel or so for a while after it
    // looks to have stopped, which a screenshot selection does not wait for.
    auto is_momentum_running_out = first_is_one_of(event->phase(), Qt::ScrollMomentum, Qt::ScrollEnd) && event->pixelDelta().manhattanLength() <= 1;
    if (m_screenshot_selection_overlay && !is_momentum_running_out)
        m_screenshot_selection_overlay->page_did_scroll();

#ifdef AK_OS_MACOS
    // Qt makes a second wheel event of some scroll events, with no delta and the phase and time of the first, whose
    // phase would read as an end of the gesture, or a beginning of another, in its own right.
    bool repeats_last_wheel_event = event->phase() == m_last_wheel_event_phase && event->timestamp() == m_last_wheel_event_timestamp;
    m_last_wheel_event_phase = event->phase();
    m_last_wheel_event_timestamp = event->timestamp();
    if (repeats_last_wheel_event && event->pixelDelta().isNull() && event->angleDelta().isNull()) {
        event->accept();
        return;
    }

    // Qt ends a scroll if momentum hasn't already begun, and begins another with the momentum it did not see coming.
    // Check what the underlying scroll event says: hold Qt's ScrollEnd back while momentum is about to follow it, and
    // drop it for that momentum, labelled as such, or send it ahead of whatever else comes.
    auto momentum_transition = take_appkit_scroll_momentum_transition_for(*event);
    if (auto wheel_end = AK::exchange(m_wheel_end_awaiting_momentum, nullptr)) {
        if (momentum_transition != AppKitScrollMomentumTransition::Began)
            enqueue_native_event(Web::MouseEvent::Type::MouseWheel, *wheel_end);
    }
    if (momentum_transition == AppKitScrollMomentumTransition::WillBegin) {
        m_wheel_end_awaiting_momentum.reset(event->clone());
        event->accept();
        return;
    }
    if (momentum_transition == AppKitScrollMomentumTransition::Began) {
        enqueue_native_event(Web::MouseEvent::Type::MouseWheel, *event, Web::ScrollGesturePhase::Momentum);
        return;
    }
#else
    if (take_wheel_event_for_swipe(*event)) {
        event->accept();
        return;
    }
#endif

    enqueue_native_event(Web::MouseEvent::Type::MouseWheel, *event);
}

// The swipe keeps the rest of the gesture's wheel events from the page, so nothing else ends the gesture for the
// compositor.
void WebContentView::end_scroll_gesture_for_swipe(Web::MouseEvent const& wheel_event)
{
    auto gesture_end = wheel_event.clone_without_browser_data();
    gesture_end.wheel_delta_x = 0;
    gesture_end.wheel_delta_y = 0;
    gesture_end.wheel_tick_120ths_x = 0;
    gesture_end.wheel_tick_120ths_y = 0;
    gesture_end.scroll_gesture_phase = Web::ScrollGesturePhase::Ended;
    gesture_end.ui_took_over_scroll_gesture = true;
    enqueue_input_event(AK::move(gesture_end));
}

#ifndef AK_OS_MACOS
void WebContentView::track_scroll_gesture_as_swipe(Web::MouseEvent const& wheel_event, u64 gesture)
{
    // The step the page answered for says which way the swipe goes, as the fingers may have turned around since.
    bool goes_back = wheel_event.wheel_delta_x < 0;
    if (goes_back ? !can_navigate_back() : !can_navigate_forward())
        return;
    if (!m_swipe_tracker.start_swipe(gesture, goes_back))
        return;
    end_scroll_gesture_for_swipe(wheel_event);

    if (!m_swipe_indicator)
        m_swipe_indicator = make<SwipeIndicator>(*this);
    m_swipe_indicator->show(goes_back, m_swipe_tracker.progress());
}

bool WebContentView::take_wheel_event_for_swipe(QWheelEvent const& event)
{
    bool was_swiping = m_swipe_tracker.is_swiping();
    switch (m_swipe_tracker.route_wheel_event(event.phase(), wheel_delta_from_qt_event(event).delta)) {
    case SwipeTracker::Recipient::Page:
        // The event can begin another gesture, if the end of the one that swiped never arrived.
        if (was_swiping && !m_swipe_tracker.is_swiping())
            m_swipe_indicator->hide_at_once();
        return false;
    case SwipeTracker::Recipient::Nobody:
        return true;
    case SwipeTracker::Recipient::Swipe:
        break;
    }

    bool goes_back = m_swipe_tracker.goes_back();
    auto progress = m_swipe_tracker.progress();
    m_swipe_indicator->show(goes_back, progress);
    if (event.phase() != Qt::ScrollEnd)
        return true;
    if (progress == 1) {
        m_swipe_indicator->confirm();
        traverse_the_history_by_delta(goes_back ? -1 : 1);
    } else {
        m_swipe_indicator->hide();
    }
    return true;
}

void WebContentView::cancel_swipe()
{
    m_swipe_tracker.cancel_swipe();
    if (m_swipe_indicator)
        m_swipe_indicator->hide_at_once();
}
#endif

void WebContentView::mouseDoubleClickEvent(QMouseEvent* event)
{
    // NOTE: Qt calls this instead of mousePressEvent on the 2nd click. Forward to mousePressEvent so our click
    //       counting logic handles double and triple clicks uniformly.
    mousePressEvent(event);
}

void WebContentView::dragEnterEvent(QDragEnterEvent* event)
{
    if (is_node_picker_active()) {
        event->ignore();
        return;
    }

    if (!event->mimeData()->hasUrls())
        return;

    // The page gets every file as an attachment of a single message.
    if (static_cast<size_t>(event->mimeData()->urls().size()) > IPC::MAX_MESSAGE_FD_COUNT) {
        event->ignore();
        return;
    }

    enqueue_native_event(Web::DragEvent::Type::DragStart, *event);
    event->acceptProposedAction();
}

void WebContentView::dragMoveEvent(QDragMoveEvent* event)
{
    if (is_node_picker_active()) {
        event->ignore();
        return;
    }

    enqueue_native_event(Web::DragEvent::Type::DragMove, *event);
    event->acceptProposedAction();
}

void WebContentView::dragLeaveEvent(QDragLeaveEvent*)
{
    if (is_node_picker_active())
        return;

    // QDragLeaveEvent does not contain any mouse position or button information.
    Web::DragEvent event {};
    event.type = Web::DragEvent::Type::DragEnd;

    enqueue_input_event(AK::move(event));
}

void WebContentView::dropEvent(QDropEvent* event)
{
    if (is_node_picker_active()) {
        event->ignore();
        return;
    }

    enqueue_native_event(Web::DragEvent::Type::Drop, *event);
    event->acceptProposedAction();
}

void WebContentView::focusInEvent(QFocusEvent*)
{
    update_page_focus();
    update_input_panel();
#if !defined(Q_OS_MACOS)
    // Notify Orca that the document now has focus. This handles the case where the user navigates from the address bar
    // to the document area by tabbing or clicking. The 1000ms timer in on_accessibility_tree_received skips this
    // notification when another widget had focus — so we do it here instead.
    announce_accessibility_focus();
#endif
}

// Whether the focused field asks for an input panel, such as an on-screen keyboard. A field with inputmode=none asks
// for no virtual keyboard.
static bool wants_input_panel(WebView::ViewImplementation::InputMethodState const& state)
{
    return state.is_enabled && state.input_mode != Web::HTML::InputMode::None;
}

void WebContentView::focusOutEvent(QFocusEvent*)
{
#ifndef AK_OS_MACOS
    // The window system may not tell this window of the lift of the fingers once another one has the focus.
    cancel_swipe();
#endif
    if (m_data_list_popup)
        m_data_list_popup->dismiss();
    // NB: The page hears of the focus only once the events of a change of focus have all arrived, and not at all if the
    //     view has the focus again by then. So it is told to exit pointer lock, as the view lets go of the pointer.
    if (pointer_is_locked())
        give_up_pointer_lock();
    update_page_focus();

    // NB: As QWidget::focusOutEvent() does, close the input panel of a field that loses the focus.
    if (exchange(m_focused_field_wants_input_panel, false) && qApp->autoSipEnabled())
        QGuiApplication::inputMethod()->hide();
}

void WebContentView::update_input_panel()
{
    if (!hasFocus() || !qApp->autoSipEnabled())
        return;

    auto wants_panel = wants_input_panel(input_method_state());
    if (exchange(m_focused_field_wants_input_panel, wants_panel) != wants_panel)
        QGuiApplication::inputMethod()->setVisible(wants_panel);
}

// Asks for the input panel when a click leaves a field that wants one focused, as a native text field does on each
// click. A click on a field that has the focus already thus brings back a panel that the user closed.
// NB: The page reports its input method state before it finishes handling the mouseup, so the state is the one the
//     click left behind.
void WebContentView::show_input_panel_for_click()
{
    if (hasFocus() && qApp->autoSipEnabled() && wants_input_panel(input_method_state()))
        QGuiApplication::inputMethod()->show();
}

void WebContentView::update_page_focus()
{
    // A change of the active window and the change of focus it leads to arrive as separate events. Instead of trusting
    // individual events, evaluate the resulting focus state once they have all arrived.
    QTimer::singleShot(0, this, [this] {
        set_has_system_focus(hasFocus());
    });
}

Optional<WebContentView::Paintable> WebContentView::current_paintable() const
{
    auto frame = backing_stores().displayed_frame();
    if (!frame.has_value())
        return {};
    return Paintable {
        .shared_image_buffer = frame->shared_image_buffer,
        .bitmap_size = frame->size,
        .bitmap_id = frame->bitmap_id.value_or(-1),
        .page_id = frame->bitmap_id.has_value() ? backing_stores_page_id() : 0,
    };
}

void WebContentView::schedule_repaint()
{
#if defined(LADYBIRD_QT_USE_VULKAN_WINDOW) || defined(LADYBIRD_QT_USE_IOSURFACE_LAYER)
#    ifdef LADYBIRD_QT_USE_VULKAN_WINDOW
    m_frame_read_from_gpu = {};
#    endif
    if (is_shown_by_page_host())
        m_page_host->present_frame_of_shown_view();
    else
        update();
#else
#    ifdef LADYBIRD_QT_USE_WIN32_PAGE_WINDOW
    if (m_page_host)
        m_page_host->update_view_in_hub(*this);
#    endif
    update();
#endif
}

bool WebContentView::is_shown_by_page_host() const
{
    return m_page_host && m_page_host->shows(*this);
}

void WebContentView::show_in_page_host_of_its_own()
{
    m_page_host_of_its_own = make<PageHost>(*this);
    m_page_host_of_its_own->add_view(*this);
    m_page_host_of_its_own->show_view(this);
}

// Qt paints the view itself wherever its page host does not show its page.
void WebContentView::did_change_whether_page_host_shows_view()
{
#ifndef AK_OS_MACOS
    if (!is_shown_by_page_host())
        cancel_swipe();
#endif
#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    update_whether_qt_paints_view();
#else
    update();
#endif
}

#if !defined(LADYBIRD_QT_USE_IOSURFACE_LAYER)
void WebContentView::paintEvent(QPaintEvent*)
{
#    ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
    if (is_shown_by_page_host())
        m_page_host->browser_window_commits_after_painting_page();
#    endif

    QPainter painter(this);
    painter.scale(1 / device_pixel_ratio(), 1 / device_pixel_ratio());

    auto paintable = current_paintable();
    auto const* view_whose_frame_to_paint = this;
    if (!paintable.has_value() && is_shown_by_page_host()) {
        if (auto const* view_shown_before = m_page_host->view_shown_before_whose_frame_qt_paints()) {
            view_whose_frame_to_paint = view_shown_before;
            paintable = view_shown_before->current_paintable();
        }
    }
    RefPtr<Gfx::Bitmap const> bitmap;
    Gfx::IntSize bitmap_size;
    if (paintable.has_value()) {
        bitmap = view_whose_frame_to_paint->cpu_bitmap_to_paint(*paintable);
        bitmap_size = paintable->bitmap_size;
    }

    if (bitmap) {
        QImage q_image(bitmap->scanline_u8(0), bitmap->width(), bitmap->height(), bitmap->pitch(), QImage::Format_RGB32);
        QRect source_rect(0, 0, bitmap_size.width(), bitmap_size.height());

        auto background_color = page_background_color();
        auto fallback_color = QColor(background_color.red(), background_color.green(), background_color.blue());

        if (scales_frames_to_fit() && !bitmap_size.is_empty()) {
            auto destination = rect_fitting_frame(bitmap_size, m_viewport_size);
            painter.fillRect(QRect(0, 0, m_viewport_size.width(), m_viewport_size.height()), fallback_color);
            painter.setRenderHint(QPainter::SmoothPixmapTransform);
            painter.drawImage(QRect(destination.x(), destination.y(), destination.width(), destination.height()), q_image, source_rect);
            return;
        }

        painter.drawImage(QPoint(0, 0), q_image, source_rect);

        if (bitmap_size.width() < m_viewport_size.width()) {
            painter.fillRect(bitmap_size.width(), 0, m_viewport_size.width() - bitmap_size.width(), bitmap->height(), fallback_color);
        }
        if (bitmap_size.height() < m_viewport_size.height()) {
            painter.fillRect(0, bitmap_size.height(), m_viewport_size.width(), m_viewport_size.height() - bitmap_size.height(), fallback_color);
        }

        return;
    }

    auto background_color = page_background_color();
    QRegion background { QRect(0, 0, m_viewport_size.width(), m_viewport_size.height()) };
#    ifdef LADYBIRD_QT_USE_VULKAN_WINDOW
    // NB: Filling the part of the widget under the page's window would only touch memory that nobody sees. During a
    //     resize, that is most of a window-sized buffer at every step.
    background -= rect_covered_by_page_window();
#    endif
    for (auto const& rect : background)
        painter.fillRect(rect, QColor(background_color.red(), background_color.green(), background_color.blue()));
}
#endif

#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
void WebContentView::paintEvent(QPaintEvent*)
{
    // Qt still sends paint events to a view that paints on screen, which has no paint engine to paint with.
    if (testAttribute(Qt::WA_PaintOnScreen))
        return;
    // Qt paints the view only while an overlay hides the page layer, and the chrome color lies behind the overlay.
    QPainter painter(this);
    painter.fillRect(rect(), ChromeStyle::chrome_background(window()->palette()));
}
#endif

#ifndef LADYBIRD_QT_USE_VULKAN_WINDOW
RefPtr<Gfx::Bitmap const> WebContentView::cpu_bitmap_of(Paintable const& paintable) const
{
    if (!paintable.shared_image_buffer)
        return {};
    return paintable.shared_image_buffer->bitmap_if_present();
}

RefPtr<Gfx::Bitmap const> WebContentView::cpu_bitmap_to_paint(Paintable const& paintable) const
{
#    ifdef LADYBIRD_QT_USE_WIN32_PAGE_WINDOW
    // The page's window covers the view while it shows the page, so there is nothing of the frame for Qt to paint then.
    if (m_page_host && m_page_host->page_window_shows_page_of(*this))
        return {};
#    endif
    return cpu_bitmap_of(paintable);
}
#endif

// The page as the view currently shows it, in device pixels.
QImage WebContentView::visible_snapshot() const
{
    auto paintable = current_paintable();
    if (!paintable.has_value())
        return {};

    if (auto bitmap = cpu_bitmap_of(*paintable)) {
        auto width = min(bitmap->width(), paintable->bitmap_size.width());
        auto height = min(bitmap->height(), paintable->bitmap_size.height());
        if (width <= 0 || height <= 0)
            return {};

#ifdef AK_OS_MACOS
        // The Compositor announces a frame once its GPU work is scheduled, not once it's done. Reading the surface
        // on the CPU needs it locked, which also waits for those pending GPU writes — without the lock, a snapshot
        // of a page that redraws every frame can catch it half-drawn.
        auto const& surface = paintable->shared_image_buffer->iosurface_handle();
        if (!surface.lock_read_only())
            return {};
        ScopeGuard unlock_surface = [&] { surface.unlock_read_only(); };
#endif
        QImage image(bitmap->scanline_u8(0), bitmap->width(), bitmap->height(), bitmap->pitch(), QImage::Format_RGB32);
        return image.copy(0, 0, width, height);
    }

    return {};
}

bool WebContentView::holds_displayed_frame() const
{
    auto paintable = current_paintable();
    return paintable.has_value() && paintable->shared_image_buffer;
}

void WebContentView::take_visible_snapshot(Function<void(QImage)> on_snapshot)
{
    if (holds_displayed_frame() || !current_paintable().has_value()) {
        on_snapshot(visible_snapshot());
        return;
    }

    take_frame_snapshot([self = QPointer { this }, on_snapshot = AK::move(on_snapshot)](Optional<Gfx::ShareableBitmap> snapshot) {
        if (!self)
            return;
        auto const* bitmap = snapshot.has_value() && snapshot->is_valid() ? snapshot->bitmap() : nullptr;
        if (!bitmap) {
            on_snapshot({});
            return;
        }
        QImage image(bitmap->scanline_u8(0), bitmap->width(), bitmap->height(), bitmap->pitch(), QImage::Format_RGB32);
        on_snapshot(image.copy());
    });
}

bool WebContentView::has_frame_at_viewport_size() const
{
    auto frame = backing_stores().displayed_frame();
    if (!frame.has_value() || frame->size != m_viewport_size || frame->device_pixel_ratio != device_pixel_ratio())
        return false;
    // A remote layer has no local image. A local image without a bitmap ID is a backup from an earlier page.
    return !frame->shared_image_buffer || frame->bitmap_id.has_value();
}

void WebContentView::add_frame_notification_interest()
{
    if (m_frame_notification_interest++ == 0)
        set_wants_frame_notifications(true);
}

void WebContentView::remove_frame_notification_interest()
{
    VERIFY(m_frame_notification_interest > 0);
    if (--m_frame_notification_interest == 0)
        set_wants_frame_notifications(false);
}

namespace {

static constexpr int PAGE_OVERLAY_MAXIMUM_WIDTH = 640;
static constexpr int PAGE_OVERLAY_MARGIN = 32;
static constexpr int CRASH_SCREEN_ICON_SPACING = 16;

static QString crash_screen_message()
{
    return WebContentView::tr("Something went wrong while showing this page. Your other tabs are fine.");
}

class CrashOverlayIcon final : public QWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit CrashOverlayIcon(QWidget* parent)
        : QWidget(parent)
    {
        setFixedSize(40, 40);
    }

protected:
    virtual void paintEvent(QPaintEvent*) override
    {
        QPainter painter(this);
        create_chrome_icon(ChromeIcon::Warning, Theme::panel().muted).paint(&painter, rect());
    }
};

}

// Everything sits left-aligned in one centered column that scrolls over the page, in the colors of the window.
class PageOverlay final : public QScrollArea {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit PageOverlay(QWidget* parent)
        : QScrollArea(parent)
    {
        setFrameShape(QFrame::NoFrame);
        setWidgetResizable(true);
        setBackgroundRole(QPalette::Window);
        viewport()->setBackgroundRole(QPalette::Window);
        apply_interface_palette();

        // Qt scrolls opaque content by moving the pixels it painted before, which leaves stale text behind the
        // translucent fields of a review inside this native view. Transparent content is repainted instead, on top of
        // the viewport's background.
        m_content = new QWidget(this);
        setWidget(m_content);
        m_content->setAutoFillBackground(false);

        m_column = new QWidget(m_content);
        m_column->setMaximumWidth(PAGE_OVERLAY_MAXIMUM_WIDTH);

        // Centering through stretches rather than alignment lets a review's wrapped text claim the height it needs at
        // the width it is given.
        auto* column_row = new QHBoxLayout;
        column_row->addStretch();
        column_row->addWidget(m_column, 1);
        column_row->addStretch();

        m_layout = new QVBoxLayout(m_content);
        m_layout->setContentsMargins(PAGE_OVERLAY_MARGIN, PAGE_OVERLAY_MARGIN, PAGE_OVERLAY_MARGIN, PAGE_OVERLAY_MARGIN);
        m_layout->addStretch();
        m_layout->addLayout(column_row);
        m_layout->addStretch();
    }

    QWidget& content() { return *m_content; }
    QWidget& column() { return *m_column; }

    virtual bool event(QEvent* event) override
    {
        if (event->type() == QEvent::PaletteChange)
            apply_interface_palette();
        return QScrollArea::event(event);
    }

    // The column reaches from the top of the tab to its bottom rather than being centered in it.
    void set_fills_height()
    {
        m_fills_height = true;
        m_layout->setStretch(0, 0);
        m_layout->setStretch(1, 1);
        m_layout->setStretch(2, 0);
    }

    // The column takes all of the tab rather than being centered in it, so a review's full report gets as much room as
    // the tab has.
    void set_fills_tab(bool fills_tab)
    {
        m_layout->setStretch(1, fills_tab || m_fills_height ? 1 : 0);
        m_column->setMaximumWidth(fills_tab ? QWIDGETSIZE_MAX : PAGE_OVERLAY_MAXIMUM_WIDTH);
    }

private:
    // The overlay is in the interface theme's colors, like the review it holds, whichever appearance Qt's palette has.
    void apply_interface_palette()
    {
        // Setting the palette changes it, which would bring us back here.
        if (m_is_applying_interface_palette)
            return;
        m_is_applying_interface_palette = true;
        setPalette(QPalette {});
        setPalette(Theme::interface_palette(palette()));
        m_is_applying_interface_palette = false;
    }

    QWidget* m_content { nullptr };
    QWidget* m_column { nullptr };
    QVBoxLayout* m_layout { nullptr };
    bool m_fills_height { false };
    bool m_is_applying_interface_palette { false };
};

class CrashOverlayUrlLabel final : public QLabel {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit CrashOverlayUrlLabel(QWidget* parent)
        : QLabel(parent)
    {
        setSizePolicy(QSizePolicy::Ignored, QSizePolicy::Fixed);
        setAlignment(Qt::AlignLeft | Qt::AlignVCenter);
        setForegroundRole(QPalette::PlaceholderText);
    }

    void set_url_text(QString const& text)
    {
        m_url_text = text;
        update_elided_text();
    }

private:
    virtual void resizeEvent(QResizeEvent* event) override
    {
        QLabel::resizeEvent(event);
        update_elided_text();
    }

    void update_elided_text()
    {
        setText(fontMetrics().elidedText(m_url_text, Qt::ElideMiddle, width()));
    }

    QString m_url_text;
};

void WebContentView::close_select_dropdown_after_crash()
{
    if (m_data_list_popup) {
        m_data_list_popup->close_without_reporting();
        m_data_list_popup->on_closed = nullptr;
    }
    ++m_select_dropdown_crash_count;
    m_select_dropdown->close_without_reporting();
    m_select_dropdown->on_closed = nullptr;
}

void WebContentView::set_crash_overlay_visible(bool visible)
{
    if (!visible) {
        if (m_crash_overlay) {
            auto overlay_had_focus = m_crash_overlay->isAncestorOf(QApplication::focusWidget());
            m_crash_overlay->hide();
            if (overlay_had_focus)
                setFocus(Qt::OtherFocusReason);
        }
        schedule_repaint();
        return;
    }

    if (!m_crash_overlay) {
        // The review below sits in the same column as the message above, so it reads as part of it.
        m_crash_overlay = new PageOverlay(this);
        auto* content = &m_crash_overlay->content();
        auto* column = &m_crash_overlay->column();

        // The icon stands beside the heading, level with its title however far the message wraps.
        auto* header = new QWidget(column);
        auto* icon = new CrashOverlayIcon(header);

        // The heading's lines sit close together, and the groups of the screen further apart, as in the review.
        auto* heading = new QWidget(header);
        auto* heading_layout = new QVBoxLayout(heading);
        heading_layout->setContentsMargins(0, 0, 0, 0);
        heading_layout->setSpacing(ReportReview::item_spacing);

        m_crash_overlay_title = ReportReview::create_title({}, heading);

        m_crash_overlay_url = new CrashOverlayUrlLabel(heading);

        m_crash_overlay_message = new QLabel(heading);
        m_crash_overlay_message->setWordWrap(true);
        m_crash_overlay_message->setForegroundRole(QPalette::PlaceholderText);
        m_crash_overlay_message->setTextInteractionFlags(Qt::TextSelectableByMouse);

        m_crash_overlay_reload_button = new QPushButton(tr("Reload"), column);
        m_crash_overlay_reload_button->setStyleSheet(ChromeStyle::primary_button_style_sheet());
        // NB: The style sheet draws the button over all of its widget, so the layout must place the widget itself
        //     rather than the smaller native button inside it, or the column clips the button's edges.
        m_crash_overlay_reload_button->setAttribute(Qt::WA_LayoutUsesWidgetRect);
        QObject::connect(m_crash_overlay_reload_button, &QPushButton::clicked, this, [this] {
            reload();
        });

        m_crash_overlay_reload_shortcut = new QShortcut(QKeySequence(Qt::Key_Return), content);
        m_crash_overlay_reload_shortcut->setContext(Qt::WidgetWithChildrenShortcut);
        QObject::connect(m_crash_overlay_reload_shortcut, &QShortcut::activated, m_crash_overlay_reload_button, &QPushButton::click);

        heading_layout->addWidget(m_crash_overlay_title);
        heading_layout->addWidget(m_crash_overlay_url);
        heading_layout->addWidget(m_crash_overlay_message);

        auto* header_layout = new QHBoxLayout(header);
        header_layout->setContentsMargins(0, 0, 0, 0);
        header_layout->setSpacing(CRASH_SCREEN_ICON_SPACING);
        header_layout->addWidget(icon, 0, Qt::AlignTop);
        header_layout->addWidget(heading, 1);

        auto* column_layout = new QVBoxLayout(column);
        column_layout->setContentsMargins(0, 0, 0, 0);
        column_layout->setSpacing(ReportReview::group_spacing);
        column_layout->addWidget(header);
        column_layout->addWidget(m_crash_overlay_reload_button, 0, Qt::AlignLeft);
        if (WebView::CrashReport::is_supported()) {
            m_crash_report_container = new QWidget(column);
            auto* container_layout = new QVBoxLayout(m_crash_report_container);
            container_layout->setContentsMargins(0, 0, 0, 0);
            column_layout->addWidget(m_crash_report_container);
        }
    }

    // Each crash has a report of its own, so whatever was shown about an earlier one goes.
    if (m_crash_report_review) {
        delete m_crash_report_review;
        m_crash_report_review = nullptr;
        m_crash_overlay->set_fills_tab(false);
    }
    if (m_crash_report_container)
        m_crash_report_container->hide();
    m_crash_overlay_url->show();
    if (crash_overlay_is_for_memory_limit()) {
        m_crash_overlay_title->setText(tr("This tab ran out of memory"));
        m_crash_overlay_message->setText(tr("This page used too much memory, so it was stopped."));
    } else {
        m_crash_overlay_title->setText(tr("This tab crashed"));
        m_crash_overlay_message->setText(crash_screen_message());
    }
    m_crash_overlay_reload_button->show();
    m_crash_overlay_reload_shortcut->setEnabled(true);

    m_crash_overlay_url->set_url_text(qstring_from_ak_string(crash_overlay_failed_url()));
    m_crash_overlay->setGeometry(rect());
    m_crash_overlay->show();
    m_crash_overlay->raise();
    m_crash_overlay_reload_button->setFocus(Qt::OtherFocusReason);

    // The report is often written after the crash screen appears, in which case it is shown once it is saved.
    show_crash_report_review();
    schedule_repaint();
}

// A tab opened only for a review lets go of what it showed over its page once the user takes the tab elsewhere.
void WebContentView::leave_report_review()
{
    QWidget* web_compat_report_overlays[] = { m_screenshot_selection_overlay, m_screenshot_viewer, m_web_compat_report_overlay };
    for (auto* overlay : web_compat_report_overlays) {
        if (!overlay)
            continue;
        overlay->hide();
        overlay->deleteLater();
    }
    m_web_compat_report_overlay = nullptr;

    if (m_crash_overlay && !m_crash_overlay->isHidden() && !crash_overlay_active())
        set_crash_overlay_visible(false);
    schedule_repaint();
}

// The page's dumps are taken right away, so the report describes the page as it was when the user asked. The user
// selects what they saw on the page itself, and reviews the report in a tab of its own.
void WebContentView::start_web_compat_report()
{
    if (m_screenshot_selection_overlay)
        return;

    WebCompatReportCapture capture {
        .page = describe_page(),
        .screenshot = {},
        .page_dumps = request_page_dumps(),
    };
    select_web_compat_report_screenshot([this, capture = AK::move(capture)](QImage screenshot) mutable {
        capture.screenshot = AK::move(screenshot);
        if (on_request_web_compat_report_review)
            on_request_web_compat_report_review(AK::move(capture));
    });
}

// A report's screenshot is selected on the page itself, both when the report starts and when its review takes another.
// Without a frame to select from, the report goes without one.
void WebContentView::select_web_compat_report_screenshot(Function<void(QImage)> on_selected, Function<void()> on_close)
{
    if (m_screenshot_selection_overlay)
        return;

    take_visible_snapshot([this, on_selected = AK::move(on_selected), on_close = AK::move(on_close)](QImage frame) mutable {
        if (frame.isNull() || m_screenshot_selection_overlay) {
            if (on_close)
                on_close();
            on_selected({});
            return;
        }
        select_screenshot(frame, ScreenshotSelectionOverlay::Purpose::ReportIssue, AK::move(on_close)).on_finished = AK::move(on_selected);
    });
}

// The tab was opened only for the review, so no web content runs behind it, and leaving the review closes it.
void WebContentView::review_web_compat_report(WebCompatReportCapture capture)
{
    if (m_web_compat_report_overlay)
        return;

    m_web_compat_report_overlay = new PageOverlay(this);
    m_web_compat_report_overlay->set_fills_height();
    auto* column = &m_web_compat_report_overlay->column();

    auto* review = new WebCompatReportReview(AK::move(capture.page), AK::move(capture.screenshot), column);
    auto* column_layout = new QVBoxLayout(column);
    column_layout->setContentsMargins(0, 0, 0, 0);
    column_layout->addWidget(review);

    review->on_select_screenshot = [this, review = QPointer { review }] {
        if (!on_request_web_compat_report_screenshot)
            return;
        on_request_web_compat_report_screenshot([review](QImage screenshot) {
            if (!review)
                return;
            review->set_screenshot(AK::move(screenshot));
            review->setFocus(Qt::OtherFocusReason);
        });
    };
    review->on_view_screenshot = [this](QImage const& screenshot) {
        if (screenshot.isNull() || m_screenshot_viewer)
            return;

        auto* viewer = new ScreenshotViewer(screenshot, this);
        m_screenshot_viewer = viewer;
        auto focus_to_restore = show_transient_overlay(*viewer);
        viewer->on_closed = [this, viewer, focus_to_restore] {
            close_transient_overlay(*viewer, focus_to_restore);
        };
    };
    review->on_exit = [this] {
        if (on_close)
            on_close();
    };
    review->on_close_tab = [this] {
        if (on_close_web_compat_report_tab)
            on_close_web_compat_report_tab();
    };
    // The review is part of the overlay and cannot outlive it, even once leaving the review has let go of the overlay.
    review->on_report_text_visibility_change = [overlay = m_web_compat_report_overlay](bool visible) {
        overlay->set_fills_tab(visible);
    };

    capture.page_dumps
        ->when_resolved([review = QPointer { review }](String& page_dumps) {
            if (review)
                review->set_page_dumps(AK::move(page_dumps));
        })
        .when_rejected([](Error const& error) {
            warnln("Could not dump the page for a web compatibility report: {}", error);
        });
    HubConnection::the().fetch_platform_features_description([review = QPointer { review }](ByteString description) {
        if (review)
            review->set_platform_features(description);
    });

    m_web_compat_report_overlay->setGeometry(rect());
    m_web_compat_report_overlay->show();
    m_web_compat_report_overlay->raise();
    review->setFocus(Qt::OtherFocusReason);
    schedule_repaint();
}

// The selection shows a frame taken earlier, so the user selects what they saw, even while the page underneath changes.
ScreenshotSelectionOverlay& WebContentView::select_screenshot(QImage const& frame, ScreenshotSelectionOverlay::Purpose purpose, Function<void()> on_close)
{
    VERIFY(!m_screenshot_selection_overlay);

    auto* overlay = new ScreenshotSelectionOverlay(frame, this, purpose);
    m_screenshot_selection_overlay = overlay;
    auto focus_to_restore = show_transient_overlay(*overlay);
    // The overlay follows the page's frames while it scrolls underneath.
    add_frame_notification_interest();
    overlay->on_close = [this, overlay, focus_to_restore, on_close = AK::move(on_close)] {
        remove_frame_notification_interest();
        close_transient_overlay(*overlay, focus_to_restore);
        if (on_close)
            on_close();
    };
    overlay->on_request_page_frame = [this](Function<void(QImage)> on_frame) { take_visible_snapshot(AK::move(on_frame)); };
    overlay->on_page_visibility_change = [this] { schedule_repaint(); };
    return *overlay;
}

// The user selects the part of the page to save, or saves all of the page they see or the whole page. Without a frame
// to select from, what the page shows is saved.
void WebContentView::start_screenshot()
{
    if (m_screenshot_selection_overlay)
        return;

    take_visible_snapshot([this](QImage frame) {
        if (m_screenshot_selection_overlay)
            return;
        if (frame.isNull()) {
            take_and_save_screenshot(ScreenshotType::Visible);
            return;
        }

        auto& overlay = select_screenshot(frame, ScreenshotSelectionOverlay::Purpose::SaveScreenshot);
        overlay.on_finished = [this](QImage screenshot) {
            auto image = screenshot.convertToFormat(QImage::Format_ARGB32);
            auto bitmap = MUST(Gfx::Bitmap::create_wrapper(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Unpremultiplied, { image.width(), image.height() }, image.bytesPerLine(), image.bits()));
            save_screenshot(*bitmap);
        };
        overlay.on_full_page_requested = [this] {
            take_and_save_screenshot(ScreenshotType::Full);
        };
    });
}

// An overlay shown for a moment, such as to select or view a screenshot, hands the focus back once it is done.
QPointer<QWidget> WebContentView::show_transient_overlay(QWidget& overlay)
{
    auto focus_to_restore = QPointer { QApplication::focusWidget() };
    overlay.show();
    overlay.raise();
    overlay.setFocus(Qt::OtherFocusReason);
    schedule_repaint();
    return focus_to_restore;
}

void WebContentView::close_transient_overlay(QWidget& overlay, QPointer<QWidget> const& focus_to_restore)
{
    overlay.deleteLater();
    schedule_repaint();
    if (focus_to_restore)
        focus_to_restore->setFocus(Qt::OtherFocusReason);
}

PageOverlays WebContentView::overlays() const
{
    return {
        .until_first_frame = m_crash_overlay,
        .web_compat_report = m_web_compat_report_overlay,
        .screenshot_selection = m_screenshot_selection_overlay,
        .screenshot_viewer = m_screenshot_viewer,
    };
}

namespace {

class FloatingSurfaceWatcher final : public QObject {
public:
    AK_ALLOC_WITH_KMALLOC;

    FloatingSurfaceWatcher(QWidget& surface, Function<void()> on_shown_or_hidden)
        : QObject(&surface)
        , m_on_shown_or_hidden(AK::move(on_shown_or_hidden))
    {
        surface.installEventFilter(this);
    }

private:
    virtual bool eventFilter(QObject*, QEvent* event) override
    {
        if (event->type() == QEvent::Show || event->type() == QEvent::Hide)
            m_on_shown_or_hidden();
        return false;
    }

    Function<void()> m_on_shown_or_hidden;
};

}

void WebContentView::add_floating_surface(QWidget& surface, FloatingSurfaceStay stay)
{
    if (any_of(m_floating_surfaces, [&](auto const& floating) { return floating.surface == &surface; }))
        return;
    auto* watcher = new FloatingSurfaceWatcher(surface, [view = QPointer { this }] {
        if (view)
            view->schedule_repaint();
    });
    m_floating_surfaces.append({ .surface = &surface, .watcher = watcher, .stay = stay });

    // A surface that already shows gets no event of being shown over this view.
    if (surface.isVisible())
        schedule_repaint();
}

void WebContentView::remove_floating_surface(QWidget& surface)
{
    auto removed = m_floating_surfaces.remove_all_matching([&](auto const& floating) {
        if (floating.surface != &surface)
            return false;
        delete floating.watcher.data();
        return true;
    });
    if (removed)
        schedule_repaint();
}

void WebContentView::set_suggestions_over_page(bool suggestions_over_page)
{
    if (m_suggestions_over_page == suggestions_over_page)
        return;
    m_suggestions_over_page = suggestions_over_page;
    schedule_repaint();
}

bool WebContentView::has_floating_surface_over_page() const
{
    return m_suggestions_over_page || any_of(m_floating_surfaces, [](auto const& floating) { return floating.surface && floating.surface->isVisible(); });
}

// Qt paints the page itself while something covers it, which is fastest from CPU memory. Switching costs the page all
// its backing stores, so a page under a floating surface that comes and goes quickly keeps them, and Qt reads its
// frames back from GPU memory meanwhile.
bool WebContentView::presents_from_cpu_memory_while_covered() const
{
    return is_page_covered_by_overlay() || any_of(m_floating_surfaces, [](auto const& floating) {
        return floating.stay == FloatingSurfaceStay::UntilDismissed && floating.surface && floating.surface->isVisible();
    });
}

void WebContentView::show_crash_report_review()
{
    if (!m_crash_report_container || m_crash_report_review)
        return;

    auto report_name = crash_report_name();
    if (!report_name.has_value())
        return;

    m_crash_report_review = new CrashReportReviewWidget(tr("Reload page"), m_crash_report_container);
    if (auto result = m_crash_report_review->open_report(*report_name, crash_report_website()); result.is_error()) {
        warnln("Could not open crash report {}: {}", *report_name, result.error());
        delete m_crash_report_review;
        m_crash_report_review = nullptr;
        return;
    }
    m_crash_report_review->on_exit = [this] {
        reload();
    };
    m_crash_report_review->on_report_text_visibility_change = [this](bool visible) {
        m_crash_overlay->set_fills_tab(visible);
    };
    m_crash_report_review->on_answered = [this] {
        m_crash_overlay_message->setText(crash_screen_message());
    };

    // The review offers reloading among its own actions, and the website among its fields. It takes text, so Return
    // belongs to whatever field has focus.
    m_crash_overlay_reload_shortcut->setEnabled(false);
    auto reload_button_had_focus = m_crash_overlay_reload_button->hasFocus();
    m_crash_overlay_reload_button->hide();
    m_crash_overlay_url->hide();
    m_crash_overlay_message->setText(tr("This page crashed. You can send us a crash report to help fix it."));
    m_crash_report_container->layout()->addWidget(m_crash_report_review);
    m_crash_report_container->show();
    if (reload_button_had_focus)
        m_crash_report_review->setFocus(Qt::OtherFocusReason);
}

void WebContentView::resizeEvent(QResizeEvent* event)
{
    WebContentViewBase::resizeEvent(event);
#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    if (is_shown_by_page_host()) {
        m_page_host->update_layer_frames();
        m_page_host->synchronize_resize_with_remote_layer();
    }
#endif

    for (auto* overlay : overlays().widgets()) {
        if (overlay)
            overlay->setGeometry(rect());
    }

    // One window resize reaches the view as several resize events in one turn of the event loop
    // (the chrome around it settles after it). The page gets one viewport size per turn: the size
    // the view has when the turn ends, pushed once.
    if (m_viewport_push_pending)
        return;
    m_viewport_push_pending = true;
    Core::deferred_invoke([self = QPointer<WebContentView>(this)] {
        if (!self)
            return;
        self->m_viewport_push_pending = false;
        self->update_viewport_size();
    });
}

void WebContentView::set_viewport_rect(Gfx::IntRect rect)
{
    m_viewport_size = rect.size();
    set_device_pixel_ratio_and_viewport(device_pixel_ratio(), viewport_size());
}

// A view in a tab that isn't the current one gets its geometry, but Qt holds the resize event back until the tab is
// shown — so the page's first layout would run against whatever the viewport was before, and whatever a script
// computes from that sticks even after the tab is selected and laid out for real. This pushes the viewport for the
// geometry the view has now — without waiting for that event.
void WebContentView::push_viewport_size()
{
    update_viewport_size();
}

void WebContentView::set_device_pixel_ratio(double device_pixel_ratio)
{
    auto scale_changed = device_pixel_ratio != this->device_pixel_ratio();
    set_device_pixel_ratio_and_viewport(device_pixel_ratio, viewport_size());
    update_viewport_size();
    if (scale_changed && m_scale_dependent_cursor.has_value() && !m_cursor_requested_while_pointer_locked.has_value())
        on_cursor_change(*m_scale_dependent_cursor);
#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    schedule_repaint();
#endif
#ifdef LADYBIRD_QT_USE_WIN32_PAGE_WINDOW
    // The page's window is placed in device pixels, which the view may only now know the new size of.
    if (is_shown_by_page_host())
        m_page_host->update_remote_layer_window_position();
#endif
}

void WebContentView::set_vertical_tab_overlay_insets([[maybe_unused]] int left, [[maybe_unused]] int right)
{
#ifdef LADYBIRD_QT_USE_VULKAN_WINDOW
    if (m_vertical_tab_overlay_left == left && m_vertical_tab_overlay_right == right)
        return;

    // While vertical tabs are hover-expanded they overlay this view. On the Vulkan presentation path, the native window
    // would occlude them, so we clear these left/right strips (in logical pixels) to transparent, letting the tab
    // column that paints in the widget backing store show through.
    m_vertical_tab_overlay_left = left;
    m_vertical_tab_overlay_right = right;

    if (is_shown_by_page_host())
        m_page_host->shown_view_changed_hover_expanded_chrome();
    schedule_repaint();
#endif
}

void WebContentView::set_page_dim(qreal dim)
{
    m_page_dim = dim;
    // NB: Elsewhere, the dialog dims the page by painting over it.
#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    if (is_shown_by_page_host())
        m_page_host->update_page_dim();
#endif
}

void WebContentView::set_page_cover_color(Optional<QColor> cover_color)
{
    m_page_cover_color = cover_color;
#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    if (is_shown_by_page_host())
        m_page_host->update_page_dim();
#endif
}

#ifndef LADYBIRD_HAS_WAYLAND_GPU_QUERY
bool WebContentView::show_image_over_page(ImageOverPage, QImage const&, QPoint)
{
    return false;
}

void WebContentView::hide_image_over_page(ImageOverPage)
{
}
#endif

void WebContentView::set_bookmarks_bar_overlay_height([[maybe_unused]] int height)
{
#ifdef LADYBIRD_QT_USE_VULKAN_WINDOW
    if (m_bookmarks_bar_overlay_height == height)
        return;

    m_bookmarks_bar_overlay_height = height;
    if (is_shown_by_page_host())
        m_page_host->shown_view_changed_hover_expanded_chrome();
    schedule_repaint();
#endif
}

void WebContentView::did_open_view()
{
    set_crash_overlay_visible(false);
    emit crash_overlay_changed();
    update_palette();
    update_screen_rects();
    // An accessibility tree requested while the tab had no view was never asked of a page.
    m_requested_accessibility_tree = false;
    m_accessibility_whole_tree_pending = false;

    if (auto* top_level = window()) {
        set_window_position({ top_level->x(), top_level->y() });
        set_window_size({ top_level->width(), top_level->height() });
    }
    if (m_page_host)
        m_page_host->update_view_in_hub(*this);
    update_viewport_size();
    set_system_visibility_state(isVisible() ? Web::HTML::VisibilityState::Visible : Web::HTML::VisibilityState::Hidden);
    set_has_system_focus(hasFocus());
    emit view_opened_on_retry();
}

void WebContentView::update_viewport_size()
{
    auto scaled_size = size() * device_pixel_ratio();
    set_viewport_rect({ 0, 0, scaled_size.width(), scaled_size.height() });
}

void WebContentView::update_zoom()
{
    update_viewport_size();
}

void WebContentView::showEvent(QShowEvent* event)
{
    WebContentViewBase::showEvent(event);
    set_system_visibility_state(Web::HTML::VisibilityState::Visible);
#if defined(AK_OS_WINDOWS)
    take_touchpad_gestures_in_window_of(*this);
#endif
#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    // A frame may have arrived before this view had a native view for the page host to attach its layer to.
    schedule_repaint();
#endif
}

#if !defined(Q_OS_MACOS)
void WebContentView::deregister_accessibility_interfaces()
{
    // Deregister every accessibility interface this view registered, deleting each (which frees the QObject it owns).
    // Run on both hide and destruction — so none outlive the view.
    for (auto it = m_accessibility_elements.begin(); it != m_accessibility_elements.end(); ++it)
        QAccessible::deleteAccessibleInterface(QAccessible::uniqueId(it.value()));
    m_accessibility_elements.clear();
    m_accessibility_node_ids.clear();
}

AccessibilityInterface* WebContentView::take_accessibility_interface(i64 node_id)
{
    auto* iface = m_accessibility_elements.take(node_id);
    if (iface)
        m_accessibility_node_ids.remove(iface);
    return iface;
}
#endif

void WebContentView::hideEvent(QHideEvent* event)
{
    if (m_data_list_popup)
        m_data_list_popup->dismiss();
    WebContentViewBase::hideEvent(event);
    set_system_visibility_state(Web::HTML::VisibilityState::Hidden);

    // NB: A hidden view lets go of the pointer it has locked first, so the leave below goes to the page as one of a
    //     pointer that is no longer locked, which the page does not drop.
    if (pointer_is_locked())
        give_up_pointer_lock();

    // Qt sends no Leave to a view hidden under the pointer (a tab switched away from with the keyboard, e.g.). So, tell
    // WebContent the pointer left. Otherwise, it keeps hovering the link under the pointer — and won't report the hover
    // again when the view comes back under it. WebContent handles the leave at its next rendering opportunity (when the
    // page is visible again). So, the tab hides the link-preview label for a hidden view itself (Tab::hideEvent).
    handle_pointer_leave();

#ifdef AK_OS_MACOS
    // Qt begins the momentum after a held end as a scroll of its own, which goes to the view under the pointer.
    if (auto wheel_end = AK::exchange(m_wheel_end_awaiting_momentum, nullptr))
        enqueue_native_event(Web::MouseEvent::Type::MouseWheel, *wheel_end);
#endif

#if !defined(Q_OS_MACOS)
    // When this tab becomes inactive, deregister all its accessibility interfaces from Qt's global registry.
    deregister_accessibility_interfaces();
#endif
}

static Core::ConfigFile const& theme_file(bool dark)
{
    // The first call loads both files, as a package update can remove them while the browser runs.
    static auto load = [](StringView uri) -> ErrorOr<NonnullRefPtr<Core::ConfigFile>> {
        return Core::ConfigFile::open(TRY(Core::Resource::load_from_uri(uri))->filesystem_path());
    };
    static NeverDestroyed<ErrorOr<NonnullRefPtr<Core::ConfigFile>>> default_theme { load("resource://themes/Default.ini"sv) };
    static NeverDestroyed<ErrorOr<NonnullRefPtr<Core::ConfigFile>>> dark_theme { load("resource://themes/Dark.ini"sv) };
    auto const& theme = dark ? *dark_theme : *default_theme;
    auto const& other_theme = dark ? *default_theme : *dark_theme;
    return theme.is_error() ? *other_theme.value() : *theme.value();
}

static Core::AnonymousBuffer make_system_theme_from_qt_palette(QWidget& widget, WebContentView::PaletteMode mode)
{
    auto qt_palette = widget.palette();
    auto dark = websites_prefer_dark();

    auto theme = MUST(Gfx::load_system_theme(theme_file(mode == WebContentView::PaletteMode::Dark || dark)));

    auto palette_impl = Gfx::PaletteImpl::create_with_anonymous_buffer(theme);
    auto palette = Gfx::Palette(move(palette_impl));

    // When the widgets' palette has the other appearance than pages get, pages keep the colors of the theme file instead.
    // NB: The palette is judged by its own colors, as the platform theme may keep the system's palette whatever the
    //     interface theme asks for.
    auto qt_palette_is_dark = qt_palette.color(QPalette::Window).lightness() < 128;
    auto qt_palette_matches = qt_palette_is_dark == dark;
    auto translate = [&](Gfx::ColorRole gfx_color_role, QPalette::ColorRole qt_color_role) {
        if (!qt_palette_matches)
            return;
        auto new_color = Gfx::Color::from_bgra(qt_palette.color(qt_color_role).rgba());
        palette.set_color(gfx_color_role, new_color);
    };

    translate(Gfx::ColorRole::ThreedShadow1, QPalette::ColorRole::Mid);
    translate(Gfx::ColorRole::Link, QPalette::ColorRole::Link);
    translate(Gfx::ColorRole::Button, QPalette::ColorRole::Button);
    translate(Gfx::ColorRole::ButtonText, QPalette::ColorRole::ButtonText);
    // NB: Content whose color scheme is not the palette's own takes the selection color for its scheme.
#ifdef AK_OS_MACOS
    palette.set_color(Gfx::ColorRole::Selection, macos_web_selection_color(dark ? Web::CSS::PreferredColorScheme::Dark : Web::CSS::PreferredColorScheme::Light));
    palette.set_color(Gfx::ColorRole::LightSelection, macos_web_selection_color(Web::CSS::PreferredColorScheme::Light));
    palette.set_color(Gfx::ColorRole::DarkSelection, macos_web_selection_color(Web::CSS::PreferredColorScheme::Dark));
    palette.set_color(Gfx::ColorRole::InactiveSelection, macos_web_inactive_selection_color());
#else
    // NB: Desktop highlight colors are mostly strong ones meant for white text, but selected content keeps its own text
    //     color. On light content, a strong highlight becomes a tint, as in GTK's text views, so dark text and links
    //     stay readable on it, while a light one already suits dark text. On dark content, a highlight is kept as long
    //     as light text stays readable on it, so dark accents stay visible against the page, and lighter ones become
    //     a tint.
    auto selection_color = [](QColor highlight, Web::CSS::PreferredColorScheme color_scheme) {
        auto color = Gfx::Color::from_bgra(highlight.rgba());
        if (color.alpha() < 255)
            return color;
        if (color_scheme == Web::CSS::PreferredColorScheme::Dark) {
            auto canvas = Web::CSS::SystemColor::canvas(color_scheme);
            auto selection = canvas.blend(Web::CSS::SystemColor::transform_selection_background_color(color, color_scheme));
            if (Web::CSS::SystemColor::canvas_text(color_scheme).contrast_ratio(selection) >= 4.5)
                return color;
            return color.with_alpha(115); // 45%
        }
        if (highlight.lightnessF() < 0.75f)
            return color.with_alpha(77); // 30%
        return color;
    };

    // NB: Qt's palette does not follow the desktop's accent color, which desktops such as GNOME select text in.
    auto active_highlight = Theme::desktop_accent().value_or(qt_palette.color(QPalette::Active, QPalette::ColorRole::Highlight));
    auto inactive_highlight = qt_palette.color(QPalette::Inactive, QPalette::ColorRole::Highlight);
    auto palette_color_scheme = dark ? Web::CSS::PreferredColorScheme::Dark : Web::CSS::PreferredColorScheme::Light;
    palette.set_color(Gfx::ColorRole::Selection, selection_color(active_highlight, palette_color_scheme));
    palette.set_color(Gfx::ColorRole::LightSelection, selection_color(active_highlight, Web::CSS::PreferredColorScheme::Light));
    palette.set_color(Gfx::ColorRole::DarkSelection, selection_color(active_highlight, Web::CSS::PreferredColorScheme::Dark));
    if (qt_palette_matches && !Theme::desktop_accent().has_value() && inactive_highlight != active_highlight) {
        palette.set_color(Gfx::ColorRole::InactiveSelection, selection_color(inactive_highlight, palette_color_scheme));
    } else {
        // NB: Where the Qt theme has no inactive selection color of its own, its palette has the other appearance
        //     than pages get, or the selection takes the desktop's accent, inactive selections are a neutral gray.
        auto inactive_selection = dark ? Gfx::Color(0x60, 0x60, 0x60) : Gfx::Color(0xd4, 0xd4, 0xd4);
        palette.set_color(Gfx::ColorRole::InactiveSelection, inactive_selection);
    }
#endif

    palette.set_flag(Gfx::FlagRole::IsDark, dark);

    return theme;
}

void WebContentView::update_palette(PaletteMode mode)
{
    set_page_background_color_to_system_canvas(websites_prefer_dark());

    // NB: Every page hosting documents of this tab takes the palette, including the pages of out-of-process iframes.
    //     Their prefers-color-scheme and system colors resolve against it.
    update_system_theme(make_system_theme_from_qt_palette(*this, mode));
    update_interface_color_scheme();
}

#if !defined(Q_OS_MACOS)
void WebContentView::notify_accessibility_focus_on_document_root()
{
    // A background tab must not post document focus: the 1s singleShot timer that schedules this is not cancelled when
    // the tab is hidden, so a tab finishing its load after the user switched away would yank the screen reader to its
    // document root. The other caller, focusInEvent, only runs with Qt focus, so the widget is visible there anyway.
#    if defined(Q_OS_WIN)
    if (!hasFocus())
        return;
#    else
    if (!isVisible())
        return;
#    endif

    if (m_accessibility_manager && !m_accessibility_manager->is_empty()) {
        auto const* root = m_accessibility_manager->root();
        if (root) {
            // Mark the root as focused in the shared tree data *before* posting the Qt Focus event. Otherwise, state()
            // reports focused=false and Qt's AT-SPI2 bridge emits the focus event with detail1=0 (focus lost) rather
            // than detail1=1 (focus gained) — defeating the announcement.
            m_accessibility_manager->show_focus_on_root();
            auto* root_iface = accessibility_interface_for_node(root->id);
            if (root_iface) {
                QAccessibleEvent focus_event(root_iface, QAccessible::Focus);
                QAccessible::updateAccessibility(&focus_event);
            }
        }
    }
}
#endif

#if !defined(Q_OS_MACOS) && !defined(Q_OS_WIN)
// Qt's AT-SPI2 bridge sends children-changed only for ObjectDestroyed and ObjectCreated. An object that leaves needs its
// event while it still has its old parent, so these go out before the delta is applied, and those for arrivals after.
void WebContentView::announce_accessibility_objects_leaving(WebView::AccessibilityTreeDelta const& delta,
    WebView::AccessibilityTreeManager::NodeAfterChange const& node_after, WebView::AccessibilityTreeManager::ParentAfterChange const& parent_after)
{
    m_accessibility_objects_arriving.clear();
    if (!QAccessible::isActive() || !isVisible())
        return;

    auto const& manager = *m_accessibility_manager;
    auto node_before = [&](i64 id) { return manager.node(id); };
    auto parent_before = [&](i64 id) {
        auto const* data = manager.node(id);
        return data ? data->parent_id : -1;
    };

    struct Placement {
        bool exposed { false };
        i64 parent { -1 };
    };
    auto placement = [](i64 id, auto const& node_of, auto const& parent_of) {
        Placement result;
        result.exposed = AccessibilityInterface::is_exposed(node_of(id));
        if (!result.exposed)
            return result;
        for (auto parent = parent_of(id); parent != -1; parent = parent_of(parent)) {
            auto const* data = node_of(parent);
            if (!data)
                break;
            if (!AccessibilityInterface::is_unnamed_container(*data)) {
                result.parent = parent;
                break;
            }
        }
        return result;
    };

    Vector<i64> candidates;
    HashTable<i64> seen;
    auto add_candidate = [&](i64 id) {
        if (seen.set(id) == HashSetResult::InsertedNewEntry)
            candidates.append(id);
    };
    // A walk that's given the nodes it already expanded skips them, as everything under them has been added.
    auto add_exposed_descendants = [&](i64 id, auto const& node_of, auto const& add, HashTable<i64>* expanded = nullptr) {
        Vector<i64> stack;
        auto push_children = [&](i64 parent_id, WebView::AccessibilityNodeData const& data) {
            if (expanded && expanded->set(parent_id) != HashSetResult::InsertedNewEntry)
                return;
            for (size_t i = data.child_ids.size(); i > 0; --i)
                stack.append(data.child_ids[i - 1]);
        };
        if (auto const* data = node_of(id))
            push_children(id, *data);
        while (!stack.is_empty()) {
            auto child_id = stack.take_last();
            auto const* child = node_of(child_id);
            if (AccessibilityInterface::is_exposed(child))
                add(child_id);
            else if (child && AccessibilityInterface::is_unnamed_container(*child))
                push_children(child_id, *child);
        }
    };

    // An object's place changes only with the children of a node around it, or with whether a node is exposed or an
    // unnamed container. A change to anything else (bounds, names, states) can't move one.
    auto can_move_objects = [&](WebView::AccessibilityNodeData const& node) {
        auto const* before = node_before(node.id);
        return !before
            || before->parent_id != node.parent_id
            || before->child_ids != node.child_ids
            || AccessibilityInterface::is_exposed(before) != AccessibilityInterface::is_exposed(&node)
            || AccessibilityInterface::is_unnamed_container(*before) != AccessibilityInterface::is_unnamed_container(node);
    };
    HashTable<i64> expanded_before;
    HashTable<i64> expanded_after;
    for (auto const& node : delta.changed_nodes) {
        if (!can_move_objects(node))
            continue;
        add_candidate(node.id);
        add_exposed_descendants(node.id, node_before, add_candidate, &expanded_before);
        add_exposed_descendants(node.id, node_after, add_candidate, &expanded_after);
    }
    for (auto id : delta.removed_ids)
        add_candidate(id);
    if (candidates.is_empty())
        return;

    HashMap<i64, Placement> leaving;
    HashTable<i64> arriving;
    Vector<i64> arriving_in_order;
    auto mark_moved = [&](i64 id, Placement before) {
        add_candidate(id);
        leaving.set(id, before);
        arriving.set(id);
        arriving_in_order.append(id);
    };
    HashTable<i64> parents_keeping_children;
    HashMap<i64, Placement> placement_before;
    HashMap<i64, Placement> placement_after;
    auto placement_before_of = [&](i64 id) {
        return placement_before.ensure(id, [&] { return placement(id, node_before, parent_before); });
    };
    auto placement_after_of = [&](i64 id) {
        return placement_after.ensure(id, [&] { return node_after(id) ? placement(id, node_after, parent_after) : Placement {}; });
    };
    for (auto id : candidates) {
        auto before = placement_before_of(id);
        auto after = placement_after_of(id);
        if (before.exposed && after.exposed && before.parent == after.parent) {
            parents_keeping_children.set(before.parent);
            continue;
        }
        if (before.exposed)
            leaving.set(id, before);
        if (after.exposed) {
            arriving.set(id);
            arriving_in_order.append(id);
        }
    }

    // libatspi keeps a parent's children in the order it was told, so objects that stay with their parent but change
    // places among themselves have to be moved too. The ones that keep their order are the longest run of them that's
    // in order both before and after; every other one moves. That takes all the children that stay, as one that the
    // delta didn't touch can still trade places with one that it did.
    auto exposed_children = [&](i64 parent_id, auto const& node_of) {
        Vector<i64> children;
        add_exposed_descendants(parent_id, node_of, [&](i64 id) { children.append(id); });
        return children;
    };
    for (auto parent_id : parents_keeping_children) {
        if (parent_id == -1)
            continue;
        HashTable<i64> children_before;
        for (auto id : exposed_children(parent_id, node_before))
            children_before.set(id);
        HashMap<i64, size_t> position_after;
        for (auto id : exposed_children(parent_id, node_after)) {
            if (children_before.contains(id) && !leaving.contains(id))
                position_after.set(id, position_after.size());
        }
        Vector<i64> in_old_order;
        bool kept_their_order = true;
        for (auto id : exposed_children(parent_id, node_before)) {
            if (auto position = position_after.get(id); position.has_value()) {
                kept_their_order &= *position == in_old_order.size();
                in_old_order.append(id);
            }
        }
        if (kept_their_order)
            continue;

        // The longest increasing run of new positions, in old order (patience sorting).
        Vector<size_t> tails;
        Vector<size_t> tail_index;
        Vector<Optional<size_t>> previous;
        for (size_t i = 0; i < in_old_order.size(); ++i) {
            auto position = position_after.get(in_old_order[i]).value();
            size_t low = 0;
            size_t high = tails.size();
            while (low < high) {
                auto middle = (low + high) / 2;
                if (tails[middle] < position)
                    low = middle + 1;
                else
                    high = middle;
            }
            previous.append(low > 0 ? Optional<size_t> { tail_index[low - 1] } : Optional<size_t> {});
            if (low == tails.size()) {
                tails.append(position);
                tail_index.append(i);
            } else {
                tails[low] = position;
                tail_index[low] = i;
            }
        }
        HashTable<i64> keeps_order;
        for (auto i = tail_index.is_empty() ? Optional<size_t> {} : Optional<size_t> { tail_index.last() }; i.has_value(); i = previous[*i])
            keeps_order.set(in_old_order[*i]);
        for (auto id : in_old_order) {
            if (!keeps_order.contains(id))
                mark_moved(id, placement_before_of(id));
        }
    }

    // An object inside another whose own event went out goes with it. But one the client was given directly, through a
    // focus event, can leave inside an ancestor it never saw, and that still needs its own.
    HashMap<i64, bool> reported;
    auto is_reported = [&](i64 id) {
        Vector<i64> chain;
        for (auto current = id; leaving.contains(current) && !reported.contains(current); current = leaving.get(current)->parent)
            chain.append(current);
        for (size_t i = chain.size(); i > 0; --i) {
            auto current = chain[i - 1];
            auto parent = leaving.get(current)->parent;
            bool covered = leaving.contains(parent) && reported.get(parent).value();
            bool sends = !covered && m_accessibility_elements.contains(current);
            if (sends) {
                QAccessibleEvent event(m_accessibility_elements.value(current), QAccessible::ObjectDestroyed);
                QAccessible::updateAccessibility(&event);
            }
            reported.set(current, covered || sends);
        }
        return reported.get(id).value_or(false);
    };
    for (auto id : candidates) {
        if (leaving.contains(id))
            (void)is_reported(id);
    }

    // libatspi caches an object's parent, and Qt's bridge never reports a new one. So an object that stays but leaves its
    // place gets a new identity, as does everything inside it, and the client asks the new objects for their parents.
    auto focused_id = manager.focused_node_id();
    HashTable<i64> retired;
    for (auto const& entry : leaving) {
        if (!node_after(entry.key))
            continue;
        Vector<i64> stack { entry.key };
        while (!stack.is_empty()) {
            auto current = stack.take_last();
            if (retired.set(current) != HashSetResult::InsertedNewEntry)
                continue;
            if (auto* iface = take_accessibility_interface(current)) {
                QAccessible::deleteAccessibleInterface(QAccessible::uniqueId(iface));
                if (focused_id.has_value() && *focused_id == current)
                    m_accessibility_focus_needs_new_identity = true;
            }
            if (auto const* data = node_before(current))
                stack.extend(data->child_ids);
        }
    }

    // Whether an object arrives or sits inside one that does: Everything inside an arrival reaches the client with it.
    HashMap<i64, bool> arrives_with_ancestor;
    auto arrives_inside_arrival = [&](i64 id) {
        Vector<i64> chain;
        bool result = false;
        for (auto parent = placement_after_of(id).parent; parent != -1; parent = placement_after_of(parent).parent) {
            if (arriving.contains(parent)) {
                result = true;
                break;
            }
            if (auto known = arrives_with_ancestor.get(parent); known.has_value()) {
                result = *known;
                break;
            }
            chain.append(parent);
        }
        for (auto parent : chain)
            arrives_with_ancestor.set(parent, result);
        return result;
    };
    for (auto id : arriving_in_order) {
        if (!arrives_inside_arrival(id))
            m_accessibility_objects_arriving.append(id);
    }
}

void WebContentView::announce_accessibility_objects_arriving()
{
    // Qt's bridge sends each one with its index in its parent, and libatspi inserts it there, so a parent's arrivals
    // have to go in the order of their indexes to land in the right places.
    struct Arrival {
        QAccessibleInterface* iface { nullptr };
        QAccessibleInterface* parent { nullptr };
        int index { -1 };
    };
    Vector<Arrival> arrivals;
    for (auto id : m_accessibility_objects_arriving) {
        auto* iface = accessibility_interface_for_node(id);
        if (!iface)
            continue;
        auto* parent = iface->parent();
        arrivals.append({ iface, parent, parent ? parent->indexOfChild(iface) : -1 });
    }
    m_accessibility_objects_arriving.clear();
    quick_sort(arrivals, [](auto const& a, auto const& b) {
        return a.parent != b.parent ? a.parent < b.parent : a.index < b.index;
    });
    for (auto const& arrival : arrivals) {
        QAccessibleEvent event(arrival.iface, QAccessible::ObjectCreated);
        QAccessible::updateAccessibility(&event);
    }

    // A screen reader keeps following the identity it was last given the focus on, so a focused object that got a new
    // one has to be given the focus again.
    if (m_accessibility_focus_needs_new_identity) {
        m_accessibility_focus_needs_new_identity = false;
        // A view without the focus leaves this to focusInEvent(), since the screen reader is following something else.
        if (auto focused_id = m_accessibility_manager->focused_node_id(); focused_id.has_value() && isVisible() && hasFocus()) {
            if (auto* iface = accessibility_interface_for_node(*focused_id)) {
                QAccessibleEvent event(iface, QAccessible::Focus);
                QAccessible::updateAccessibility(&event);
            }
        }
    }
}
#endif

#if !defined(Q_OS_MACOS)
// Tell Orca where the focus is: on the DOM element that holds it, or else on the document root.
void WebContentView::announce_accessibility_focus()
{
    // When a DOM element already holds the focus (an input the user was typing in before switching windows, e.g.),
    // that element is what regains it — so re-announce it. Moving the tree's focus to the document root instead would
    // have the input report focused=false and Orca's locus of focus leave the field: no typing echo and no field
    // context until the user tabbed away and back.
    if (m_accessibility_manager && !m_accessibility_manager->is_empty()) {
        if (auto focused_id = m_accessibility_manager->focused_node_id(); focused_id.has_value()) {
            if (auto* iface = accessibility_interface_for_node(*focused_id)) {
                QAccessibleEvent focus_event(iface, QAccessible::Focus);
                QAccessible::updateAccessibility(&focus_event);
                return;
            }
        }
    }
    notify_accessibility_focus_on_document_root();
}
#endif

void WebContentView::did_update_accessibility_tree([[maybe_unused]] Optional<Vector<i64>> removed_ids)
{
#if defined(Q_OS_MACOS)
    // Only the first tree for a page announces the load. WebContent rebuilds the tree on DOM mutations too, and
    // announcing each of those would move VoiceOver's cursor back to the top of the page while the user is reading
    // it. Same gate as the AT-SPI focus post in the branch below.
    // NB: A page load never moves the keyboard focus, with or without an assistive technology. For example, a new
    //     tab's location editor keeps the focus while the new tab page loads.
    auto const announce_load = !m_posted_initial_accessibility_focus && m_accessibility_manager && !m_accessibility_manager->is_empty();
    if (announce_load)
        m_posted_initial_accessibility_focus = true;
    // An assistive technology that turned up mid-page got no focused element from its first queries: The first tree
    // has AppKit look the focus up again — if the page has the keyboard focus (update_accessibility_tree() checks).
    auto const report_focus = m_report_accessibility_focus_with_next_tree && m_accessibility_manager && !m_accessibility_manager->is_empty();
    if (report_focus)
        m_report_accessibility_focus_with_next_tree = false;
    QTimer::singleShot(100, this, [this, announce_load, report_focus, removed_ids = AK::move(removed_ids)] {
        update_accessibility_tree(this, announce_load, report_focus, removed_ids);
    });
#else
    // Prune interfaces for nodes no longer in the tree: after a change, the ones it removed; after a whole new tree,
    // every one whose node is gone.
    QList<i64> stale_ids;
    if (removed_ids.has_value()) {
        for (auto id : *removed_ids) {
            if (m_accessibility_elements.contains(id))
                stale_ids.append(id);
        }
    } else {
        for (auto it = m_accessibility_elements.begin(); it != m_accessibility_elements.end(); ++it) {
            if (!it.value()->isValid())
                stale_ids.append(it.key());
        }
    }
    for (auto id : stale_ids) {
        auto* iface = take_accessibility_interface(id);
        QAccessible::deleteAccessibleInterface(QAccessible::uniqueId(iface));
    }

    auto const* focused = m_accessibility_manager->focused_node_from_content();
    auto node_id = focused && focused->caret_offset >= 0 ? focused->id : -1;
    auto offset = node_id >= 0 ? focused->caret_offset : -1;
    bool caret_moved = node_id >= 0 && node_id == m_caret_node_id && offset != m_caret_offset;
    m_caret_node_id = node_id;
    m_caret_offset = offset;
    if (caret_moved && isVisible() && hasFocus()) {
        if (auto* iface = accessibility_interface_for_node(node_id); iface && iface->textInterface()) {
            QAccessibleTextCursorEvent event(iface, offset);
            QAccessible::updateAccessibility(&event);
        }
    }

    // An assistive technology that turned up mid-page found no tree to take the focus from: Tell it where the focus
    // is now that there's one — if the page has the keyboard focus at all.
    if (m_report_accessibility_focus_with_next_tree && m_accessibility_manager && !m_accessibility_manager->is_empty()) {
        m_report_accessibility_focus_with_next_tree = false;
        if (hasFocus())
            announce_accessibility_focus();
    }

    // Post a Focus AT-SPI2 event on the document root the first time a tree arrives. This is what lets Orca's
    // browse-mode commands (H/K/L structural nav) work on page load — without the user having to Tab/click into the
    // page first. The event is posted unconditionally — even when the address bar has Qt focus — because our Orca
    // script re-suspends browse-mode commands when it later sees a focus event for an editable chrome widget. So if
    // the user explicitly focuses the address bar (Ctrl+L, mouse click), typing there still works. Firing this on
    // every subsequent tree update would be wrong: it would re-focus the document root while the user is
    // mid-navigation — causing Orca to re-present the current structural-nav target.
    if (!m_posted_initial_accessibility_focus && m_accessibility_manager && !m_accessibility_manager->is_empty()) {
        m_posted_initial_accessibility_focus = true;
        QTimer::singleShot(1000, this, [this] {
#    if defined(Q_OS_WIN)
            if (hasFocus())
                announce_accessibility_focus();
#    else
            notify_accessibility_focus_on_document_root();
#    endif
        });
    }
#endif
}

void WebContentView::fetch_accessibility_tree()
{
    m_requested_accessibility_tree = true;
    request_accessibility_tree();
}

void WebContentView::accessibilityActiveChanged(bool active)
{
    if (!active || m_requested_accessibility_tree)
        return;
    // An assistive technology turned up after this page's load finished, or during the load: Fetch the tree without
    // what only a page load gets, the document-root focus event on Linux and the load announcement on macOS. A page
    // that's still loading gets it when its load finishes, as usual. For a page that's already loaded, its first tree
    // reports where the focus is instead.
    m_posted_initial_accessibility_focus = true;
    m_report_accessibility_focus_with_next_tree = !is_loading();
    fetch_accessibility_tree();
}

// A screen's geometry changes when its resolution or scale does, and its available geometry when the dock or a
// taskbar changes size, so each is reported as it happens.
void WebContentView::watch_screen_geometry(QScreen& screen)
{
    QObject::connect(&screen, &QScreen::geometryChanged, this, [this](QRect const&) {
        update_screen_rects();
    });
    QObject::connect(&screen, &QScreen::availableGeometryChanged, this, [this](QRect const&) {
        update_screen_rects();
    });
}

static Optional<RemoteView::ScreenRects> screen_rects_from_qt()
{
    auto screens = QGuiApplication::screens();

    if (!screens.empty()) {
        RemoteView::ScreenRects result;
        for (auto const& screen : screens) {
            // NOTE: QScreen::geometry() returns the 'device-independent pixels', we multiply
            //       by the device pixel ratio to get the 'physical pixels' of the display.
            auto device_pixel_ratio = screen->devicePixelRatio();
            auto to_device_pixels = [&](QRect const& geometry) {
                return Web::DevicePixelRect(geometry.x() * device_pixel_ratio, geometry.y() * device_pixel_ratio, geometry.width() * device_pixel_ratio, geometry.height() * device_pixel_ratio);
            };
            result.rects.append(to_device_pixels(screen->geometry()));
            result.available_rects.append(to_device_pixels(screen->availableGeometry()));
        }

        // NOTE: The first item in QGuiApplication::screens is always the primary screen.
        //       This is not specified in the documentation but QGuiApplication::primaryScreen
        //       always returns the first item in the list if it isn't empty, so main_screen_index stays 0.
        return result;
    }
    return {};
}

Optional<RemoteView::ScreenRects> WebContentView::screen_rects() const
{
    return screen_rects_from_qt();
}

// Qt has no zoom cursors, so draw a magnifier with a plus or a minus in its lens, with the hotspot at the lens's center.
static QCursor make_zoom_cursor(bool zoom_in, qreal device_pixel_ratio)
{
    static constexpr int size = 24;
    static constexpr QPointF lens_center { 9.5, 9.5 };
    static constexpr qreal lens_radius = 6.5;

    QPixmap pixmap { qRound(size * device_pixel_ratio), qRound(size * device_pixel_ratio) };
    pixmap.setDevicePixelRatio(device_pixel_ratio);
    pixmap.fill(Qt::transparent);

    QPainter painter { &pixmap };
    painter.setRenderHint(QPainter::Antialiasing);
    auto draw_shape = [&](QColor const& color, qreal width) {
        painter.setPen(QPen { color, width, Qt::SolidLine, Qt::RoundCap });
        painter.setBrush(Qt::NoBrush);
        painter.drawEllipse(lens_center, lens_radius, lens_radius);
        painter.setPen(QPen { color, width + 1.5, Qt::SolidLine, Qt::RoundCap });
        painter.drawLine(QPointF { 14.5, 14.5 }, QPointF { 21, 21 });
        painter.setPen(QPen { color, width, Qt::SolidLine, Qt::RoundCap });
        painter.drawLine(QPointF { 6.5, 9.5 }, QPointF { 12.5, 9.5 });
        if (zoom_in)
            painter.drawLine(QPointF { 9.5, 6.5 }, QPointF { 9.5, 12.5 });
    };
    // NB: A white outline under the black shape keeps the cursor visible on dark and light backgrounds alike.
    draw_shape(Qt::white, 3.5);
    painter.setBrush(QColor { 255, 255, 255, 160 });
    painter.setPen(Qt::NoPen);
    painter.drawEllipse(lens_center, lens_radius - 1, lens_radius - 1);
    draw_shape(Qt::black, 1.5);
    painter.end();

    return QCursor { pixmap, qRound(lens_center.x()), qRound(lens_center.y()) };
}

static QCursor make_vertical_text_cursor(qreal device_pixel_ratio)
{
    auto is_x11 = QGuiApplication::platformName() == "xcb";
#ifdef AK_OS_MACOS
    if (auto cursor = system_vertical_text_cursor(device_pixel_ratio); cursor.has_value())
        return cursor.release_value();
#elif defined(AK_OS_LINUX) && !defined(AK_OS_ANDROID)
    if (auto cursor = system_vertical_text_cursor(device_pixel_ratio, is_x11, qEnvironmentVariableIntValue("XCURSOR_SIZE")); cursor.has_value())
        return cursor.release_value();
#endif
    return draw_vertical_text_cursor(device_pixel_ratio, is_x11);
}

QCursor draw_vertical_text_cursor(qreal device_pixel_ratio, bool is_x11)
{
    static constexpr int size = 24;
    QPixmap pixmap { qRound(size * device_pixel_ratio), qRound(size * device_pixel_ratio) };
    pixmap.setDevicePixelRatio(device_pixel_ratio);
    pixmap.fill(Qt::transparent);

    QPainter painter { &pixmap };
    painter.setRenderHint(QPainter::Antialiasing);
    auto draw_beam = [&](QColor const& color, qreal width) {
        painter.setPen(QPen { color, width });
        painter.drawLine(QPointF { 4, 12 }, QPointF { 20, 12 });
        painter.drawLine(QPointF { 4, 9 }, QPointF { 4, 15 });
        painter.drawLine(QPointF { 20, 9 }, QPointF { 20, 15 });
    };
    draw_beam(Qt::white, 4);
    draw_beam(Qt::black, 2);
    painter.end();

    auto hotspot = is_x11 ? pixmap.width() / 2 : size / 2;
    return QCursor { pixmap, hotspot, hotspot };
}

void WebContentView::update_cursor(Gfx::Cursor cursor)
{
    m_scale_dependent_cursor.clear();
    cursor.visit([this](Gfx::StandardCursor standard_cursor) {
        switch (standard_cursor) {
        case Gfx::StandardCursor::Hidden:
            setCursor(Qt::BlankCursor);
            break;
        case Gfx::StandardCursor::Arrow:
            setCursor(Qt::ArrowCursor);
            break;
        case Gfx::StandardCursor::Crosshair:
            setCursor(Qt::CrossCursor);
            break;
        case Gfx::StandardCursor::IBeam:
            setCursor(Qt::IBeamCursor);
            break;
        case Gfx::StandardCursor::VerticalIBeam: {
            m_scale_dependent_cursor = standard_cursor;
            static QHash<qreal, QCursor> cursors;
            auto scale = device_pixel_ratio();
            if (!cursors.contains(scale))
                cursors.insert(scale, make_vertical_text_cursor(scale));
            setCursor(cursors.value(scale));
            break;
        }
        case Gfx::StandardCursor::ResizeHorizontal:
            setCursor(Qt::SizeHorCursor);
            break;
        case Gfx::StandardCursor::ResizeVertical:
            setCursor(Qt::SizeVerCursor);
            break;
        case Gfx::StandardCursor::ResizeDiagonalTLBR:
            setCursor(Qt::SizeFDiagCursor);
            break;
        case Gfx::StandardCursor::ResizeDiagonalBLTR:
            setCursor(Qt::SizeBDiagCursor);
            break;
        case Gfx::StandardCursor::ResizeColumn:
            setCursor(Qt::SplitHCursor);
            break;
        case Gfx::StandardCursor::ResizeRow:
            setCursor(Qt::SplitVCursor);
            break;
        case Gfx::StandardCursor::Hand:
            setCursor(Qt::PointingHandCursor);
            break;
        case Gfx::StandardCursor::Help:
            setCursor(Qt::WhatsThisCursor);
            break;
        case Gfx::StandardCursor::OpenHand:
            setCursor(Qt::OpenHandCursor);
            break;
        case Gfx::StandardCursor::Drag:
            setCursor(Qt::ClosedHandCursor);
            break;
        case Gfx::StandardCursor::DragCopy:
            setCursor(Qt::DragCopyCursor);
            break;
        case Gfx::StandardCursor::DragLink:
            setCursor(Qt::DragLinkCursor);
            break;
        case Gfx::StandardCursor::Move:
            setCursor(Qt::SizeAllCursor);
            break;
        case Gfx::StandardCursor::Wait:
#ifdef AK_OS_MACOS
            // NB: macOS has no native wait cursor for apps, and Qt draws its own image for Qt::WaitCursor there.
            setCursor(Qt::BusyCursor);
#else
            setCursor(Qt::WaitCursor);
#endif
            break;
        case Gfx::StandardCursor::Progress:
            setCursor(Qt::BusyCursor);
            break;
        case Gfx::StandardCursor::Disallowed:
            setCursor(Qt::ForbiddenCursor);
            break;
        case Gfx::StandardCursor::ZoomIn:
        case Gfx::StandardCursor::ZoomOut:
            m_scale_dependent_cursor = standard_cursor;
            setCursor(make_zoom_cursor(standard_cursor == Gfx::StandardCursor::ZoomIn, device_pixel_ratio()));
            break;
        case Gfx::StandardCursor::Eyedropper:
            // FIXME: No corresponding Qt cursor, default to Arrow
        default:
            setCursor(Qt::ArrowCursor);
            break;
        } },
        [this](Gfx::ImageCursor const& image_cursor) {
            if (!image_cursor.bitmap.is_valid()) {
                dbgln("Failed to set cursor: Bitmap is invalid.");
                return;
            }
            auto const& bitmap = *image_cursor.bitmap.bitmap();
            auto qimage = image_from_bitmap(bitmap);
            if (qimage.isNull()) {
                dbgln("Failed to set cursor: Null QImage.");
                return;
            }
            auto qpixmap = QPixmap::fromImage(qimage);
            if (qpixmap.isNull()) {
                dbgln("Failed to set cursor: Couldn't create QPixmap from QImage.");
                return;
            }
            setCursor(QCursor { qpixmap, image_cursor.hotspot.x(), image_cursor.hotspot.y() });
        });
}

void WebContentView::start_compositor_layer_picker(CompositorLayerPicker picker)
{
    stop_compositor_layer_picker();
    m_compositor_layer_picker = AK::move(picker);
    m_scale_dependent_cursor.clear();
    setCursor(Qt::CrossCursor);
    // The page takes the Escape key that cancels the picking.
    window()->activateWindow();
    setFocus();
}

void WebContentView::stop_compositor_layer_picker()
{
    if (!m_compositor_layer_picker.has_value())
        return;
    m_compositor_layer_picker.clear();
    unsetCursor();
}

Web::DevicePixelPoint WebContentView::node_picker_position_for(QSinglePointEvent const& event) const
{
    return { event.position().x() * device_pixel_ratio(), event.position().y() * device_pixel_ratio() };
}

Web::DevicePixelSize WebContentView::viewport_size() const
{
    return m_viewport_size.to_type<Web::DevicePixels>();
}

QPoint WebContentView::map_point_to_global_position(Gfx::IntPoint position) const
{
    return mapToGlobal(QPoint { position.x(), position.y() } / device_pixel_ratio());
}

void WebContentView::did_request_context_menu(WebView::ContextMenuRequest const& request)
{
    auto has_no_items = request.hide_default_items || (!request.is_editable && !request.has_selection && DevToolsPane::for_view(view_id()));
    if (has_no_items && request.extension_menus.is_empty()) {
        HubConnection::the().async_view_hide_extension_menu(view_id(), request.id);
        return;
    }
    auto& menu = create_context_menu(*this, request);
    execute_context_menu_later(m_context_menu, menu, map_point_to_global_position(request.widget_position));
}

#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
// NB: Qt places this native view when the view moves within its parent, but not when a widget it is in moves or resizes,
//     such as while the page slides along with the sidebar. The view watches the widgets it is in, and is placed again
//     when they do.
void WebContentView::watch_ancestors_for_moves()
{
    for (auto& ancestor : m_watched_ancestors) {
        if (ancestor)
            ancestor->removeEventFilter(this);
    }
    m_watched_ancestors.clear();
    for (auto* ancestor = parentWidget(); ancestor && !ancestor->isWindow(); ancestor = ancestor->parentWidget()) {
        ancestor->installEventFilter(this);
        m_watched_ancestors.append(ancestor);
    }
    place_native_view_again();
}

bool WebContentView::eventFilter(QObject* watched, QEvent* event)
{
    if ((event->type() == QEvent::Move || event->type() == QEvent::Resize) && watched != this)
        place_native_view_again();
    return WebContentViewBase::eventFilter(watched, event);
}

void WebContentView::place_native_view_again()
{
    auto* native_view = windowHandle();
    auto* native_parent = nativeParentWidget();
    if (!native_view || !native_parent || !isVisible())
        return;
    if (native_view->geometry().topLeft() == mapTo(native_parent, QPoint()))
        return;
    // NB: Moving the view itself is what makes Qt place its native view, so it moves away and back.
    auto position = pos();
    move(position + QPoint(1, 0));
    move(position);
}
#endif

bool WebContentView::event(QEvent* event)
{
    // NOTE: We have to implement event() manually as Qt's focus navigation mechanism
    //       eats all the Tab key presses by default.

    if (event->type() == QEvent::KeyPress) {
        keyPressEvent(static_cast<QKeyEvent*>(event));
        return true;
    }
    if (event->type() == QEvent::KeyRelease) {
        keyReleaseEvent(static_cast<QKeyEvent*>(event));
        return true;
    }
    if (event->type() == QEvent::NativeGesture && handle_native_gesture_event(*static_cast<QNativeGestureEvent const*>(event)))
        return true;

#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    if (event->type() == QEvent::ParentChange || event->type() == QEvent::Show)
        watch_ancestors_for_moves();
#endif

    if (event->type() == QEvent::PaletteChange || event->type() == QEvent::ApplicationPaletteChange || event->type() == QEvent::ThemeChange) {
        QTimer::singleShot(0, this, [this] {
            update_palette();
            schedule_repaint();
        });
        return WebContentViewBase::event(event);
    }

    if (event->type() == QEvent::ShortcutOverride) {
        auto* key_event = static_cast<QKeyEvent*>(event);
        if (!hasFocus() || on_key_press_while_paused || is_browser_reserved_shortcut(*key_event, *window())) {
            event->ignore();
            return false;
        }

        // Qt has no shortcuts for keys it cannot map, so there is nothing to override. Accepting one anyway can keep the
        // platform from handling the key press as a system shortcut.
        if (key_event->key() == Qt::Key_unknown) {
            event->ignore();
            return false;
        }

        event->accept();
        return true;
    }

    if (event->type() == QEvent::ActivationChange)
        update_page_focus();

#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    // The view has another native view, in which nothing of its own is to show over the page.
    if (event->type() == QEvent::WinIdChange)
        update_whether_qt_paints_view();
#endif

    return WebContentViewBase::event(event);
}

bool WebContentView::handle_native_gesture_event(QNativeGestureEvent const& event)
{
    switch (event.gestureType()) {
    case Qt::BeginNativeGesture:
        m_native_gesture_state = NativeGestureState::Began;
        return true;
    case Qt::EndNativeGesture:
        m_native_gesture_state = NativeGestureState::None;
        return true;
    case Qt::ZoomNativeGesture: {
        Web::PinchEvent pinch_event;
        auto const local_position = mapFromGlobal(event.globalPosition());
        pinch_event.position = { local_position.x() * device_pixel_ratio(), local_position.y() * device_pixel_ratio() };
        pinch_event.modifiers = get_modifiers_from_qt_keyboard_modifiers(event.modifiers());
        pinch_event.scale_delta = event.value();
        pinch_event.continues_gesture = m_native_gesture_state == NativeGestureState::Zooming;
        if (m_native_gesture_state == NativeGestureState::Began)
            m_native_gesture_state = NativeGestureState::Zooming;
        enqueue_input_event(AK::move(pinch_event));
        return true;
    }
    case Qt::SwipeNativeGesture:
        if (event.value() == 180)
            traverse_the_history_by_delta(-1);
        else if (event.value() == 0)
            traverse_the_history_by_delta(1);
        return true;
    default:
        return false;
    }
}

void WebContentView::enqueue_native_event(Web::MouseEvent::Type type, QSinglePointEvent const& event, Optional<Web::ScrollGesturePhase> scroll_gesture_phase_the_platform_reports)
{
    Web::DevicePixelPoint position = { event.position().x() * device_pixel_ratio(), event.position().y() * device_pixel_ratio() };
    auto screen_position = Gfx::IntPoint { event.globalPosition().x() * device_pixel_ratio(), event.globalPosition().y() * device_pixel_ratio() };

    auto button = get_button_from_qt_mouse_button(event.button());
    auto buttons = get_buttons_from_qt_mouse_buttons(event.buttons());
    auto modifiers = get_modifiers_from_qt_keyboard_modifiers(event.modifiers());

    if (button == 0 && (type == Web::MouseEvent::Type::MouseDown || type == Web::MouseEvent::Type::MouseUp)) {
        // We could not convert Qt buttons to something that LibWeb can recognize - don't even bother propagating this
        // to the web engine as it will not handle it anyway, and it will (currently) assert.
        return;
    }

    double wheel_delta_x = 0;
    double wheel_delta_y = 0;
    double wheel_tick_120ths_x = 0;
    double wheel_tick_120ths_y = 0;
    auto wheel_delta_precision = Web::WheelDeltaPrecision::Discrete;
    auto scroll_gesture_phase = Web::ScrollGesturePhase::None;
    OwnPtr<Web::BrowserInputData> browser_data;

    if (type == Web::MouseEvent::Type::MouseWheel) {
        auto const& wheel_event = static_cast<QWheelEvent const&>(event);
        auto wheel_delta = wheel_delta_from_qt_event(wheel_event);
        wheel_delta_x = wheel_delta.delta.x();
        wheel_delta_y = wheel_delta.delta.y();
        wheel_tick_120ths_x = wheel_delta.tick_120ths.x();
        wheel_tick_120ths_y = wheel_delta.tick_120ths.y();
        wheel_delta_precision = wheel_delta.precision;
        scroll_gesture_phase = scroll_gesture_phase_the_platform_reports.value_or(scroll_gesture_phase_from_qt_event(wheel_event));
#ifdef AK_OS_MACOS
        browser_data = make<ScrollGestureData>(appkit_scroll_gesture_of(wheel_event));
#else
        browser_data = make<ScrollGestureData>(m_swipe_tracker.gesture());
#endif
    }

    Web::MouseEvent mouse_event { type, position, screen_position.to_type<Web::DevicePixels>(), button, buttons, modifiers, wheel_delta_x, wheel_delta_y, wheel_tick_120ths_x, wheel_tick_120ths_y, wheel_delta_precision, scroll_gesture_phase, m_click_count, AK::move(browser_data) };
    if (pointer_is_locked())
        enqueue_locked_pointer_event(AK::move(mouse_event), {});
    else
        enqueue_input_event(AK::move(mouse_event));
}

struct DragData : Web::BrowserInputData {
    explicit DragData(QDropEvent const& event)
        : urls(event.mimeData()->urls())
    {
    }

    QList<QUrl> urls;
};

void WebContentView::enqueue_native_event(Web::DragEvent::Type type, QDropEvent const& event)
{
    Web::DevicePixelPoint position = { event.position().x() * device_pixel_ratio(), event.position().y() * device_pixel_ratio() };

    auto global_position = mapToGlobal(event.position());
    auto screen_position = Gfx::IntPoint { global_position.x() * device_pixel_ratio(), global_position.y() * device_pixel_ratio() };

    auto button = get_button_from_qt_mouse_button(Qt::LeftButton);
    auto buttons = get_buttons_from_qt_mouse_buttons(event.buttons());
    auto modifiers = get_modifiers_from_qt_keyboard_modifiers(event.modifiers());

    Vector<Web::HTML::SelectedFile> files;
    OwnPtr<DragData> browser_data;

    if (type == Web::DragEvent::Type::DragStart) {
        VERIFY(event.mimeData()->hasUrls());

        for (auto const& url : event.mimeData()->urls()) {
            auto file_path = ak_byte_string_from_qstring(url.toLocalFile());

            if (auto file = WebView::create_selected_file(file_path); file.is_error())
                warnln("Unable to open file {}: {}", file_path, file.error());
            else
                files.append(file.release_value());
        }
    } else if (type == Web::DragEvent::Type::Drop) {
        browser_data = make<DragData>(event);
    }

    enqueue_input_event(Web::DragEvent { type, position, screen_position.to_type<Web::DevicePixels>(), button, buttons, modifiers, AK::move(files), AK::move(browser_data) });
}

void WebContentView::finish_handling_drag_event(Web::DragEvent const& event)
{
    if (event.type != Web::DragEvent::Type::Drop)
        return;

    auto const& browser_data = as<DragData>(*event.browser_data);
    emit urls_dropped(browser_data.urls);
}

struct KeyData : Web::BrowserInputData {
    explicit KeyData(QKeyEvent const& event)
        : event(adopt_own(*event.clone()))
        , active_view(Application::the().active_view())
    {
    }

    NonnullOwnPtr<QKeyEvent> event;
    QPointer<WebContentView> active_view;
    Optional<u64> find_bar_session_id;
};

static Web::UIEvents::KeyCode get_physical_key_from_qt_key_event(QKeyEvent const& event)
{
#if defined(AK_OS_MACOS)
    return Web::UIEvents::physical_key_from_macos_virtual_key(event.nativeVirtualKey());
#elif defined(AK_OS_WINDOWS)
    return Web::UIEvents::physical_key_from_scan_code(event.nativeScanCode());
#else
    // NB: Qt reports an XKB keycode here, which is the evdev key code plus 8.
    auto keycode = event.nativeScanCode();
    if (keycode < 8)
        return Web::UIEvents::KeyCode::Key_Invalid;
    return Web::UIEvents::physical_key_from_scan_code(keycode - 8);
#endif
}

static Web::UIEvents::KeyCode get_unmodified_key_from_qt_key_event(QKeyEvent const& event)
{
#ifdef LADYBIRD_QT_HAS_KEY_MAPPER
    // The first combination the key mapper lists is the key's character without modifiers, with the event's modifiers.
    auto combinations = QKeyMapper::possibleKeys(&event);
    auto modifiers = event.modifiers() & ~(Qt::KeypadModifier | Qt::GroupSwitchModifier);
    if (!combinations.isEmpty() && combinations.first().keyboardModifiers() == modifiers)
        return get_keycode_from_qt_key(combinations.first().key());
#elif defined(AK_OS_WINDOWS)
    // MapVirtualKeyExW sets the high bit for dead keys.
    auto character = MapVirtualKeyExW(event.nativeVirtualKey(), MAPVK_VK_TO_CHAR, GetKeyboardLayout(0));
    if (character && !(character & 0x80000000u))
        return Web::UIEvents::code_point_to_key_code(character);
#else
    (void)event;
#endif
    return Web::UIEvents::Key_Invalid;
}

String extension_digit_shortcut(QKeyEvent const& event)
{
    using namespace Web::UIEvents;
    auto key = get_keycode_from_qt_key_event(event);
    auto physical_key = get_physical_key_from_qt_key_event(event);
    if (!(physical_key >= Key_0 && physical_key <= Key_9) && !(key >= Key_0 && key <= Key_9))
        return {};
    return WebView::ExtensionActions::command_shortcut({
        .type = Web::KeyEvent::Type::KeyDown,
        .key = key,
        .modifiers = get_modifiers_from_qt_key_event(event),
        .physical_key = physical_key,
    });
}

void WebContentView::enqueue_native_event(Web::KeyEvent::Type type, QKeyEvent const& event)
{
    auto keycode = get_keycode_from_qt_key_event(event);
    auto modifiers = get_modifiers_from_qt_key_event(event);

    auto text = event.text();
    auto code_point = first_code_point_of_qstring(text);
    auto should_insert_text = type == Web::KeyEvent::Type::KeyDown && !text.isEmpty();

    auto to_web_event = [&]() -> Web::KeyEvent {
        if (event.key() == Qt::Key_Backtab) {
            // Qt transforms Shift+Tab into a "Backtab", so we undo that transformation here.
            return { type, Web::UIEvents::KeyCode::Key_Tab, Web::UIEvents::Mod_Shift, '\t', event.isAutoRepeat(), false, make<KeyData>(event) };
        }

        if (event.key() == Qt::Key_Enter || event.key() == Qt::Key_Return) {
            // This ensures consistent behavior between systems that treat Enter as '\n' and '\r\n'
            return { type, Web::UIEvents::KeyCode::Key_Return, modifiers, '\n', event.isAutoRepeat(), should_insert_text, make<KeyData>(event) };
        }

        auto key_data = make<KeyData>(event);
        if (type == Web::KeyEvent::Type::KeyDown && event.key() == Qt::Key_Escape && event.modifiers() == Qt::NoModifier) {
            if (auto* bar = visible_find_bar())
                key_data->find_bar_session_id = bar->session_id();
        }
        return { type, keycode, modifiers, code_point, event.isAutoRepeat(), should_insert_text, AK::move(key_data) };
    };

    auto web_event = to_web_event();
    web_event.physical_key = get_physical_key_from_qt_key_event(event);
    web_event.unmodified_key = get_unmodified_key_from_qt_key_event(event);
#ifdef AK_OS_MACOS
    if (type == Web::KeyEvent::Type::KeyDown) {
        auto binding = m_native_text_editing_bindings.commands_for_key_event(event);
        web_event.editing_commands = AK::move(binding.commands);
        web_event.native_editing_binding_resolved = binding.binding_resolved;
    }
#endif
    enqueue_input_event(AK::move(web_event));
}

void WebContentView::finish_handling_key_event(Web::KeyEvent const& key_event)
{
    auto& browser_data = as<KeyData>(*key_event.browser_data);
    auto& event = *browser_data.event;

    switch (key_event.type) {
    case Web::KeyEvent::Type::KeyDown:
        if (browser_data.find_bar_session_id.has_value() && hasFocus()) {
            if (auto* bar = visible_find_bar(); bar && bar->session_id() == browser_data.find_bar_session_id.value()) {
                bar->close_bar();
                return;
            }
        }
        WebContentViewBase::keyPressEvent(&event);
        break;
    case Web::KeyEvent::Type::KeyUp:
        WebContentViewBase::keyReleaseEvent(&event);
        break;
    }

    if (event.isAccepted())
        return;
    if (key_event.type == Web::KeyEvent::Type::KeyDown) {
        // A shortcut runs only while the active view stays the same.
        if (!isActiveWindow() || browser_data.active_view != Application::the().active_view())
            return;
        // NB: A new window is the application's active one before the system activates it.
        if (auto* browser_window = qobject_cast<BrowserWindow*>(window()); browser_window && browser_window->current_tab() != Application::the().active_tab())
            return;
    }
    Application::the().run_shortcut_after_page(*this, event, key_event.document_id);
}

#if !defined(Q_OS_MACOS)
QAccessibleInterface* WebContentView::accessibility_interface_for_node(i64 node_id)
{
    if (auto* existing = m_accessibility_elements.value(node_id, nullptr))
        return existing;

    if (!m_accessibility_manager || !m_accessibility_manager->node(node_id))
        return nullptr;

    auto* iface = new AccessibilityInterface(node_id, m_accessibility_manager.ptr(), this);
    m_accessibility_elements.insert(node_id, iface);
    m_accessibility_node_ids.insert(iface, node_id);
    return iface;
}

Optional<i64> WebContentView::accessibility_node_id_of(QAccessibleInterface const* iface) const
{
    auto it = m_accessibility_node_ids.constFind(iface);
    if (it == m_accessibility_node_ids.constEnd())
        return {};
    return it.value();
}
#endif

}
