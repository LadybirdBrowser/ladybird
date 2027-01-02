/*
 * Copyright (c) 2022-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Matthew Costa <ucosty@gmail.com>
 * Copyright (c) 2022, Filiph Sandström <filiph.sandstrom@filfatstudios.com>
 * Copyright (c) 2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2024-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2025, Simon Farre <simon.farre.cx@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <AK/Platform.h>
#include <AK/StdLibExtras.h>
#include <AK/TemporaryChange.h>
#include <AK/TypeCasts.h>
#include <AK/Vector.h>
#include <LibCore/BrowserVersion.h>
#include <LibCore/EventLoop.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/HistoryStore.h>
#include <LibWebView/URL.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/BackgroundTabLoader.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/CardDialog.h>
#include <UI/Qt/ChromeLayout.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/DevToolsBanner.h>
#include <UI/Qt/DevToolsPane.h>
#include <UI/Qt/ExtensionPopover.h>
#include <UI/Qt/ExtensionShortcut.h>
#include <UI/Qt/ExtensionSidePanel.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/Icon.h>
#include <UI/Qt/LadybirdButton.h>
#include <UI/Qt/Menu.h>
#include <UI/Qt/Motion.h>
#include <UI/Qt/PageDialogs.h>
#include <UI/Qt/Popover.h>
#include <UI/Qt/RemoteDownloads.h>
#include <UI/Qt/SessionStore.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/SystemAppearance.h>
#include <UI/Qt/SystemPrompt.h>
#if defined(AK_OS_MACOS)
#    include <UI/Qt/MacWindow.h>
#endif
#include <UI/Qt/TabBar.h>
#include <UI/Qt/Theme.h>
#include <UI/Qt/WebContentView.h>
#include <UI/Qt/WheelInput.h>
#include <UI/Qt/WindowControlButton.h>

#include <QAbstractButton>
#include <QActionGroup>
#include <QApplication>
#include <QContextMenuEvent>
#include <QCursor>
#include <QDialog>
#include <QFocusEvent>
#include <QGuiApplication>
#include <QHBoxLayout>
#include <QIcon>
#include <QKeyEvent>
#include <QLabel>
#include <QMenuBar>
#include <QMouseEvent>
#include <QPainter>
#include <QPainterPath>
#include <QPlatformSurfaceEvent>
#include <QPropertyAnimation>
#include <QPushButton>
#include <QScreen>
#include <QShortcut>
#include <QSurfaceFormat>
#include <QTabBar>
#include <QTimer>
#include <QVBoxLayout>
#include <QWheelEvent>
#include <QWidget>
#include <QWindow>

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#    include <dwmapi.h>
#endif

namespace Ladybird {

static BrowserWindow* s_resize_cursor_owner;

static constexpr int LADYBIRD_MENU_WIDTH = 280;
static constexpr int WINDOW_RESIZE_BORDER_WIDTH = 6;
static constexpr int WINDOW_RESIZE_CORNER_WIDTH = WINDOW_RESIZE_BORDER_WIDTH * 2;
static constexpr int WINDOW_CORNER_RADIUS = 6;
static constexpr int MENU_BAR_LEADING_ROOM = 8;
#if defined(AK_OS_MACOS)
// NB: AppKit puts the traffic lights 10 px in, so they move this far to sit NATIVE_MACOS_WINDOW_CONTROLS_INSET in.
static constexpr int NATIVE_WINDOW_CONTROL_X_OFFSET = NATIVE_MACOS_WINDOW_CONTROLS_INSET - 10;
static constexpr int NATIVE_WINDOW_CONTROL_Y_OFFSET = NATIVE_MACOS_WINDOW_CONTROLS_INSET - 10;
#endif

// The widget in a tab that takes the focus when the tab is shown: an address being edited, or else whatever had the focus
// in the tab, or else the page.
static QWidget& focus_widget_for_tab(Tab& tab)
{
    if (auto* location_edit = tab.location_edit_with_parked_editing())
        return *location_edit;
    if (auto* pane = tab.devtools_pane(); pane && pane->is_docked() && pane->had_focus_when_hidden())
        return pane->focus_target();
    if (auto* tab_focus_widget = tab.focusWidget(); tab_focus_widget && tab.isAncestorOf(tab_focus_widget))
        return *tab_focus_widget;
    return tab.view();
}

// Whether the focus is in the address field of one of the window's tabs, whose focus ring then shows.
static bool focus_is_in_location_edit_of(QWidget const& window)
{
    auto* focus_widget = QApplication::focusWidget();
    return focus_widget && focus_widget->window() == &window && is<LocationEdit>(*focus_widget);
}

static bool is_empty_window_drag_region(QWidget const& widget, QPoint position)
{
    return widget.property(WINDOW_DRAG_REGION_PROPERTY).toBool() && widget.childAt(position) == nullptr;
}

bool left_press_moves_window(QWidget const& widget, QPoint position)
{
    if (widget.childAt(position) != nullptr)
        return false;
    if (auto const* tab_bar = as_if<TabBar>(widget))
        return !tab_bar->has_tab_at(position);
    return widget.property(WINDOW_DRAG_REGION_PROPERTY).toBool() || widget.property(MOVES_WINDOW_ON_PRESS_PROPERTY).toBool();
}

FullscreenMode::FullscreenMode(BrowserWindow* window, ExclusiveAccessToast* toast)
    : QObject(window)
    , m_window(window)
    , m_toast(toast)
{
    connect(m_toast, &QPushButton::clicked, this, [this]() {
        exit(ExitInitiatedBy::UI);
    });
}

void FullscreenMode::exit(ExitInitiatedBy initiated_by, Tab const* requesting_tab)
{
    if (!is_api_fullscreen() || (requesting_tab && requesting_tab != m_fullscreen_tab))
        return;

    qApp->removeEventFilter(this);
    // NB: The tab is let go of first, so the window leaving full screen below doesn't end it a second time.
    auto* tab = exchange(m_fullscreen_tab, nullptr);
    // NB: The tab that went full screen is told it left, even when another tab is current by now.
    if (m_window->tab_index(tab) != -1) {
        if (initiated_by == ExitInitiatedBy::UI)
            tab->view().exit_fullscreen();
        tab->view().set_is_fullscreen(Web::ViewportIsFullscreen::No);
    }
    emit on_exit_fullscreen();
}

static bool has_ancestor(QWidget const& widget, QWidget const& ancestor)
{
    // NB: QWidget::isAncestorOf() stops at the edge of a window, and a dialog is one.
    for (auto const* parent = widget.parentWidget(); parent; parent = parent->parentWidget()) {
        if (parent == &ancestor)
            return true;
    }
    return false;
}

static bool dialog_blocks_window(QDialog const& dialog, BrowserWindow const& window)
{
    switch (dialog.windowModality()) {
    case Qt::NonModal:
        return false;
    case Qt::ApplicationModal:
        return true;
    case Qt::WindowModal:
        return !dialog.parentWidget() || has_ancestor(dialog, window);
    }
    VERIFY_NOT_REACHED();
}

bool FullscreenMode::may_enter() const
{
    if (SystemPrompt::is_any_open())
        return false;
    for (auto const* widget : QApplication::topLevelWidgets()) {
        if (auto const* dialog = qobject_cast<QDialog const*>(widget); dialog && dialog->isVisible() && dialog_blocks_window(*dialog, *m_window))
            return false;
    }
    return true;
}

void FullscreenMode::enter(Tab* tab)
{
    // NB: One tab holds fullscreen at a time, and the window's state is restored for it before the next one takes it.
    if (m_fullscreen_tab && m_fullscreen_tab != tab)
        exit(ExitInitiatedBy::UI);

    // NB: Another request from the tab that holds fullscreen, such as from another of its frames, keeps the window
    //     state saved for the first one.
    if (m_fullscreen_tab == tab) {
        if (m_window->isFullScreen())
            entered_fullscreen();
        return;
    }

    qApp->installEventFilter(this);
    m_fullscreen_tab = tab;
    auto window_was_fullscreen = m_window->isFullScreen();
    m_window->enter_fullscreen();
    // NB: A window the user already made full screen has no state change to report, so the page gets it at once.
    if (window_was_fullscreen)
        entered_fullscreen();
}

void FullscreenMode::entered_fullscreen()
{
    // NB: The toast is only for a page that went full screen: Esc and a click on it leave the page's full screen, and
    //     neither leaves a window the user made full screen.
    if (!m_fullscreen_tab || m_window->tab_index(m_fullscreen_tab) == -1)
        return;
    m_fullscreen_tab->view().set_is_fullscreen(Web::ViewportIsFullscreen::Yes);
    update_toast_notice();
    // Let button float in place for 3 times the time it takes to animate it in place.
    m_debounce.start(*this, button_animation_time() * 3);
    m_toast->animate_show();
}

bool FullscreenMode::is_api_fullscreen() const
{
    return m_fullscreen_tab;
}

QString FullscreenMode::host() const
{
    if (!m_fullscreen_tab || m_window->tab_index(m_fullscreen_tab) == -1 || !m_fullscreen_tab->url().host().has_value())
        return {};
    return qstring_from_ak_string(m_fullscreen_tab->url().serialized_host());
}

void FullscreenMode::update_toast_notice()
{
    if (auto pointer_lock_host = m_window->pointer_lock_host(); pointer_lock_host.has_value())
        m_toast->set_notice(*pointer_lock_host, ExclusiveAccessToast::Notice::FullscreenAndPointerLock);
    else
        m_toast->set_notice(host(), ExclusiveAccessToast::Notice::Fullscreen);
}

void FullscreenMode::maybe_animate_show_exit_button(QPointF pos)
{
    u64 const mouse_y = static_cast<u64>(pos.y());
    u64 const threshold = static_cast<u64>(m_window->height() * 0.01);

    if (m_debounce.is_active()) {
        return;
    }

    // Display the button if the mouse is 1% from the top
    if (mouse_y <= threshold) {
        if (!m_toast->isVisible()) {
            m_debounce.start(*this, button_animation_time() * 3);
            m_toast->animate_show();
        }
    } else if (mouse_y > (threshold * 10) && m_toast->isVisible()) {
        // if the button has floated in, we want to hide it when leaving the top 10%
        m_toast->hide();
    }
}

bool FullscreenMode::eventFilter(QObject* obj, QEvent* event)
{
    ASSERT(is_api_fullscreen());
    // NB: A locked pointer has no cursor to bring to the top of the screen, or to take away from there.
    if (event->type() == QEvent::MouseMove && !m_window->pointer_lock_host().has_value()) {
        QMouseEvent* mouse_event = static_cast<QMouseEvent*>(event);
        maybe_animate_show_exit_button(m_window->mapFromGlobal(mouse_event->globalPosition().toPoint()));
    }

    // Whatever a dialog asks, the user has to see which page they answer. Only the dialog of the page's own date or color
    // input asks for nothing but a value.
    if (event->type() == QEvent::Show) {
        auto const* dialog = qobject_cast<QDialog*>(obj);
        if (dialog && dialog_blocks_window(*dialog, *m_window) && !(dialog->property(PAGE_INPUT_DIALOG_PROPERTY).toBool() && has_ancestor(*dialog, *m_fullscreen_tab)))
            exit(ExitInitiatedBy::UI);
    }

    return QObject::eventFilter(obj, event);
}

// NB: Clicking the toast leaves full screen too. A locked pointer has no cursor to click it with.
static constexpr int FULLSCREEN_TOAST_HEIGHT = 38;
static constexpr int FULLSCREEN_TOAST_TOP = 28;
static constexpr int FULLSCREEN_TOAST_PADDING = 18;
static constexpr int FULLSCREEN_TOAST_GAP = 10;
static constexpr int FULLSCREEN_TOAST_VISIBLE_MS = 3000;

static QFont fullscreen_toast_font(QFont font, QFont::Weight weight = QFont::Normal)
{
    font.setPixelSize(13);
    font.setWeight(weight);
    return font;
}

ExclusiveAccessToast::ExclusiveAccessToast(QWidget* parent)
    : QPushButton(parent)
{
#if defined(AK_OS_MACOS)
    // The web content view is a native QRhiWidget on macOS, so this overlay must also be native to remain above it.
    setAttribute(Qt::WA_NativeWindow);
#endif
    setAttribute(Qt::WA_TranslucentBackground);
    setAccessibleName("Exit full screen");
    setCursor(Qt::PointingHandCursor);
    hide();
    cast_floating_shadow(*this, FULLSCREEN_TOAST_HEIGHT / 2.0, FloatingShadowTone::Dark);
    m_widget_animation = new QPropertyAnimation(this, "pos", this);
    m_hide_timer = new QTimer(this);
    m_hide_timer->setSingleShot(true);
    m_hide_timer->setInterval(FULLSCREEN_TOAST_VISIBLE_MS);
    // NB: A toast under the pointer stays until the pointer leaves it, rather than for good.
    QObject::connect(m_hide_timer, &QTimer::timeout, this, [this] {
        if (underMouse())
            m_hide_timer->start();
        else
            hide();
    });
}

void ExclusiveAccessToast::set_notice(QString host, Notice notice)
{
    m_host = AK::move(host);
    m_notice = notice;
    setAccessibleName(notice == Notice::PointerLock ? QStringLiteral("Pointer locked") : QStringLiteral("Exit full screen"));
    // NB: A toast on display keeps its center as its text changes, as when the pointer lock ends while it shows.
    auto old_width = width();
    resize(sizeHint());
    if (isVisible() && m_widget_animation->state() != QAbstractAnimation::Running)
        move(x() + ((old_width - width()) / 2), y());
    else if (m_widget_animation->state() == QAbstractAnimation::Running)
        m_widget_animation->setEndValue(m_widget_animation->endValue().toPoint() + QPoint((old_width - width()) / 2, 0));
    update();
}

// What the site has, which follows its host if the toast names one.
QString ExclusiveAccessToast::message() const
{
    switch (m_notice) {
    case Notice::Fullscreen:
        return m_host.isEmpty() ? QStringLiteral("Full screen") : QStringLiteral(" is now full screen");
    case Notice::PointerLock:
        return m_host.isEmpty() ? QStringLiteral("This page has control of your pointer") : QStringLiteral(" has control of your pointer");
    case Notice::FullscreenAndPointerLock:
        return m_host.isEmpty() ? QStringLiteral("This page is full screen and has control of your pointer") : QStringLiteral(" is full screen and has control of your pointer");
    }
    VERIFY_NOT_REACHED();
}

QString ExclusiveAccessToast::action() const
{
    return m_notice == Notice::PointerLock ? QStringLiteral("Press Esc to show your cursor") : QStringLiteral("Press Esc to exit");
}

QSize ExclusiveAccessToast::sizeHint() const
{
    auto host_width = m_host.isEmpty() ? 0 : QFontMetrics(fullscreen_toast_font(font(), QFont::DemiBold)).horizontalAdvance(m_host);
    auto text_width = host_width + QFontMetrics(fullscreen_toast_font(font())).horizontalAdvance(message());
    auto action_width = QFontMetrics(fullscreen_toast_font(font())).horizontalAdvance(action());
    auto width = (2 * FULLSCREEN_TOAST_PADDING) + text_width + (2 * FULLSCREEN_TOAST_GAP) + 1 + action_width;
    // NB: The toast stays inside the window, see paintEvent().
    if (parentWidget())
        width = min(width, parentWidget()->width());
    return { width, FULLSCREEN_TOAST_HEIGHT };
}

void ExclusiveAccessToast::paintEvent(QPaintEvent*)
{
    QPainter painter(this);
    painter.setRenderHint(QPainter::Antialiasing);

    QRectF pill = QRectF(rect()).adjusted(0.5, 0.5, -0.5, -0.5);
    painter.setPen(QPen(QColor(255, 255, 255, 26), 1));
    painter.setBrush(QColor(28, 28, 30));
    painter.drawRoundedRect(pill, pill.height() / 2, pill.height() / 2);

    auto x = FULLSCREEN_TOAST_PADDING;
    auto draw_text = [&](QString const& text, QFont const& font, QColor const& color) {
        painter.setFont(font);
        painter.setPen(color);
        auto width = QFontMetrics(font).horizontalAdvance(text);
        painter.drawText(QRect(x, 0, width, height()), Qt::AlignVCenter | Qt::AlignLeft, text);
        x += width;
    };
    // NB: A toast narrower than its notice elides the host, then the message, so that the action stays in view. The host
    //     keeps up to half of the room, so that the toast still names the site.
    auto host_font = fullscreen_toast_font(font(), QFont::DemiBold);
    auto text_font = fullscreen_toast_font(font());
    auto text_width = width() - (2 * FULLSCREEN_TOAST_PADDING) - (2 * FULLSCREEN_TOAST_GAP) - 1 - QFontMetrics(text_font).horizontalAdvance(action());
    auto message = this->message();
    auto host = m_host;
    auto full_host_width = QFontMetrics(host_font).horizontalAdvance(host);
    auto full_message_width = QFontMetrics(text_font).horizontalAdvance(message);
    if (text_width < full_host_width + full_message_width) {
        auto host_width = max(text_width - full_message_width, min(full_host_width, text_width / 2));
        host = QFontMetrics(host_font).elidedText(host, Qt::ElideMiddle, max(0, host_width));
        message = QFontMetrics(text_font).elidedText(message, Qt::ElideRight, max(0, text_width - QFontMetrics(host_font).horizontalAdvance(host)));
    }
    if (!host.isEmpty())
        draw_text(host, host_font, Qt::white);
    draw_text(message, text_font, Qt::white);

    x += FULLSCREEN_TOAST_GAP;
    painter.fillRect(QRect(x, (height() - 14) / 2, 1, 14), QColor(255, 255, 255, 64));
    x += 1 + FULLSCREEN_TOAST_GAP;
    draw_text(action(), fullscreen_toast_font(font()), QColor(0xd0, 0xd0, 0xd6));
}

void ExclusiveAccessToast::animate_show(QWidget const* anchor)
{
    auto container = parentWidget() ? parentWidget()->rect() : (screen() ? QRect({}, screen()->geometry().size()) : QRect {});
    if (anchor && parentWidget())
        container = QRect(anchor->mapTo(parentWidget(), QPoint(0, 0)), anchor->size());
    // NB: The toast is centered by the width it has for its notice, within what it is centered in.
    resize(min(sizeHint().width(), container.width()), FULLSCREEN_TOAST_HEIGHT);
    int const destination_x = container.x() + ((container.width() - width()) / 2);
    int const destination_y = container.y() + FULLSCREEN_TOAST_TOP;

    // NB: A toast already on display takes on its new notice where it is, and stays as long as a new one.
    if (isVisible()) {
        m_widget_animation->stop();
        move(destination_x, destination_y);
        m_hide_timer->start();
        return;
    }

    show();
    raise();
#if defined(AK_OS_MACOS)
    // NB: A native child can't show the page through its corners, so its view is rounded instead.
    round_appkit_view_corners(*this, FULLSCREEN_TOAST_HEIGHT / 2.0, QColor(255, 255, 255, 26));
#endif
    m_hide_timer->start();

    // The toast slides down into place, unless the system asks for less motion.
    m_widget_animation->stop();
    m_widget_animation->setDuration(SystemAppearance::prefers_reduced_motion() ? 0 : Motion::BASE);
    m_widget_animation->setStartValue(QPoint(destination_x, container.y() - height()));
    m_widget_animation->setEndValue(QPoint(destination_x, destination_y));
    m_widget_animation->setEasingCurve(Motion::enter_easing());
    m_widget_animation->start();
}

// Private windows have a dark icon of their own, so they are easy to tell apart in the taskbar.
static QIcon const& app_icon(WebView::IsPrivate is_private)
{
    static QIcon icon;
    static QIcon private_icon;
    auto& cached_icon = is_private == WebView::IsPrivate::Yes ? private_icon : icon;
    if (cached_icon.isNull()) {
        QPixmap pixmap;
        pixmap.load(is_private == WebView::IsPrivate::Yes ? ":/Icons/ladybird-private.png" : ":/Icons/ladybird.png");
        cached_icon = QIcon(pixmap);
    }
    return cached_icon;
}

BrowserWindow::BrowserWindow(Vector<URL::URL> const& initial_urls, IsPopupWindow is_popup_window, WebView::IsPrivate is_private, Optional<u64> hub_view_id, Optional<SessionWindowId> restored_session_window_id)
    : WebView::SettingsObserver(Application::settings())
    , HubWindow(static_cast<QWidget&>(*this))
    , m_is_private(is_private)
    , m_tabs_container(new TabWidget(is_private, this))
    , m_is_popup_window(is_popup_window)
{
    // NB: The toolbar is made before the rest of the window, so it learns of the session's downloads once it is all here.
    toolbar().update_downloads_button();

    // A restored window keeps the session row the store re-adopted for it.
    if (restored_session_window_id.has_value())
        m_session_window_id = restored_session_window_id;
    else
        register_window_with_session_store();

#if defined(AK_OS_MACOS)
    setWindowFlag(Qt::ExpandedClientAreaHint);
    setWindowFlag(Qt::NoTitleBarBackgroundHint);
    setAttribute(Qt::WA_ContentsMarginsRespectsSafeArea, false);
#else
    set_client_side_decoration_flags(uses_client_side_decorations());

    // Wayland uses the window mask for input only, so the corners also need a transparent background.
    if (QGuiApplication::platformName().startsWith("wayland"))
        setAttribute(Qt::WA_TranslucentBackground);
#endif
    setAttribute(Qt::WA_OpaquePaintEvent, !testAttribute(Qt::WA_TranslucentBackground));
#if defined(AK_OS_MACOS)
    // NB: Qt would otherwise keep up to three window-sized surfaces for this window, and copy each whole surface from
    //     the previous one, while the page's own layer covers nearly all of them. With one surface, Qt repaints what
    //     the window server is reading, so the chrome above the page is shown from snapshots of the surface.
    setAttribute(Qt::WA_NativeWindow);
    auto surface_format = windowHandle()->format();
    surface_format.setSwapBehavior(QSurfaceFormat::SingleBuffer);
    windowHandle()->setFormat(surface_format);
    m_window_chrome_snapshots.emplace(*this, [this] {
        auto* tab = current_tab();
        return tab && tab->view().isVisible() ? tab->view().mapTo(this, QPoint {}).y() : 0;
    });
#endif
    setWindowIcon(app_icon(is_private));
    qApp->installEventFilter(this);
    update_window_border();

    m_tabs_container->on_vertical_tabs_toggle_requested = [this] {
        toggle_sidebar();
    };
    update_tabs_display();

    m_screen_observer = new WindowScreenObserver(*this);
    m_screen_observer->on_device_pixel_ratio_change = [this] {
        for_each_view_beside_a_page([this](auto& view) {
            view.set_device_pixel_ratio(m_screen_observer->device_pixel_ratio());
        });
        for_each_tab([this](auto& tab) {
            tab.view().set_device_pixel_ratio(m_screen_observer->device_pixel_ratio());
        });
    };
    m_screen_observer->on_display_metadata_change = [this] {
        for_each_view_beside_a_page([this](auto& view) {
            view.set_display_metadata(display_id(), refresh_rate(), high_dynamic_range_headroom());
        });
        for_each_tab([this](auto& tab) {
            tab.view().set_display_metadata(m_screen_observer->display_id(), m_screen_observer->refresh_rate(), m_screen_observer->high_dynamic_range_headroom());
        });
    };

    initialize_application_actions();
    initialize_application_menu();
    initialize_ladybird_menu();
    initialize_window_context_menu();
    update_extension_shortcuts();
    update_chrome_style();

    m_toast = new ExclusiveAccessToast { this };
    m_fullscreen_mode = new FullscreenMode { this, m_toast };
    connect(m_fullscreen_mode, &FullscreenMode::on_exit_fullscreen, this, &BrowserWindow::exit_fullscreen);
    // NB: A page that keeps the pointer locked as it leaves full screen still tells of the lock.
    connect(m_fullscreen_mode, &FullscreenMode::on_exit_fullscreen, this, [this] {
        m_toast->hide();
        update_pointer_lock_toast();
    });

    QObject::connect(m_tabs_container, &TabWidget::current_tab_changed, this, [this](int index) {
        auto* tab = m_tabs_container->tab(index);
        if (tab)
            update_window_title(tab->title());

        auto focus_was_in_location_edit = focus_is_in_location_edit_of(*this);
        set_current_tab(tab);
        // Moving the current tab changes its index too. Its address field lives in the toolbar,
        // so looking for focus inside the tab in that case would give it to the page.
        if (tab && focusWidget() != &tab->location_edit()) {
            auto& focus_widget = focus_widget_for_tab(*tab);
#if defined(AK_OS_MACOS)
            make_appkit_window_first_responder(focus_widget);
#endif
            focus_widget.setFocus();
            // NB: As the focus moves from one tab's address field to another's, their focus ring stays as it is.
            if (auto* location_edit = as_if<LocationEdit>(focus_widget); location_edit && focus_was_in_location_edit)
                location_edit->show_focus_ring_at_once();
        }
        fullscreen_mode().exit(FullscreenMode::ExitInitiatedBy::UI);
    });
    QObject::connect(m_tabs_container, &TabWidget::tab_close_requested, this, &BrowserWindow::request_to_close_tab);
    QObject::connect(m_tabs_container->tab_bar(), &QTabBar::tabMoved, this, [this](int, int to) {
        sync_session_tab_order();
        // NB: The tab widget moved the tab before this, as it connected first.
        auto* tab = m_tabs_container->tab(to);
        report_window_to_hub(tab && tab->is_loaded() ? Optional<u64> { tab->view().view_id() } : Optional<u64> {});
    });
    QObject::connect(m_tabs_container, &TabWidget::tabs_changed, this, [this] {
        report_window_to_hub();
    });

    if (hub_view_id.has_value()) {
        create_new_tab(Web::HTML::ActivateTab::Yes, TabLocation::end(), *hub_view_id);
    } else {
        for (size_t i = 0; i < initial_urls.size(); ++i)
            create_new_tab((i == 0) ? Web::HTML::ActivateTab::Yes : Web::HTML::ActivateTab::No, TabLocation::end());
    }

    m_tabs_container->set_new_tab_action(Application::the().new_tab_action());

    auto* main_widget = new QWidget(this);
    auto* main_layout = new QVBoxLayout(main_widget);
    main_layout->setContentsMargins(0, 0, 0, 0);
    main_layout->setSpacing(0);
    main_layout->addWidget(m_tabs_container, 1);

    m_devtools_banner = new DevToolsBanner(main_widget);
    connect(m_devtools_banner, &DevToolsBanner::help_requested, this, [this] {
        static AK::NeverDestroyed<URL::URL> url = URL::Parser::basic_parse("https://github.com/LadybirdBrowser/ladybird/blob/master/Documentation/DevTools.md"sv).release_value();
        new_tab_from_url(*url, Web::HTML::ActivateTab::Yes, TabLocation::after_current_tab());
    });
    connect(m_devtools_banner, &DevToolsBanner::launch_client_requested, this, [] {
        HubConnection::the().async_launch_devtools_client();
    });
    connect(m_devtools_banner, &DevToolsBanner::disable_requested, this, [] {
        HubConnection::the().async_toggle_devtools_enabled();
    });
    m_devtools_banner->hide();
    main_layout->addWidget(m_devtools_banner);

    setCentralWidget(main_widget);
    setContextMenuPolicy(Qt::PreventContextMenu);

    // The first tab was made current before the tabs were in the window, so its focus never reached the window. Without
    // it, the window would give the focus to its first focusable widget once it is activated, rather than to the page.
    if (m_current_tab)
        focus_widget_for_tab(*m_current_tab).setFocus();

    if (Application::the().devtools_port().has_value())
        on_devtools_enabled();
}

BrowserWindow::~BrowserWindow()
{
    Theme::clear_extension_colors(*this);
    qApp->removeEventFilter(this);
    clear_resize_cursor();

    // NB: A window that hides moves the focus, which makes the application look at this one.
    for_each_tab([](auto& tab) { tab.close_devtools_window(); });

    // NB: A window that goes away without a close event tells the Hub that it closes too, before its tabs do.
    m_closing_for_hub = true;
    report_window_to_hub();

    // NB: A window that goes away while a caller waits on its close check stands in the way of no close.
    if (auto on_complete = AK::move(m_window_close_preflight_on_complete)) {
        Core::deferred_invoke([on_complete = AK::move(on_complete)] {
            on_complete(true);
        });
    }
}

#if defined(AK_OS_MACOS)
static constexpr auto minimize_shortcut = Qt::CTRL | Qt::Key_M;
#endif

static void for_each_tab_shortcut(Function<void(QKeySequence const&, Optional<int>)> const& visit)
{
    // On Linux, Alt+number is the conventional shortcut for selecting a tab.
    Vector<Qt::KeyboardModifier, 2> tab_selection_modifiers { Qt::ControlModifier };
#if !defined(AK_OS_MACOS) && !defined(AK_OS_WINDOWS)
    tab_selection_modifiers.append(Qt::AltModifier);
#endif

    for (auto modifier : tab_selection_modifiers) {
        for (int i = 0; i < 8; ++i)
            visit(QKeySequence(modifier | static_cast<Qt::Key>(Qt::Key_1 + i)), i);
        visit(QKeySequence(modifier | Qt::Key_9), {});
    }
}

QList<QKeySequence> BrowserWindow::window_shortcuts()
{
    QList<QKeySequence> shortcuts;
    for_each_tab_shortcut([&](auto const& key, auto) { shortcuts.append(key); });
#if defined(AK_OS_MACOS)
    shortcuts.append(minimize_shortcut);
#endif
    return shortcuts;
}

void BrowserWindow::initialize_application_actions()
{
    // The window needs its own shortcuts when the system menu bar is hidden.
    Application::the().add_global_application_actions(*this);

    for_each_tab_shortcut([this](auto const& key, Optional<int> index) {
        new QShortcut(key, this, [this, index] {
            int last = m_tabs_container->count() - 1;
            if (last > 0)
                m_tabs_container->set_current_index(min(index.value_or(last), last));
        });
    });
}

void BrowserWindow::update_extension_shortcuts()
{
    for (auto* shortcut : m_extension_shortcuts)
        delete shortcut;
    m_extension_shortcuts.clear();
    m_extension_digit_shortcuts.clear();
    auto* hub = HubConnection::the_if_connected();
    if (!hub)
        return;
    auto const& keys = hub->extension_shortcuts(is_private() == WebView::IsPrivate::Yes);
    if (keys.is_empty())
        return;
    auto reserved = Application::the().shortcuts_for_window(*this);
    for (auto const& key : keys) {
        auto sequence = key_sequence_for_extension_shortcut(qstring_from_ak_string(key));
        if (sequence.isEmpty() || reserved.contains(sequence))
            continue;
        if (sequence[0].key() >= Qt::Key_0 && sequence[0].key() <= Qt::Key_9) {
            m_extension_digit_shortcuts.set(key);
            continue;
        }
        auto* shortcut = new QShortcut(sequence, this, [this, key] { activate_extension_command(key); });
        // The play/pause button can arrive as either of these two keys.
        if (sequence[0].key() == Qt::Key_MediaPlay && !reserved.contains(QKeySequence(Qt::Key_MediaTogglePlayPause)))
            shortcut->setKeys({ sequence, QKeySequence(Qt::Key_MediaTogglePlayPause) });
        shortcut->setAutoRepeat(false);
        m_extension_shortcuts.append(shortcut);
    }
}

void BrowserWindow::activate_extension_command(String const& key)
{
    if (m_current_tab && m_current_tab->is_loaded())
        HubConnection::the().async_extension_command_activated(view().view_id(), key);
}

void BrowserWindow::initialize_application_menu()
{
    setMenuBar(Application::the().create_application_menu_bar(Application::ForBrowserWindow::Yes));
    menuBar()->setObjectName("LadybirdMenuBar");

#if defined(AK_OS_MACOS)
    // Like any Mac app's Window menu, this one sits before the Help menu, and AppKit adds its own window commands to it.
    auto* window_menu = new QMenu("&Window", menuBar());
    menuBar()->insertMenu(Application::the().help_menu()->menuAction(), window_menu);

    auto* minimize_action = window_menu->addAction("Minimize");
    minimize_action->setShortcut(minimize_shortcut);
    connect(minimize_action, &QAction::triggered, this, [this] { showMinimized(); });

    auto* zoom_action = window_menu->addAction("Zoom");
    connect(zoom_action, &QAction::triggered, this, [this] { toggle_window_maximized(); });

    register_windows_menu(*window_menu, *this);
#endif

    create_menu_bar_window_controls();
    update_menu_bar_visibility();
}

// The Ladybird menu holds what a window's own button is for: new tabs and windows, history, bookmarks and downloads,
// settings, and Ladybird itself. On macOS the menu bar holds everything else. Elsewhere the menu holds the rest too.
void BrowserWindow::initialize_ladybird_menu()
{
    auto& application = Application::the();

    m_ladybird_menu = new QMenu(this);
    m_ladybird_menu->setObjectName("LadybirdMenu");
    m_ladybird_menu->setMinimumWidth(LADYBIRD_MENU_WIDTH);

    m_ladybird_menu->addAction(application.new_tab_action());
    m_ladybird_menu->addAction(application.new_window_action());
    m_ladybird_menu->addAction(application.new_private_window_action());
    m_ladybird_menu->addAction(application.reopen_recently_closed_tab_action());
    if (m_is_private == WebView::IsPrivate::Yes) {
        auto* restart_private_session_action = m_ladybird_menu->addAction("Start a Fresh Private Session…");
        QObject::connect(restart_private_session_action, &QAction::triggered, this, [this] {
            if (m_current_tab)
                m_current_tab->show_private_session_popover();
        });
    }
    m_ladybird_menu->addSeparator();

    m_ladybird_menu->addMenu(application.history_menu());
    m_ladybird_menu->addMenu(application.bookmarks_menu());
    auto* downloads_action = add_menu_action(*m_ladybird_menu, "Downloads"sv, [this] {
        toolbar().show_downloads_popover();
    });
    set_shortcut_hint(*downloads_action, *application.open_downloads_action());
    m_ladybird_menu->addAction(application.open_extensions_action());
    m_ladybird_menu->addSeparator();

    m_ladybird_menu_zoom_row = new MenuZoomRow(*m_ladybird_menu, *application.zoom_out_action(), *application.reset_zoom_action(), *application.zoom_in_action(), toolbar().zoom_level_action());
    m_ladybird_menu->addAction(m_ladybird_menu_zoom_row);
    m_ladybird_menu->addAction(application.find_in_page_action());
    m_ladybird_menu->addSeparator();

    m_ladybird_menu->addAction(application.open_settings_action());
    m_ladybird_menu->addMenu(application.inspect_menu());
    m_ladybird_menu->addMenu(application.debug_menu());
    m_ladybird_menu->addMenu(application.help_menu());
    // NB: On macOS, the application menu has Quit.
#if !defined(AK_OS_MACOS)
    m_ladybird_menu->addAction(application.quit_action());
#endif

    m_tabs_container->ladybird_button().setMenu(m_ladybird_menu);
}

enum class TabLayoutChoice : u8 {
    AlongTheTop,
    DownTheLeftSide,
    DownTheRightSide,
    InTheLeftSidebar,
    InTheRightSidebar,
};

static TabLayoutChoice tab_layout_choice(WebView::TabSettings const& tab_settings)
{
    if (!tab_settings.vertical_tabs_enabled)
        return TabLayoutChoice::AlongTheTop;
    auto on_right = tab_settings.vertical_tabs_position == WebView::VerticalTabsPosition::Right;
    if (tab_settings.everything_in_sidebar)
        return on_right ? TabLayoutChoice::InTheRightSidebar : TabLayoutChoice::InTheLeftSidebar;
    return on_right ? TabLayoutChoice::DownTheRightSide : TabLayoutChoice::DownTheLeftSide;
}

void BrowserWindow::initialize_window_context_menu()
{
    m_window_context_menu = new QMenu(this);

    auto* new_tab_action = m_window_context_menu->addAction("New &Tab");
    QObject::connect(new_tab_action, &QAction::triggered, this, [this] {
        open_new_tab();
    });

    m_reopen_closed_tab_action = m_window_context_menu->addAction("&Reopen Closed Tab");
    QObject::connect(m_reopen_closed_tab_action, &QAction::triggered, this, [this] {
        Application::the().reopen_recently_closed_tab(this);
    });

    m_window_context_menu->addSeparator();

    m_always_on_top_action = m_window_context_menu->addAction("Always on T&op");
    m_always_on_top_action->setCheckable(true);
    QObject::connect(m_always_on_top_action, &QAction::triggered, this, &BrowserWindow::set_always_on_top);

    m_window_context_menu->addSeparator();

    // The tab layouts of Settings, with the sidebar's side made part of the choice.
    auto* tab_layout_menu = m_window_context_menu->addMenu("Tab &Layout");
    m_tab_layout_actions = new QActionGroup(this);
    auto add_tab_layout = [&](char const* text, TabLayoutChoice choice) {
        auto* action = tab_layout_menu->addAction(text);
        action->setCheckable(true);
        action->setData(to_underlying(choice));
        m_tab_layout_actions->addAction(action);
        QObject::connect(action, &QAction::triggered, this, [choice] {
            auto tab_settings = Application::settings().tab_settings();
            tab_settings.vertical_tabs_enabled = choice != TabLayoutChoice::AlongTheTop;
            tab_settings.everything_in_sidebar = first_is_one_of(choice, TabLayoutChoice::InTheLeftSidebar, TabLayoutChoice::InTheRightSidebar);
            if (first_is_one_of(choice, TabLayoutChoice::DownTheLeftSide, TabLayoutChoice::InTheLeftSidebar))
                tab_settings.vertical_tabs_position = WebView::VerticalTabsPosition::Left;
            else if (first_is_one_of(choice, TabLayoutChoice::DownTheRightSide, TabLayoutChoice::InTheRightSidebar))
                tab_settings.vertical_tabs_position = WebView::VerticalTabsPosition::Right;
            Application::settings().set_tab_settings(tab_settings);
        });
    };
    add_tab_layout("Along the &Top", TabLayoutChoice::AlongTheTop);
    add_tab_layout("Down the &Left Side", TabLayoutChoice::DownTheLeftSide);
    add_tab_layout("Down the &Right Side", TabLayoutChoice::DownTheRightSide);
    add_tab_layout("In the Left &Sidebar", TabLayoutChoice::InTheLeftSidebar);
    add_tab_layout("In the Right S&idebar", TabLayoutChoice::InTheRightSidebar);
}

void BrowserWindow::show_window_context_menu(QPoint global_position)
{
    m_reopen_closed_tab_action->setEnabled(session().has_closed_units());
    m_always_on_top_action->setChecked(windowFlags().testFlag(Qt::WindowStaysOnTopHint));
    auto current_tab_layout = to_underlying(tab_layout_choice(Application::settings().tab_settings()));
    for (auto* action : m_tab_layout_actions->actions())
        action->setChecked(action->data().toInt() == current_tab_layout);

    execute_context_menu(*m_window_context_menu, global_position);
}

void BrowserWindow::update_tabs_display()
{
    auto const& settings = Application::settings().tab_settings();

    // Each window's sidebar stays open or collapsed as the user left it there. The setting is the state a new window
    // starts in, and every window takes it again when the layout changes, since that can open the sidebar to show it.
    SidebarLayout layout { settings.vertical_tabs_enabled, settings.everything_in_sidebar, settings.vertical_tabs_position };
    if (m_sidebar_layout != layout) {
        m_sidebar_layout = layout;
        m_sidebar_expanded = settings.vertical_tabs_expanded;
        // The window's background follows the layout.
        update();
    }

    m_tabs_container->set_vertical_tabs_enabled(settings.vertical_tabs_enabled);
    m_tabs_container->set_vertical_tabs_expanded(m_sidebar_expanded);
    m_tabs_container->set_vertical_tabs_expand_on_hover(settings.vertical_tabs_expand_on_hover);
    m_tabs_container->set_vertical_tabs_position(settings.vertical_tabs_position);
    m_tabs_container->set_everything_in_sidebar(settings.everything_in_sidebar);
    m_tabs_container->tab_bar()->set_horizontal_tab_min_width_preset(settings.horizontal_tab_min_width_preset);
}

void BrowserWindow::toggle_sidebar()
{
    m_sidebar_expanded = !m_sidebar_expanded;
    m_tabs_container->set_vertical_tabs_expanded(m_sidebar_expanded);
    Application::the().update_vertical_tabs_action();

    auto tab_settings = Application::settings().tab_settings();
    tab_settings.vertical_tabs_expanded = m_sidebar_expanded;
    Application::settings().set_tab_settings(tab_settings);
}

void BrowserWindow::rebuild_bookmarks_menu()
{
    m_tabs_container->bookmarks_bar().rebuild();
}

void BrowserWindow::on_devtools_enabled()
{
    m_devtools_banner->set_port(*Application::the().devtools_port());
    m_devtools_banner->show();
}

void BrowserWindow::on_devtools_disabled()
{
    m_devtools_banner->hide();
}

Tab& BrowserWindow::new_tab_from_url(URL::URL const& url, Web::HTML::ActivateTab activate_tab, TabLocation location)
{
    auto& tab = create_new_tab(activate_tab, location);
    m_tabs_container->prepare_hidden_tab_for(tab, url);
    tab.navigate(url);
    return tab;
}

void BrowserWindow::open_new_tab(TabLocation location, bool allow_scripts_to_close)
{
    // NB: With the focus already in the selected tab's address field, its focus ring moves to the new tab's field as it
    //     is, rather than fading in again.
    auto focus_ring_transition = focus_is_in_location_edit_of(*this) ? Tab::FocusRingTransition::Immediate : Tab::FocusRingTransition::FadeIn;
    auto& tab = create_new_tab(Web::HTML::ActivateTab::Yes, location);
    if (allow_scripts_to_close)
        tab.view().allow_scripts_to_close();
    tab.navigate(Application::settings().new_tab_page_url());
    tab.set_url_is_hidden(true);
    tab.focus_location_editor(focus_ring_transition);
}

void BrowserWindow::duplicate_tab(Tab& source_tab, Web::HTML::ActivateTab activate_tab, Optional<i32> history_step)
{
    // A restored tab can still be waiting for its first view. Retry before reading its
    // history and copying its state, including the extension values kept for the retry.
    if (source_tab.is_loaded() && source_tab.view().view_id() == 0) {
        source_tab.view().reload();
        if (source_tab.view().view_id() == 0) {
            show_notice_dialog(this, "Duplicate Tab", "Could not duplicate the tab", "Try reloading the original tab first.");
            return;
        }
    }

    // A tab that hasn't loaded keeps its history in the session store.
    Optional<WebView::SessionHistorySnapshot> history;
    if (source_tab.is_loaded() && !source_tab.view().deferred_first_load().has_value())
        history = source_tab.view().session_history_snapshot();
    else if (auto session_tab_id = source_tab.session_tab_id(); session_tab_id.has_value())
        history = session().load_tab_history(*session_tab_id);
    auto fallback_url = source_tab.url();

    if (history.has_value() && history_step.has_value()) {
        // NB: The snapshot has no steps of frames. At one of them, the tab displays the last entry before it.
        auto step_of_tab = history->used_steps.last_matching([&](auto step) { return step <= *history_step; });
        if (!step_of_tab.has_value())
            return;
        history->current_used_step_index = history->used_steps.find_first_index(*step_of_tab).value();

        auto top_level_entry = history->entries.last_matching([&](auto const& entry) { return entry.step <= *history_step; });
        if (top_level_entry.has_value())
            fallback_url = WebView::display_url_for_session_history_entry(*top_level_entry);
    }

    auto batch = batch_reports_to_hub();
    InitialTabState state;
    if (auto source_id = source_tab.last_view_id(); !history_step.has_value() && source_id.has_value())
        state.duplicate = Hub::TabToDuplicate { *source_id, !source_tab.is_loaded() };
    cancel_window_close_preflight();
    // A retry only has the source view ID. If the source closes first, the new tab
    // would get its history without its session storage or extension values.
    bool copying_tab_state = state.duplicate.has_value();
    auto* tab = new Tab(this, {}, AK::move(state));
    if (copying_tab_state && !tab->view().view_id()) {
        delete tab;
        show_notice_dialog(this, "Duplicate Tab", "Could not duplicate the tab", "Try duplicating the tab again.");
        return;
    }
    auto& duplicate = insert_new_tab(*tab, activate_tab, TabLocation::after_tab(source_tab), {});
    m_tabs_container->prepare_hidden_tab_for(duplicate, fallback_url);
    if (!history.has_value() || duplicate.view().restore_session_history_from_snapshot(history.release_value()).is_error())
        duplicate.navigate(fallback_url);
}

void BrowserWindow::open_history_entry_in_new_tab(Tab& source_tab, int delta, Web::HTML::ActivateTab activate_tab)
{
    if (auto step = source_tab.view().history_step_at_delta(delta); step.has_value())
        duplicate_tab(source_tab, activate_tab, *step);
}

void BrowserWindow::restore_tabs(Vector<RestoredSessionTab> const& tabs, i64 active_tab_index)
{
    if (tabs.is_empty())
        return;

    // The first tab a strip gets becomes its current tab, so the active tab goes in first, at what's then index 0, and
    // every other tab goes in around it at its own index.
    auto active_index = static_cast<size_t>(clamp<i64>(active_tab_index, 0, static_cast<i64>(tabs.size()) - 1));
    create_restored_tab(tabs[active_index], 0, false);
    for (size_t i = 0; i < tabs.size(); ++i) {
        if (i != active_index)
            create_restored_tab(tabs[i], static_cast<int>(i), !tabs[i].pinned);
    }
}

SessionStore& BrowserWindow::session() const
{
    return Application::session_store(m_is_private);
}

Optional<WebView::HistoryEntry> BrowserWindow::history_entry_for_url(URL::URL const& url) const
{
    if (m_is_private == WebView::IsPrivate::Yes)
        return {};
    return Application::history_store().entry_for_url(url);
}

// A tab that hasn't loaded shows the favicon that browsing history has for its page, or else the one that the pages of
// its origin most likely share, as the user often opens pages of a site that they haven't visited yet.
QIcon BrowserWindow::favicon_for_unloaded_tab(URL::URL const& url, Optional<WebView::HistoryEntry> const& entry) const
{
    if (m_is_private == WebView::IsPrivate::Yes)
        return {};
    auto favicon_png = entry.has_value() ? entry->favicon_png : Optional<ByteBuffer> {};
    if (!favicon_png.has_value())
        favicon_png = Application::history_store().favicon_for_origin(url);
    if (!favicon_png.has_value())
        return {};
    return favicon_from_png(favicon_png->bytes(), TAB_ICON_SIZE);
}

Tab& BrowserWindow::create_restored_tab(RestoredSessionTab const& restored, int index, bool defer)
{
    if (defer) {
        // Until the tab loads, it shows what browsing history knows about its page.
        auto entry = history_entry_for_url(restored.url);
        DeferredTab deferred_tab {
            .session_tab_id = restored.tab_id,
            .url = restored.url,
            .title = entry.has_value() && entry->title.has_value() ? qstring_from_ak_string(*entry->title) : qstring_from_ak_string(restored.url.serialize()),
            .favicon = favicon_for_unloaded_tab(restored.url, entry),
            .history = {},
            .discarded_tab_state_id = {},
            .first_load = {},
        };
        auto* tab = new Tab(this, AK::move(deferred_tab));
        tab->set_pinned(restored.pinned);
        m_tabs_container->insert_tab(index, tab, tab->title());
        initialize_tab(tab);
        tab_title_changed(m_tabs_container->index_of(tab), tab->title());
        return *tab;
    }

    auto* tab = new Tab(this);
    // The tab already has a row, so initialize_tab() doesn't register a new one.
    tab->set_session_tab_id(restored.tab_id);
    tab->set_pinned(restored.pinned);

    if (!m_current_tab)
        set_current_tab(tab);
    m_tabs_container->insert_tab(index, tab, "New Tab");
    initialize_tab(tab);
    m_tabs_container->prepare_hidden_tab_for(*tab, restored.url);

    auto history = session().load_tab_history(restored.tab_id);
    if (!history.has_value() || tab->view().restore_session_history_from_snapshot(history.release_value()).is_error())
        tab->navigate(restored.url);
    return *tab;
}

Tab& BrowserWindow::create_new_tab(Web::HTML::ActivateTab activate_tab, TabLocation location, u64 hub_view_id)
{
    cancel_window_close_preflight();
    return insert_new_tab(*new Tab(this, hub_view_id), activate_tab, location, {});
}

FullscreenMode& BrowserWindow::fullscreen_mode()
{
    return *m_fullscreen_mode;
}

// NB: Only the current tab can have the pointer locked, as the others have no focus.
Optional<QString> BrowserWindow::pointer_lock_host() const
{
    if (!m_current_tab)
        return {};
    return m_current_tab->view().pointer_lock_host();
}

void BrowserWindow::did_change_pointer_lock(Tab& tab)
{
    if (&tab == m_current_tab)
        update_pointer_lock_toast();
}

// NB: The user is told which site has control of the pointer, and how to take it back, as the cursor disappears.
void BrowserWindow::update_pointer_lock_toast()
{
    auto host = pointer_lock_host();
    // NB: A locked pointer has no cursor to click the toast with, so its wheel turns go to the page under the toast.
    m_toast->setAttribute(Qt::WA_TransparentForMouseEvents, host.has_value());
    if (fullscreen_mode().is_api_fullscreen()) {
        fullscreen_mode().update_toast_notice();
        if (host.has_value())
            m_toast->animate_show();
        return;
    }
    if (host.has_value()) {
        m_toast->set_notice(*host, ExclusiveAccessToast::Notice::PointerLock);
        m_toast->animate_show(&m_current_tab->view());
    } else if (m_toast->notice() == ExclusiveAccessToast::Notice::PointerLock) {
        m_toast->hide();
    }
}

bool BrowserWindow::uses_client_side_decorations()
{
    return !use_native_macos_window_controls() && Application::settings().config_variable_as_bool(WebView::ConfigVariableID::UseClientSideWindowDecorations);
}

bool BrowserWindow::has_chrome_in_titlebar()
{
    return use_native_macos_window_controls() || uses_client_side_decorations();
}

Optional<u64> BrowserWindow::restore_closed_session_for_extension(RecentlyClosedSessionUnit const& closed, Function<void(Optional<SessionWindowGeometry> const&)> const& present)
{
    if (!m_session_window_id.has_value() || m_closing_for_hub || static_cast<size_t>(tab_count()) + closed.tab_count > WebView::WindowReport::max_view_count)
        return {};

    // Leave the entire entry available for a retry if even one of its views can't be created.
    Vector<NonnullOwnPtr<Tab>> prepared;
    prepared.ensure_capacity(closed.tab_count);
    for (size_t i = 0; i < closed.tab_count; ++i) {
        auto tab = make<Tab>(this, Optional<u64> {}, InitialTabState { .wait_for_window_report = true });
        if (!tab->view().view_id())
            return {};
        prepared.unchecked_append(AK::move(tab));
    }

    SessionStore::WindowRestore restore { *m_session_window_id, closed.tab_count };
    if (!closed.was_window) {
        auto index = tab_count();
        if (closed.source_window_id == m_session_window_id && closed.source_tab_index.has_value())
            index = static_cast<int>(clamp(*closed.source_tab_index, 0, static_cast<i64>(index)));
        restore.insertion_index = constrain_insertion_index(index, closed.pinned);
    }
    auto result = session().take_closed_unit(closed.id, restore);
    if (result.is_error() || !result.value().has_value())
        return {};

    auto& unit = *result.value();
    cancel_window_close_preflight();
    // The empty window report gives the Hub the key for the window's saved values.
    // Send the next report only when the whole set of tabs is in place.
    present(unit.geometry);
    if (unit.extension_values)
        restore_extension_values(*unit.extension_values);
    auto batch = batch_reports_to_hub();
    auto* active_tab = prepared[unit.active_tab_index].ptr();
    for (size_t i = 0; i < unit.tabs.size(); ++i) {
        auto& saved = unit.tabs[i];
        auto& tab = *prepared[i].leak_ptr();
        tab.set_session_tab_id(*saved.tab_id);
        tab.set_pinned(saved.pinned);
        if (saved.extension_values)
            saved.extension_values->restore(tab.view().view_id());
        auto location = restore.insertion_index.has_value() ? TabLocation::at_index(static_cast<int>(*restore.insertion_index)) : TabLocation::end();
        insert_new_tab(tab, Web::HTML::ActivateTab::No, location, {});
        m_tabs_container->prepare_hidden_tab_for(tab, saved.active_url);
        if (!saved.history.has_value() || tab.view().restore_session_history_from_snapshot(saved.history.release_value()).is_error())
            tab.navigate(saved.active_url);
    }
    activate_tab(tab_index(active_tab));
    return active_tab->view().view_id();
}

Tab& BrowserWindow::create_new_tab(Web::HTML::ActivateTab activate_tab, TabLocation location, InitialTabState state, Optional<SessionStore::ReopenedTab> reopened)
{
    cancel_window_close_preflight();
    return insert_new_tab(*new Tab(this, {}, AK::move(state)), activate_tab, location, AK::move(reopened));
}

Tab& BrowserWindow::create_deferred_tab(Variant<URL::URL, Web::HTML::PreparedNavigationDescriptor> first_load, TabLocation location)
{
    // NB: The first tab of a window becomes its current tab, which loads at once.
    if (!m_current_tab) {
        auto& tab = create_new_tab(Web::HTML::ActivateTab::Yes, location);
        first_load.visit(
            [&](URL::URL const& url) { tab.navigate(url); },
            [&](Web::HTML::PreparedNavigationDescriptor& navigation) { tab.view().load(AK::move(navigation)); });
        return tab;
    }

    cancel_window_close_preflight();

    auto url = first_load.visit(
        [](URL::URL const& url) { return url; },
        [](Web::HTML::PreparedNavigationDescriptor const& navigation) { return navigation.url; });

    // Until the tab loads, it shows what browsing history knows about its page.
    auto entry = history_entry_for_url(url);
    DeferredTab deferred_tab {
        .session_tab_id = {},
        .url = url,
        .title = entry.has_value() && entry->title.has_value() ? qstring_from_ak_string(*entry->title) : qstring_from_ak_string(url.serialize()),
        .favicon = favicon_for_unloaded_tab(url, entry),
        .history = {},
        .discarded_tab_state_id = {},
        .first_load = AK::move(first_load),
    };
    auto& tab = insert_new_tab(*new Tab(this, AK::move(deferred_tab)), Web::HTML::ActivateTab::No, location, {});
    tab_title_changed(m_tabs_container->index_of(&tab), tab.title());
    tab_favicon_changed(m_tabs_container->index_of(&tab), tab.favicon());
    return tab;
}

Tab& BrowserWindow::insert_new_tab(Tab& new_tab, Web::HTML::ActivateTab activate_tab, TabLocation location, Optional<SessionStore::ReopenedTab> reopened)
{
    auto batch = batch_reports_to_hub();
    auto* tab = &new_tab;

    // NB: Any other location only says where the tab goes. Closing the tab returns to the one the user was on.
    auto* opener = location.kind() == TabLocation::Kind::AfterOpener && location.tab() ? location.tab() : m_current_tab;
    if (activate_tab == Web::HTML::ActivateTab::Yes || location.kind() == TabLocation::Kind::AfterOpener)
        tab->set_opener(opener);

    if (m_current_tab == nullptr) {
        set_current_tab(tab);
    }

    auto insertion_index = m_tabs_container->count();
    switch (location.kind()) {
    case TabLocation::Kind::End:
        break;
    case TabLocation::Kind::AfterOpener:
        insertion_index = constrain_insertion_index(tab_index(opener) + 1, false);
        // Tabs opened in the background line up after their opener in the order they were opened.
        if (activate_tab == Web::HTML::ActivateTab::No && opener) {
            auto background_tab_batch = opener->batch_for_opened_tabs();
            tab->set_background_tab_batch(background_tab_batch);
            while (insertion_index < tab_count() && tab_at(insertion_index)->background_tab_batch() == background_tab_batch)
                ++insertion_index;
        }
        break;
    case TabLocation::Kind::AfterTab:
        if (auto* source_tab = location.tab(); source_tab) {
            if (auto source_tab_index = tab_index(source_tab); source_tab_index != -1)
                insertion_index = source_tab_index + 1;
        }
        break;
    case TabLocation::Kind::AtIndex:
        insertion_index = location.index();
        break;
    }
    // A restored tab can already be pinned.
    m_tabs_container->insert_tab(constrain_insertion_index(insertion_index, tab->is_pinned()), tab, "New Tab");

    if (activate_tab == Web::HTML::ActivateTab::Yes)
        m_tabs_container->set_current_tab(tab);

    initialize_tab(tab, AK::move(reopened));

    return *tab;
}

void BrowserWindow::initialize_tab(Tab* tab, Optional<SessionStore::ReopenedTab> reopened)
{
    // NB: A tab that had no view, such as a discarded one, has one once it loads.
    QObject::connect(tab, &Tab::loaded, this, [this] {
        report_window_to_hub();
    });

    if (m_session_window_id.has_value() && !tab->session_tab_id().has_value()) {
        auto insertion_index = tab_index(tab);
        SessionStore::TabOpened opened {
            .window_id = m_session_window_id,
            // NB: A tab that hasn't loaded reports no history, so the session store knows its page only from here.
            .initial_url = reopened.has_value() ? reopened->active_url : (tab->is_loaded() && !tab->view().deferred_first_load().has_value() ? URL::URL {} : tab->url()),
            .insertion_index = insertion_index >= 0 ? Optional<i64> { insertion_index } : Optional<i64> {},
            .is_active = m_current_tab == tab ? SessionStore::IsActive::Yes : SessionStore::IsActive::No,
        };
        auto session_tab_id = session().tab_opened(AK::move(opened), AK::move(reopened));
        if (session_tab_id.is_error())
            dbgln("Unable to register the new tab with the session store: {}", session_tab_id.error());
        else
            tab->set_session_tab_id(session_tab_id.value());
    }

    QObject::connect(tab, &Tab::title_changed, this, &BrowserWindow::tab_title_changed);
    QObject::connect(tab, &Tab::favicon_changed, this, &BrowserWindow::tab_favicon_changed);
    QObject::connect(tab, &Tab::audio_state_changed, this, &BrowserWindow::tab_audio_state_changed);
    QObject::connect(tab, &Tab::capture_in_use_changed, this, [this] {
        m_tabs_container->tab_bar()->update_capture_indicators();
    });
    QObject::connect(tab, &Tab::loading_changed, this, [this] {
        m_tabs_container->tab_bar()->update_loading_ring_animation();
    });

    if (tab->is_loaded())
        initialize_tab_view(tab);
    else
        QObject::connect(tab, &Tab::loaded, this, [this, tab] { initialize_tab_view(tab); }, Qt::SingleShotConnection);

    initialize_tab_buttons(tab);
}

void BrowserWindow::initialize_tab_view(Tab* tab)
{
    QObject::connect(&tab->view(), &WebContentView::view_opened_on_retry, this, [this] {
        report_window_to_hub();
    });

    QObject::connect(&tab->view(), &WebContentView::urls_dropped, this, [this, tab](auto& dropped_urls) {
        Vector<URL::URL> urls;
        for (auto const& dropped_url : dropped_urls) {
            if (auto url = ak_url_from_qurl(dropped_url); url.has_value())
                urls.append(url.release_value());
        }
        if (urls.is_empty())
            return;

        tab->view().load_from_user_input(urls[0]);

        for (size_t i = 1; i < urls.size(); ++i) {
            auto const& url = urls[i];
            if (WebView::is_url_handled_internally(url))
                new_tab_from_url(url, Web::HTML::ActivateTab::No, TabLocation::end());
            else
                tab->view().open_url_in_new_tab(url, Web::HTML::ActivateTab::No);
        }
    });

    tab->view().on_open_new_view = [this, tab](auto activate_tab, Web::HTML::WebViewHints hints, u64 hub_view_id) {
        if (hints.popup) {
            [[maybe_unused]] auto was_fullscreen = isFullScreen();
            fullscreen_mode().exit(FullscreenMode::ExitInitiatedBy::UI, tab);
            [[maybe_unused]] auto& popup_window = open_popup_window(hints, m_is_private, hub_view_id, *screen());
#if defined(AK_OS_MACOS)
            if (was_fullscreen && !isFullScreen())
                raise_window_after_fullscreen_exit(popup_window, *this);
#endif
        } else {
            create_new_tab(activate_tab, TabLocation::after_opener(tab), hub_view_id);
        }
    };
}

BrowserWindow& BrowserWindow::open_popup_window(Web::HTML::WebViewHints const& hints, WebView::IsPrivate is_private, u64 hub_view_id, QScreen const& opener_screen)
{
    auto cascaded_configuration = Application::the().configuration_for_new_window();
    WindowConfiguration configuration {
        .x = hints.screen_x.has_value() ? hints.screen_x : cascaded_configuration.x,
        .y = hints.screen_y.has_value() ? hints.screen_y : cascaded_configuration.y,
    };
    return Application::the().new_window({}, configuration, IsPopupWindow::Yes, is_private, hub_view_id, ShowWindow::Yes, {}, [&](BrowserWindow& window) {
        window.place_popup_window(hints, opener_screen);
    });
}

void BrowserWindow::uninitialize_tab(Tab* tab)
{
    QObject::disconnect(tab, nullptr, this, nullptr);
    if (tab->is_loaded())
        QObject::disconnect(&tab->view(), nullptr, this, nullptr);
}

void BrowserWindow::adopt_tab(Tab& tab, int index, Web::HTML::ActivateTab activate_tab)
{
    auto batch = batch_reports_to_hub();
    cancel_window_close_preflight();

    // A tab keeps its pin in its new window, inside that window's matching group.
    index = constrain_insertion_index(index, tab.is_pinned());

    tab.set_window(*this);
    m_tabs_container->insert_tab(index, &tab, "New Tab");
    if (tab.is_loaded())
        tab.view().finish_window_move();
    if (!m_session_window_id.has_value())
        register_window_with_session_store();
    auto moved_tab_id = tab.session_tab_id();
    initialize_tab(&tab);
    tab_title_changed(index, tab.title());

    if (moved_tab_id.has_value()) {
        if (m_session_window_id.has_value()) {
            SessionStore::TabMoved moved {
                .tab_id = *moved_tab_id,
                .new_window_id = *m_session_window_id,
                .ordinal = index,
            };
            session().tab_moved(AK::move(moved));
            sync_session_tab_order();
        } else {
            // The source window's reported order no longer includes this tab; it must leave
            // tracking rather than stay mapped there.
            session().tab_detached(*moved_tab_id);
            tab.clear_session_tab_id();
        }
    }

    if (tab.is_loaded()) {
        tab.view().set_device_pixel_ratio(m_screen_observer->device_pixel_ratio());
        tab.view().set_display_metadata(m_screen_observer->display_id(), m_screen_observer->refresh_rate(), m_screen_observer->high_dynamic_range_headroom());
    }

    if (activate_tab == Web::HTML::ActivateTab::Yes || !m_current_tab)
        m_tabs_container->set_current_tab(&tab);
}

void BrowserWindow::move_tab_to_window(int index, BrowserWindow& target_window, int target_index, Web::HTML::ActivateTab activate_tab)
{
    if (index < 0 || index >= m_tabs_container->count())
        return;

    if (&target_window == this) {
        if (target_index > index)
            --target_index;
        target_index = clamp(target_index, 0, m_tabs_container->count() - 1);
        move_tab(index, target_index);
        return;
    }

    if (is_private() != target_window.is_private())
        return;

    cancel_window_close_preflight();

    auto* tab = m_tabs_container->tab(index);
    uninitialize_tab(tab);
    {
        auto batch = batch_reports_to_hub();
        m_tabs_container->take_tab(index);
        if (m_current_tab == tab)
            set_current_tab(m_tabs_container->count() > 0 ? m_tabs_container->tab(m_tabs_container->current_index()) : nullptr);
    }

    target_window.adopt_tab(*tab, target_index, activate_tab);
    sync_session_tab_order();

    if (m_tabs_container->count() == 0)
        close();
}

BrowserWindow& BrowserWindow::detach_tab_to_new_window(int index, QPoint global_position, DetachedWindowFollowsPointer follows_pointer)
{
    VERIFY(index >= 0 && index < m_tabs_container->count());

    // NB: A window that follows the pointer can't be maximized, so it takes the size this window has when restored.
    auto size = follows_pointer == DetachedWindowFollowsPointer::Yes && isMaximized() ? normalGeometry().size() : this->size();
    WindowConfiguration configuration {
        .x = Web::DevicePixels { global_position.x() - 160 },
        .y = Web::DevicePixels { global_position.y() - 18 },
        .width = Web::DevicePixels { size.width() },
        .height = Web::DevicePixels { size.height() },
        .maximized = follows_pointer == DetachedWindowFollowsPointer::No && isMaximized(),
    };

    auto& window = Application::the().new_window({}, configuration, IsPopupWindow::No, m_is_private, {}, ShowWindow::No);
    move_tab_to_window(index, window, 0);

    if (configuration.maximized == true)
        window.showMaximized();
    else
        window.show();

    window.activateWindow();
    window.raise();
    return window;
}

void BrowserWindow::set_failed_download_count(size_t count)
{
    // Failed downloads that are cleared or retried are no longer looked at.
    m_failed_download_count = count;
    m_acknowledged_failed_download_count = min(m_acknowledged_failed_download_count, count);
}

void BrowserWindow::acknowledge_failed_downloads()
{
    m_acknowledged_failed_download_count = m_failed_download_count;
    toolbar().update_downloads_button();
}

void BrowserWindow::set_current_tab(Tab* tab)
{
    if (tab == m_current_tab)
        return;

    // NB: The Hub hears of a tab that loads as it is selected only once it is the current one.
    auto batch = batch_reports_to_hub();

    // A tab that waits to load, such as a restored tab, loads once it's selected.
    if (tab) {
        tab->ensure_loaded();
        Application::background_tab_loader().did_select_tab(*tab);
    }

    // What a tab's toolbar showed belongs to that tab, so it goes away with it however another tab is selected.
    if (m_current_tab) {
        m_current_tab->close_popovers();
        m_current_tab->view().set_system_visibility_state(Web::HTML::VisibilityState::Hidden);
        m_current_tab->view().set_current_tab_of_window(false);
        // Once the user moves on to an unrelated tab, closing this one no longer goes back to its opener.
        if (tab && !m_is_selecting_tab_for_close_check)
            m_current_tab->forget_opener_if_unrelated_to(*tab);
    }

    m_current_tab = tab;
    if (tab && !m_is_selecting_tab_for_close_check)
        tab->start_batch_for_opened_tabs();
    m_tabs_container->show_page_of(tab);
    update_extension_side_panel_header();

    if (m_current_tab) {
        m_current_tab->clear_attention();
        m_current_tab->view().set_system_visibility_state(Web::HTML::VisibilityState::Visible);
        m_current_tab->view().set_current_tab_of_window(true);

        if (auto session_tab_id = m_current_tab->session_tab_id(); session_tab_id.has_value())
            session().active_tab_changed(*session_tab_id);
    }

    update_pointer_lock_toast();
    reposition_page_cards();
    Application::the().report_active_view();
    report_window_to_hub();
}

// Selects a tab on behalf of a close check, which doesn't count as the user moving on from the current one.
void BrowserWindow::select_tab_for_close_check(Tab& tab)
{
    TemporaryChange selecting { m_is_selecting_tab_for_close_check, true };
    m_tabs_container->set_current_tab(&tab);
}

void BrowserWindow::show_page_card(PageCardSlot slot, QString const& title, QString const& text, Vector<PageCard::Button> buttons)
{
    auto& card = m_page_cards[to_underlying(slot)];
    if (card)
        card->deleteLater();
    card = new PageCard(*m_tabs_container, title, text, AK::move(buttons));
    QObject::connect(card, &QObject::destroyed, this, [this] {
        QTimer::singleShot(0, this, [this] { reposition_page_cards(); });
    });
    if (m_page_cards_view)
        m_page_cards_view->add_floating_surface(*card, WebContentView::FloatingSurfaceStay::UntilDismissed);
    card->show();
    // The shadow of a card follows where the card moves while it is shown, so the card only moves once it is.
    reposition_page_cards();
}

// The cards stack from the top of the page down, in the order of their slots.
void BrowserWindow::reposition_page_cards()
{
    static constexpr int CARD_SPACING = 10;

    // The cards float over the page of the current tab alone.
    auto* view = m_current_tab ? &m_current_tab->view() : nullptr;
    if (m_page_cards_view != view) {
        // NB: The toast floats over the page of the current tab too, so that the page surface steps aside for it.
        if (m_page_cards_view)
            m_page_cards_view->remove_floating_surface(*m_toast);
        if (view)
            view->add_floating_surface(*m_toast);
        for (auto& card : m_page_cards) {
            if (card && m_page_cards_view)
                m_page_cards_view->remove_floating_surface(*card);
            if (card && view)
                view->add_floating_surface(*card, WebContentView::FloatingSurfaceStay::UntilDismissed);
        }
        m_page_cards_view = view;
    }

    int top_offset = 0;
    for (auto& card : m_page_cards) {
        if (!card || !view)
            continue;
        card->reposition(*view, top_offset);
        top_offset += card->height() + CARD_SPACING;
    }
}

void BrowserWindow::activate_tab(int index)
{
    m_tabs_container->set_current_index(index);
}

Tab* BrowserWindow::activate_tab_with_url(URL::URL const& url, URL::ExcludeFragment exclude_fragment)
{
    for (int index = 0; index < m_tabs_container->count(); ++index) {
        auto* tab = m_tabs_container->tab(index);
        if (tab && tab->url().equals(url, exclude_fragment)) {
            m_tabs_container->set_current_index(index);
            return tab;
        }
    }
    return nullptr;
}

bool BrowserWindow::definitely_close_tab(int index)
{
    return close_tab(index, SessionStore::KeepForReopening::Yes);
}

bool BrowserWindow::close_tab_for_extension(int index)
{
    return close_tab(index, SessionStore::KeepForReopening::Yes, CloseForExtension::Yes);
}

void BrowserWindow::close_tab_without_keeping_it(int index)
{
    (void)close_tab(index, SessionStore::KeepForReopening::No);
}

static RefPtr<SavedSessionValues> keep_session_values(u64 source, bool is_window)
{
    auto* hub = HubConnection::the_if_connected();
    if (!hub || !has_loaded_extensions())
        return nullptr;
    hub->async_extension_keep_session_values(source, is_window);
    return adopt_ref(*new SavedSessionValues(source, [source, is_window](Optional<u64> destination) {
        if (auto* connection = HubConnection::the_if_connected())
            connection->async_extension_release_session_values(source, is_window, destination);
    }));
}

static RefPtr<SavedSessionValues> keep_tab_values(Tab& tab)
{
    // A discarded tab or a tab waiting for a retry still has its saved values.
    if (!tab.is_loaded() || tab.view().view_id() == 0)
        return tab.deferred_extension_values();
    return keep_session_values(tab.view().view_id(), false);
}

void BrowserWindow::restore_extension_values(SavedSessionValues& values)
{
    // Give the Hub the window's key before the first tab makes the window visible to extensions.
    report_window_to_hub();
    values.restore(hub_window_key());
}

static Tab* tab_to_select_when_closing(BrowserWindow& window, int index)
{
    auto* tab = window.tab_at(index);
    // A review goes back to the page it reports, whatever else was opened from it or chosen by an extension.
    if (tab->is_in_report_review() && window.tab_index(tab->opener()) >= 0)
        return tab->opener();

    // An extension's choice takes precedence as long as the tab is still in this window.
    if (auto successor = tab->view().tab_successor(); successor.has_value()) {
        for (int i = 0; i < window.tab_count(); ++i) {
            if (auto* next = window.tab_at(i); next && next->last_view_id() == successor)
                return next;
        }
    }

    // Keep reading links in order, those opened from this tab first, then go back to the tab they were opened from.
    if (index + 1 < window.tab_count()) {
        auto* next = window.tab_at(index + 1);
        if (auto batch = next->background_tab_batch(); batch.has_value()) {
            auto is_next_in_batch = batch == tab->background_tab_batch() && next->opener() == tab->opener();
            if (next->opener() == tab || is_next_in_batch)
                return next;
        }
    }
    return tab->opener();
}

bool BrowserWindow::close_tab(int index, SessionStore::KeepForReopening keep_for_reopening, CloseForExtension for_extension)
{
    // The window's download prompt runs an event loop. Removing its last tab here
    // would leave an empty window if the user cancels the close.
    if (m_tabs_container->count() == 1 && is_deciding_on_downloads())
        return false;

    cancel_window_close_preflight();

    Function<void()> stop_downloads;
    if (m_tabs_container->count() == 1) {
        QPointer weak_this { this };
        QPointer<Tab> tab_to_close = m_tabs_container->tab(index);
        stop_downloads = prepare_to_stop_downloads_on_close();
        if (!stop_downloads || !weak_this || !tab_to_close)
            return false;

        index = tab_index(tab_to_close);
        if (index < 0)
            return false;
    }

    auto* tab = m_tabs_container->tab(index);
    if (for_extension == CloseForExtension::Yes && (!tab->is_loaded() || tab->has_pending_close_request() || !tab->view().confirm_extension_close()))
        return false;
    if (stop_downloads && m_tabs_container->count() == 1)
        stop_downloads();
    // Save extension values before reporting the removal of the view to the Hub.
    RefPtr<SavedSessionValues> extension_values;
    if (keep_for_reopening == SessionStore::KeepForReopening::Yes && tab->session_tab_id().has_value())
        extension_values = keep_tab_values(*tab);
    {
        auto batch = batch_reports_to_hub();
        // NB: Selecting another tab can make this one forget its opener.
        auto* opener = tab->opener();
        if (tab == m_current_tab) {
            if (auto* next = tab_to_select_when_closing(*this, index))
                m_tabs_container->set_current_tab(next);
        }
        m_tabs_container->remove_tab(index);
        // The links opened from this tab take its place among those it was opened with.
        for (int i = 0; i < tab_count(); ++i) {
            if (auto* link = tab_at(i); link->opener() == tab && link->background_tab_batch().has_value()) {
                link->set_opener(opener);
                if (tab->background_tab_batch().has_value())
                    link->set_background_tab_batch(tab->background_tab_batch());
            }
        }
    }
    tab->close_devtools_window();
    if (auto session_tab_id = tab->session_tab_id(); session_tab_id.has_value()) {
        SessionStore::TabClosed closed {
            .tab_id = *session_tab_id,
            .closed_at = UnixDateTime::now(),
            .keep_for_reopening = keep_for_reopening,
            .extension_values = AK::move(extension_values),
        };
        if (auto result = session().tab_closed(AK::move(closed)); result.is_error())
            dbgln("Unable to record the closed tab in the session store: {}", result.error());
        // NB: The view may still report its history until it's deleted, and reopening the tab reuses its id.
        tab->clear_session_tab_id();
    }
    Application::the().update_reopen_recently_closed_actions();
    if (auto* hub = HubConnection::the_if_connected(); hub && is_private() == WebView::IsPrivate::No)
        hub->async_closed_sessions_changed();
    tab->deleteLater();

    if (m_tabs_container->count() == 0) {
        // We already asked about downloads before removing the last tab.
        close_after_checks();
    }

    return true;
}

// A discarded tab stands in the tab strip as one that a restored session hasn't loaded yet, which it is replaced with.
// Closing the tab's view closes its pages, and so lets the processes that hosted them exit if they host nothing else.
void BrowserWindow::discard_tab(Tab& tab, u64 generation)
{
    // NB: The Hub decides which tabs to discard. The user may have selected or pinned the tab while the request was on
    //     its way, or its window may have stopped keeping its history, which the Hub learns of soon after. A tab that
    //     reviews a report would lose the report, which only its page holds, and one with an unfinished edit of its
    //     address would lose the edit.
    auto index = tab_index(&tab);
    if (index < 0 || &tab == m_current_tab || !tab.may_be_discarded()) {
        tab.view().decline_discard(generation);
        return;
    }

    // NB: The Hub has the final say, as the tab may have started to do something the user would miss since it asked.
    auto discarded_tab_state_id = tab.view().keep_state_for_discarding(generation);
    if (!discarded_tab_state_id.has_value())
        return;

    auto history = tab.view().session_history_snapshot();
    if (!history.has_value()) {
        WebContentView::forget_state_of_discarded_tab(*discarded_tab_state_id);
        tab.view().decline_discard(generation);
        return;
    }

    DeferredTab deferred_tab {
        .session_tab_id = *tab.session_tab_id(),
        .url = tab.url(),
        .title = tab.page_title(),
        .favicon = tab.favicon(),
        .history = history.release_value(),
        .discarded_tab_state_id = discarded_tab_state_id,
        .allow_scripts_to_close = tab.view().allows_scripts_to_close(),
        .first_load = {},
        .extension_values = keep_tab_values(tab),
    };
    auto* discarded_tab = new Tab(this, AK::move(deferred_tab));
    discarded_tab->set_needs_attention(tab.needs_attention());
    discarded_tab->set_opener(tab.opener());
    discarded_tab->set_background_tab_batch(tab.background_tab_batch());
    // NB: A tab opened from this one may be in another window.
    for (auto* widget : QApplication::topLevelWidgets()) {
        auto* window = as_if<BrowserWindow>(widget);
        if (!window)
            continue;
        for (int i = 0; i < window->tab_count(); ++i)
            window->tab_at(i)->did_replace_tab(tab, *discarded_tab);
    }

    uninitialize_tab(&tab);
    {
        auto batch = batch_reports_to_hub();
        m_tabs_container->replace_tab(index, discarded_tab);
        report_window_to_hub();
    }
    initialize_tab(discarded_tab);
    tab_title_changed(index, discarded_tab->title());
    tab_favicon_changed(index, discarded_tab->favicon());
    tab.deleteLater();
}

// The current tab is unloaded once another tab is selected, which must not be one the process also hosts, as the tab
// would keep the process.
// NB: An unloaded tab is never selected for this, as nothing tells which process it would load into.
static Optional<int> tab_to_select_when_unloading(BrowserWindow& window, int index, Vector<u64> const& other_view_ids)
{
    auto is_hosted_elsewhere = [&](int candidate) {
        auto* tab = window.tab_at(candidate);
        return tab->is_loaded() && !other_view_ids.contains_slow(tab->view().view_id());
    };
    for (int distance = 1; distance < window.tab_count(); ++distance) {
        if (index + distance < window.tab_count() && is_hosted_elsewhere(index + distance))
            return index + distance;
        if (index - distance >= 0 && is_hosted_elsewhere(index - distance))
            return index - distance;
    }
    return {};
}

// A tab the process also hosts may be in any window, and is unloaded along with the tab the user picked.
static bool other_tab_may_be_unloaded(u64 view_id)
{
    auto* view = RemoteView::find(view_id);
    if (!view)
        return false;
    for (auto* widget : QApplication::topLevelWidgets()) {
        auto* window = as_if<BrowserWindow>(widget);
        if (!window)
            continue;
        if (auto* tab = window->tab_for_view(*view))
            return tab != window->current_tab() && tab->may_be_discarded();
    }
    return false;
}

Optional<Vector<u64>> BrowserWindow::other_tabs_to_unload_with(Tab& tab)
{
    auto index = tab_index(&tab);
    if (index < 0 || !tab.may_be_discarded())
        return {};
    auto other_view_ids = tab.view().other_tabs_to_unload_with();
    if (!other_view_ids.has_value())
        return {};
    // NB: The Hub doesn't know which tabs the UI keeps, so a peer that declines its discard would keep the process.
    for (auto view_id : *other_view_ids) {
        if (!other_tab_may_be_unloaded(view_id))
            return {};
    }
    if (&tab == m_current_tab && !tab_to_select_when_unloading(*this, index, *other_view_ids).has_value())
        return {};
    return other_view_ids;
}

// The user may unload a tab, and the other tabs of its process with it, to let the process exit. The Hub then discards
// them like the tabs it discards itself.
void BrowserWindow::unload_tab(Tab& tab)
{
    auto other_view_ids = other_tabs_to_unload_with(tab);
    if (!other_view_ids.has_value())
        return;
    if (&tab == m_current_tab)
        activate_tab(*tab_to_select_when_unloading(*this, tab_index(&tab), *other_view_ids));
    tab.view().unload_by_user();
}

void BrowserWindow::move_tab(int old_index, int new_index)
{
    auto* tab = m_tabs_container->tab(old_index);
    if (!tab)
        return;

    auto pinned_count = pinned_tab_count();
    if (tab->is_pinned())
        new_index = clamp(new_index, 0, pinned_count - 1);
    else
        new_index = clamp(new_index, pinned_count, m_tabs_container->count() - 1);
    if (new_index != old_index)
        m_tabs_container->tab_bar()->moveTab(old_index, new_index);
}

int BrowserWindow::pinned_tab_count() const
{
    return m_tabs_container->tab_bar()->pinned_tab_count();
}

int BrowserWindow::constrain_insertion_index(int index, bool pinned) const
{
    auto pinned_count = pinned_tab_count();
    if (pinned)
        return clamp(index, 0, pinned_count);
    return clamp(index, pinned_count, m_tabs_container->count());
}

void BrowserWindow::pin_tab(Tab& tab, Optional<int> pinned_index)
{
    auto index = tab_index(&tab);
    if (index < 0 || tab.is_pinned() || !tab.can_be_pinned())
        return;

    auto pinned_count = pinned_tab_count();
    auto destination = clamp(pinned_index.value_or(pinned_count), 0, pinned_count);
    tab.set_pinned(true);
    if (index != destination)
        m_tabs_container->tab_bar()->moveTab(index, destination);
    pinned_state_changed(tab);
}

void BrowserWindow::unpin_tab(Tab& tab)
{
    auto index = tab_index(&tab);
    if (index < 0 || !tab.is_pinned())
        return;

    auto destination = pinned_tab_count() - 1;
    tab.set_pinned(false);
    if (index != destination)
        m_tabs_container->tab_bar()->moveTab(index, destination);
    pinned_state_changed(tab);
}

void BrowserWindow::pinned_state_changed(Tab& tab)
{
    // A move already reported the new order, through the tab bar's tabMoved signal.
    if (auto session_tab_id = tab.session_tab_id(); session_tab_id.has_value()) {
        if (auto result = session().tab_pinned_changed(*session_tab_id, tab.is_pinned()); result.is_error())
            dbgln("Unable to record the tab's pin in the session store: {}", result.error());
    }
    update_tab_close_button(tab);
    m_tabs_container->update_tab_layout();
}

void BrowserWindow::activate_first_unpinned_tab()
{
    if (auto first_unpinned = pinned_tab_count(); first_unpinned < m_tabs_container->count())
        activate_tab(first_unpinned);
}

void BrowserWindow::register_window_with_session_store()
{
    if (auto session_window_id = session().window_opened(); session_window_id.is_error())
        dbgln("Unable to register the new window with the session store: {}", session_window_id.error());
    else
        m_session_window_id = session_window_id.value();
}

void BrowserWindow::sync_session_tab_order()
{
    if (!m_session_window_id.has_value())
        return;

    Vector<SessionTabId> tab_order;
    tab_order.ensure_capacity(m_tabs_container->count());
    for (int i = 0; i < m_tabs_container->count(); ++i) {
        if (auto session_tab_id = m_tabs_container->tab(i)->session_tab_id(); session_tab_id.has_value())
            tab_order.append(*session_tab_id);
    }

    SessionStore::TabOrderChanged changed {
        .window_id = *m_session_window_id,
        .ordered_tabs = AK::move(tab_order),
    };
    session().tab_order_changed(AK::move(changed));
}

void BrowserWindow::report_window_to_hub(Optional<u64> moved_view_id)
{
    // NB: A window that closes says nothing after that. The Hub tells of a private window only to the extensions that run
    //     in private windows.
    if (m_reported_closing_to_hub || !m_tabs_container)
        return;
    // NB: A window that is not shown yet has no bounds of its own yet, so it is reported first as it shows.
    if (!isVisible() && !m_closing_for_hub)
        return;
    if (m_hub_report_batch_depth > 0 && !m_closing_for_hub) {
        m_hub_report_is_held_back = true;
        if (moved_view_id.has_value())
            m_held_back_moved_view_id = moved_view_id;
        return;
    }
    auto* hub = HubConnection::the_if_connected();
    if (!hub)
        return;
    auto report = report_without_tabs();
    report.is_popup = m_is_popup_window == IsPopupWindow::Yes;
    report.is_closing = m_closing_for_hub;
    report.is_private = m_is_private == WebView::IsPrivate::Yes;
    // NB: The Hub keeps no more tabs of a window than a report holds, so the report holds those that come first.
    auto count = min(static_cast<size_t>(m_tabs_container->count()), WebView::WindowReport::max_view_count);
    report.view_ids.ensure_capacity(count);
    for (size_t i = 0; i < count; ++i) {
        auto* tab = m_tabs_container->tab(static_cast<int>(i));
        report.view_ids.unchecked_append(tab && tab->is_loaded() ? Optional<u64> { tab->view().view_id() } : Optional<u64> {});
    }
    if (auto index = m_current_tab ? m_tabs_container->index_of(m_current_tab) : -1; index >= 0 && static_cast<size_t>(index) < count)
        report.current_index = static_cast<u32>(index);
    report.moved_view_id = moved_view_id;
    m_reported_closing_to_hub = m_closing_for_hub;
    hub->async_window_did_report(report);
}

void BrowserWindow::open_file()
{
    m_current_tab->open_file();
}

void BrowserWindow::request_to_close_tab(int index)
{
    auto* tab = m_tabs_container->tab(index);
    tab->request_close();
}

class BrowserWindow::TabCloseOperation final : public QObject {
    AK_ALLOC_WITH_KMALLOC;

public:
    TabCloseOperation(TabWidget& widget, Vector<QPointer<Tab>> tabs, Tab& destination_tab)
        : m_remaining_tabs(AK::move(tabs))
        , m_destination_tab(&destination_tab)
    {
        connect(&widget, &TabWidget::tab_replaced, this, &TabCloseOperation::did_replace_tab);
        connect(widget.tab_bar(), &TabBar::selection_changed, this, [this] { m_should_restore_selection = false; });
    }

    static void start(BrowserWindow& window, Vector<QPointer<Tab>> tabs, Tab& fallback)
    {
        if (tabs.is_empty())
            return;

        if (auto* operation = window.m_tab_close_operation.data()) {
            for (auto& tab : tabs) {
                if (!tab->has_pending_close_request() && !operation->m_remaining_tabs.contains_slow(tab))
                    operation->m_remaining_tabs.append(tab);
            }
            return;
        }

        auto* active_tab = window.current_tab();
        auto& destination_tab = tabs.contains_slow(active_tab) ? fallback : *active_tab;
        auto operation = make<TabCloseOperation>(window.tab_widget(), AK::move(tabs), destination_tab);
        window.m_tab_close_operation = operation.ptr();
        run(window, AK::move(operation));
    }

private:
    static void run(BrowserWindow& window, NonnullOwnPtr<TabCloseOperation> operation)
    {
        if (window.m_tab_close_operation != operation.ptr())
            return;

        // A tab close takes over from any pending window close. Clear the saved active tab
        // so canceling the window close keeps the current tab and selection.
        window.m_window_close_original_active_tab = nullptr;
        window.cancel_window_close_preflight();
        auto& tab_widget = window.tab_widget();

        while (!operation->m_remaining_tabs.is_empty()) {
            auto tab = operation->m_remaining_tabs.take_last();
            if (!tab || window.tab_index(tab) < 0 || tab->has_pending_close_request())
                continue;

            // A tab can be pinned while another page is asking to stay.
            if (tab->is_pinned())
                continue;

            if (!tab->is_loaded() || !tab->view().needs_beforeunload_check()) {
                if (tab == window.current_tab() && operation->m_destination_tab)
                    tab_widget.set_current_tab(operation->m_destination_tab);
                tab->request_close();
                continue;
            }

            // Only a visible page can ask to stay.
            window.select_tab_for_close_check(*tab);
            operation->m_should_restore_selection = true;

            tab->request_close([window = QPointer { &window }, operation = AK::move(operation)](Tab& tab, Tab::CloseDecision decision) mutable {
                auto* selected = window->current_tab();
                if (selected && selected != &tab && (selected->is_pinned() || !operation->m_remaining_tabs.contains_slow(selected)))
                    operation->m_destination_tab = selected;

                if (decision == Tab::CloseDecision::Interrupted) {
                    // Finish handling the crash or moving all the tabs before closing any more of them.
                    QTimer::singleShot(0, window, [window, operation = AK::move(operation)]() mutable {
                        run(*window, AK::move(operation));
                    });
                    return;
                }

                if (decision == Tab::CloseDecision::Approved) {
                    operation->restore_selection(*window);
                    if (!window->definitely_close_tab(window->tab_index(&tab)) || !window)
                        return;
                }
                run(*window, AK::move(operation));
            });
            return;
        }
    }

    void did_replace_tab(Tab& old_tab, Tab& new_tab)
    {
        if (m_destination_tab == &old_tab)
            m_destination_tab = &new_tab;
        if (auto it = m_remaining_tabs.find(&old_tab); it != m_remaining_tabs.end())
            *it = &new_tab;
    }

    void restore_selection(BrowserWindow& window)
    {
        if (m_should_restore_selection && m_destination_tab && window.tab_index(m_destination_tab) >= 0)
            window.select_tab_for_close_check(*m_destination_tab);
    }

    Vector<QPointer<Tab>> m_remaining_tabs;
    QPointer<Tab> m_destination_tab;
    bool m_should_restore_selection { false };
};

void BrowserWindow::request_to_close_tabs(Tab& tab, TabsToClose which)
{
    auto index = tab_index(&tab);
    if (index < 0)
        return;
    auto first = which == TabsToClose::Following ? index + 1 : 0;
    Vector<QPointer<Tab>> tabs;
    for (int i = max(first, pinned_tab_count()); i < tab_count(); ++i) {
        auto* target = tab_at(i);
        if (target == &tab)
            continue;
        tabs.append(target);
    }
    TabCloseOperation::start(*this, AK::move(tabs), tab);
}

int BrowserWindow::tab_index(Tab* tab)
{
    return m_tabs_container->index_of(tab);
}

Tab* BrowserWindow::only_new_tab_page() const
{
    if (m_tabs_container->count() != 1)
        return nullptr;
    auto* tab = tab_at(0);
    if (!tab->is_new_tab_page() || tab->view().can_navigate_back() || tab->view().needs_beforeunload_check())
        return nullptr;
    return tab;
}

void BrowserWindow::title_preface_changed()
{
    if (m_current_tab)
        update_window_title(m_current_tab->title());
    report_window_to_hub();
}

void BrowserWindow::update_window_title(QString const& title)
{
    char const* format = is_private() == WebView::IsPrivate::Yes
        ? "%1 - " BROWSER_PRODUCT_NAME " (Private)"
        : "%1 - " BROWSER_PRODUCT_NAME;
    setWindowTitle(qstring_from_ak_string(title_preface()) + QString(format).arg(title));
}

void BrowserWindow::tab_title_changed(int index, QString const& title)
{
    m_tabs_container->set_tab_text(index, title);
    m_tabs_container->set_tab_tooltip(index, title);

    if (m_tabs_container->current_index() == index)
        update_window_title(title);
}

void BrowserWindow::tab_favicon_changed(int index, QIcon const& icon)
{
    if (index < 0)
        return;
    m_tabs_container->set_tab_icon(index, icon);
}

void BrowserWindow::update_chrome_style()
{
    if (auto* panel = m_tabs_container->extension_side_panel())
        panel->update_chrome_style();
    for_each_tab([](auto& tab) {
        if (auto* pane = tab.devtools_pane())
            pane->update_chrome_style();
    });
    update_extension_side_panel_header();
    menuBar()->setStyleSheet(ChromeStyle::menu_bar_style_sheet(Theme::chrome_palette(*this)));
    if (m_ladybird_menu_zoom_row)
        m_ladybird_menu_zoom_row->update_style();
}

void BrowserWindow::initialize_tab_buttons(Tab* tab)
{
    auto index = m_tabs_container->index_of(tab);
    m_tabs_container->set_tab_icon(index, tab->tab_icon());

    // A pinned tab has no close button.
    m_tabs_container->tab_bar()->set_tab_close_button(index, tab->is_pinned() ? nullptr : create_tab_close_button(*tab));
    m_tabs_container->update_tab_button_visibility();
    update_tab_audio_button(*tab);
}

TabBarButton* BrowserWindow::create_tab_close_button(Tab& tab)
{
    auto* close_button = new TabBarButton(create_chrome_icon(ChromeIcon::TabClose, Theme::chrome_palette(*this)), TabBarButton::Role::Close);
    close_button->setToolTip("Close Tab");
    connect(close_button, &QPushButton::clicked, this, [this, tab = &tab]() {
        m_tabs_container->tab_bar()->lock_tab_widths();
        request_to_close_tab(m_tabs_container->index_of(tab));
    });
    return close_button;
}

void BrowserWindow::update_tab_close_button(Tab& tab)
{
    auto index = m_tabs_container->index_of(&tab);
    if (index < 0)
        return;

    m_tabs_container->tab_bar()->set_tab_close_button(index, tab.is_pinned() ? nullptr : create_tab_close_button(tab));
    m_tabs_container->update_tab_button_visibility();
}

void BrowserWindow::update_tab_button_icons()
{
    for (int index = 0; index < m_tabs_container->count(); ++index) {
        if (auto* button = m_tabs_container->tab_bar()->tab_close_button(index))
            button->setIcon(create_chrome_icon(ChromeIcon::TabClose, Theme::chrome_palette(*this)));

        if (auto* button = m_tabs_container->tab_bar()->tab_audio_button(index))
            button->setIcon(icon_for_page_mute_state(*m_tabs_container->tab(index)));
    }
}

void BrowserWindow::create_menu_bar_window_controls()
{
    if constexpr (!use_native_macos_window_controls()) {
        auto window_control_buttons = create_window_control_buttons(*menuBar(), "LadybirdMenuBarWindowControls", { 16, 16 }, { 34, 30 });
        m_menu_bar_window_controls = window_control_buttons.container;
        m_menu_bar_minimize_window_button = window_control_buttons.minimize;
        m_menu_bar_maximize_window_button = window_control_buttons.maximize;
        m_menu_bar_close_window_button = window_control_buttons.close;
        auto on_left = window_controls_on_left();
        if (!on_left)
            menuBar()->setCornerWidget(m_menu_bar_window_controls, Qt::TopRightCorner);

        // NB: A menu bar insets its corner widgets by its leading padding, so the room before the first menu comes from
        //     a corner widget of its own, and the window controls can reach the window's edge.
        auto* leading_room = new QWidget(menuBar());
        auto* leading_room_layout = new QHBoxLayout(leading_room);
        leading_room_layout->setContentsMargins(on_left ? 0 : MENU_BAR_LEADING_ROOM, 0, 0, 0);
        if (on_left) {
            leading_room_layout->setSpacing(0);
            leading_room_layout->addWidget(m_menu_bar_window_controls);
            leading_room_layout->addSpacing(MENU_BAR_LEADING_ROOM);
        }
        menuBar()->setCornerWidget(leading_room, Qt::TopLeftCorner);

        connect(m_menu_bar_minimize_window_button, &QToolButton::clicked, this, [this] {
            showMinimized();
        });
        connect(m_menu_bar_maximize_window_button, &QToolButton::clicked, this, [this] {
            toggle_window_maximized();
        });
        connect(m_menu_bar_close_window_button, &QToolButton::clicked, this, [this] {
            close();
        });

        update_menu_bar_window_control_icons();
    }
}

void BrowserWindow::handle_menu_bar_event(QWidget& widget, QEvent& event)
{
    switch (event.type()) {
    case QEvent::ShortcutOverride:
    case QEvent::KeyPress: {
        // WebContentView sends unhandled keys to its parent after the page has seen them.
        if (!event.spontaneous())
            break;

        auto const& key_event = static_cast<QKeyEvent const&>(event);
        if (key_event.key() != Qt::Key_Alt) {
            // A shortcut can consume the key press, so cancel the Alt tap on ShortcutOverride as well.
            m_alt_key_pressed_alone = false;
        } else if (event.type() == QEvent::KeyPress && !key_event.isAutoRepeat()) {
            m_alt_key_pressed_alone = key_event.modifiers() == Qt::AltModifier && !QApplication::activePopupWidget();
        }

        break;
    }

    case QEvent::KeyRelease: {
        if (!event.spontaneous())
            break;

        auto const& key_event = static_cast<QKeyEvent const&>(event);
        if (key_event.key() != Qt::Key_Alt || key_event.isAutoRepeat() || !exchange(m_alt_key_pressed_alone, false))
            break;
        if (key_event.modifiers() != Qt::NoModifier)
            break;

        if (m_menu_bar_temporarily_visible) {
            QTimer::singleShot(0, this, &BrowserWindow::hide_temporary_menu_bar);
        } else if (menuBar()->isHidden()) {
            // Qt has already chosen the recipient of this release. Focus the bar before it routes the next key.
            reveal_menu_bar_temporarily();
        }

        break;
    }

    case QEvent::MouseButtonPress:
    case QEvent::MouseButtonDblClick:
        m_alt_key_pressed_alone = false;
        if (m_menu_bar_temporarily_visible && &widget != menuBar() && !menuBar()->isAncestorOf(&widget))
            QTimer::singleShot(0, this, &BrowserWindow::hide_temporary_menu_bar);
        break;

    case QEvent::FocusOut:
        if (m_menu_bar_temporarily_visible && &widget == menuBar() && static_cast<QFocusEvent const&>(event).reason() != Qt::PopupFocusReason)
            QTimer::singleShot(0, this, &BrowserWindow::hide_temporary_menu_bar);
        break;

    default:
        break;
    }
}

void BrowserWindow::reveal_menu_bar_temporarily()
{
    if (!isActiveWindow() || isFullScreen() || page_is_fullscreen() || QApplication::activePopupWidget() || !menuBar()->isHidden() || menuBar()->isNativeMenuBar())
        return;

    m_focus_before_menu_bar = focusWidget();
    m_menu_bar_temporarily_visible = true;
    update_menu_bar_visibility();

    // Qt only tracks Alt while the menu bar is visible. Replay the events it uses to enter keyboard navigation.
    QKeyEvent shortcut_override(QEvent::ShortcutOverride, Qt::Key_Alt, Qt::NoModifier);
    QApplication::sendEvent(this, &shortcut_override);
    QKeyEvent key_release(QEvent::KeyRelease, Qt::Key_Alt, Qt::AltModifier);
    QApplication::sendEvent(this, &key_release);
}

void BrowserWindow::hide_temporary_menu_bar()
{
    if (!exchange(m_menu_bar_temporarily_visible, false))
        return;

    if (auto previous_focus = exchange(m_focus_before_menu_bar, {}); previous_focus && previous_focus->window() == this && focusWidget() == menuBar())
        previous_focus->setFocus(Qt::MenuBarFocusReason);

    update_menu_bar_visibility();
}

void BrowserWindow::update_menu_bar_visibility()
{
    auto show_menu_bar = show_menu_bar_option_available() && !page_is_fullscreen()
        && (Application::settings().appearance().show_menu_bar || m_menu_bar_temporarily_visible);

    // Update the controls first so the menu bar measures its corner widgets with the controls visible when shown.
    if (m_menu_bar_window_controls)
        m_menu_bar_window_controls->setVisible(show_menu_bar && uses_client_side_decorations());

    menuBar()->setVisible(show_menu_bar);

    // A full-screen window has no window controls of its own on display, so the chrome leaves no room for them.
    m_tabs_container->set_window_controls_visible(!show_menu_bar && has_chrome_in_titlebar() && !isFullScreen() && !page_is_fullscreen());
}

bool BrowserWindow::page_is_fullscreen() const
{
    return m_fullscreen_mode && m_fullscreen_mode->is_api_fullscreen();
}

void BrowserWindow::update_menu_bar_window_control_icons()
{
    if (!m_menu_bar_minimize_window_button || !m_menu_bar_maximize_window_button || !m_menu_bar_close_window_button)
        return;

    auto is_maximized = this->isMaximized();
    m_menu_bar_minimize_window_button->setIcon(create_chrome_icon(ChromeIcon::WindowMinimize, Theme::chrome_palette(*this)));
    m_menu_bar_maximize_window_button->setIcon(create_chrome_icon(is_maximized ? ChromeIcon::WindowRestore : ChromeIcon::WindowMaximize, Theme::chrome_palette(*this)));
    m_menu_bar_maximize_window_button->setToolTip(is_maximized ? "Restore" : "Maximize");
    m_menu_bar_close_window_button->setIcon(create_chrome_icon(ChromeIcon::WindowClose, Theme::chrome_palette(*this)));
}

void BrowserWindow::window_control_buttons_changed()
{
    // A menu bar measures its corner widgets only when they are set, shown or hidden.
    if (m_menu_bar_window_controls) {
        for (auto corner : { Qt::TopLeftCorner, Qt::TopRightCorner })
            menuBar()->setCornerWidget(menuBar()->cornerWidget(corner), corner);
    }
    m_tabs_container->window_control_buttons_changed();
}

void BrowserWindow::update_window_decoration_state()
{
    clear_resize_cursor();

    auto should_be_frameless = uses_client_side_decorations();
    auto is_frameless = windowFlags().testFlag(Qt::FramelessWindowHint);

    if (is_frameless != should_be_frameless) {
        auto was_visible = isVisible();
        auto was_fullscreen = isFullScreen();
        auto was_maximized = isMaximized();

        set_client_side_decoration_flags(should_be_frameless);

        if (was_visible) {
            if (was_fullscreen)
                showFullScreen();
            else if (was_maximized)
                showMaximized();
            else
                show();
        }
    }

    update_menu_bar_visibility();
    update_window_border();
}

void BrowserWindow::toggle_window_maximized()
{
    if (isMaximized())
        showNormal();
    else
        showMaximized();
    update_menu_bar_window_control_icons();
}

bool BrowserWindow::start_window_move()
{
    return m_tabs_container->start_window_move();
}

void BrowserWindow::set_always_on_top(bool always_on_top)
{
    auto flags = windowFlags();
    flags.setFlag(Qt::WindowStaysOnTopHint, always_on_top);

    // NB: setWindowFlags() hides the window, so update the flags of the existing native window instead.
    overrideWindowFlags(flags);
    if (auto* handle = windowHandle())
        handle->setFlags(flags);
#if defined(AK_OS_WINDOWS)
    // Qt gives the native window the styles of the flags, which leave out the frame's.
    give_frameless_window_native_frame_styles();
#endif
}

void BrowserWindow::tab_audio_state_changed(int index)
{
    if (index < 0)
        return;
    update_tab_audio_button(*m_tabs_container->tab(index));
}

// The tab is shown playing audio, muted or not, while the view shows it playing audio. A muted tab keeps its button, as
// that is the only way to unmute it.
void BrowserWindow::update_tab_audio_button(Tab& tab)
{
    auto index = tab_index(&tab);
    auto* tab_bar = m_tabs_container->tab_bar();
    auto shows_playing_audio = tab.is_loaded() && tab.view().tab_indicator_visible(WebView::TabIndicator::PlayingAudio);

    auto* button = tab_bar->tab_audio_button(index);
    if (!tab.is_loaded() || (!shows_playing_audio && tab.view().page_mute_state() == Web::HTML::MuteState::Unmuted)) {
        if (button) {
            tab_bar->set_tab_audio_button(index, nullptr);
            m_tabs_container->update_tab_button_visibility();
        }
        return;
    }

    if (!button) {
        button = new TabBarButton(icon_for_page_mute_state(tab), TabBarButton::Role::Audio);
        button->setObjectName("LadybirdAudioState");
        connect(button, &QPushButton::clicked, this, [&tab]() {
            tab.view().toggle_page_mute_state();
        });
        tab_bar->set_tab_audio_button(index, button);
        m_tabs_container->update_tab_button_visibility();
    }
    button->setIcon(icon_for_page_mute_state(tab));
    button->setToolTip(tool_tip_for_page_mute_state(tab));
}

QIcon BrowserWindow::icon_for_page_mute_state(Tab& tab) const
{
    switch (tab.view().page_mute_state()) {
    case Web::HTML::MuteState::Muted:
        return create_chrome_icon(ChromeIcon::VolumeMuted, Theme::chrome_palette(*this));
    case Web::HTML::MuteState::Unmuted:
        return create_chrome_icon(ChromeIcon::Volume, Theme::chrome_palette(*this));
    }

    VERIFY_NOT_REACHED();
}

QString BrowserWindow::tool_tip_for_page_mute_state(Tab& tab) const
{
    switch (tab.view().page_mute_state()) {
    case Web::HTML::MuteState::Muted:
        return "Unmute tab";
    case Web::HTML::MuteState::Unmuted:
        return "Mute tab";
    }

    VERIFY_NOT_REACHED();
}

void BrowserWindow::show_all_tabs()
{
    m_tabs_container->show_all_tabs();
}

void BrowserWindow::move_focus_between_chrome_and_page()
{
    if (!m_current_tab)
        return;
    auto* pane = m_current_tab->devtools_pane();
    if (pane && !pane->is_docked())
        pane = nullptr;
    if (m_current_tab->view().hasFocus() && pane)
        pane->take_focus(Qt::ShortcutFocusReason);
    else if (m_current_tab->view().hasFocus() || (pane && pane->has_focus()))
        m_current_tab->focus_location_editor();
    else
        m_current_tab->view().setFocus(Qt::ShortcutFocusReason);
}

void BrowserWindow::open_next_tab()
{
    if (m_tabs_container->count() <= 1)
        return;

    auto next_index = m_tabs_container->current_index() + 1;
    if (next_index >= m_tabs_container->count())
        next_index = 0;
    m_tabs_container->set_current_index(next_index);
}

void BrowserWindow::open_previous_tab()
{
    if (m_tabs_container->count() <= 1)
        return;

    auto next_index = m_tabs_container->current_index() - 1;
    if (next_index < 0)
        next_index = m_tabs_container->count() - 1;
    m_tabs_container->set_current_index(next_index);
}

void BrowserWindow::show_find_in_page()
{
    if (!m_current_tab)
        return;

    m_current_tab->show_find_in_page();
}

QRect BrowserWindow::rect_fitted_into(QRect rect, QRect const& bounds)
{
    rect.setSize(rect.size().boundedTo(bounds.size()));
    rect.moveLeft(clamp(rect.left(), bounds.left(), bounds.right() - rect.width() + 1));
    rect.moveTop(clamp(rect.top(), bounds.top(), bounds.bottom() - rect.height() + 1));
    return rect;
}

QRect BrowserWindow::rect_fitted_into_its_screen(QRect rect)
{
    auto* screen = QGuiApplication::screenAt(rect.center());
    if (!screen)
        screen = QGuiApplication::primaryScreen();
    return screen ? rect_fitted_into(rect, screen->availableGeometry()) : rect;
}

void BrowserWindow::place_popup_window(Web::HTML::WebViewHints const& hints, QScreen const& opener_screen)
{
    // NB: The window must be shown, as Qt does not lay out a hidden window, so the size of the tab bar and toolbar is not
    //     known before that.
    VERIFY(isVisible());

    // A page asks for the position of the window's frame, as that is the position it sees.
    auto position = pos();
    if (hints.screen_x.has_value())
        position.setX(hints.screen_x->value());
    if (hints.screen_y.has_value())
        position.setY(hints.screen_y->value());

    // NB: A Wayland compositor decides where a window goes and does not tell where that is. The window is then taken to
    //     be on the screen of the window it was opened from.
    static bool const is_wayland = QGuiApplication::platformName().startsWith(QStringLiteral("wayland"));
    auto const* target_screen = is_wayland ? nullptr : QGuiApplication::screenAt(position);
    if (!target_screen)
        target_screen = &opener_screen;
    auto available_geometry = target_screen->availableGeometry();

    // A page asks for the size of its viewport, so the window is larger than that by the size of what is around the
    // viewport. A size of 0 leaves the size of the window as it is.
    auto size_around_viewport = size() - view().size();
    auto frame_size = frameGeometry().size() - size();
    auto window_size = size();
    if (hints.width.has_value() && hints.width->value() > 0)
        window_size.setWidth(min(hints.width->value(), available_geometry.width()) + size_around_viewport.width());
    if (hints.height.has_value() && hints.height->value() > 0)
        window_size.setHeight(min(hints.height->value(), available_geometry.height()) + size_around_viewport.height());
    resize(window_size.boundedTo(available_geometry.size() - frame_size));

    move(rect_fitted_into({ position, frameGeometry().size() }, available_geometry).topLeft());
}

void BrowserWindow::enter_fullscreen()
{
    m_tabs_container->set_tab_bar_visible(false);
    update_menu_bar_visibility();

    // The window comes back in the state it had: A window the user already made full screen stays so after the page
    // leaves full screen, and a maximized one is maximized again.
    m_window_was_fullscreen_before_page = isFullScreen();
    m_window_was_maximized_before_page = isMaximized();
    setWindowState(windowState() | Qt::WindowFullScreen);
}

void BrowserWindow::exit_fullscreen()
{
    if (!current_tab())
        return;

    m_tabs_container->set_tab_bar_visible(true);
    update_menu_bar_visibility();

    // A full-screen window is no longer maximized, so it has to ask to be maximized again. On macOS, the window is
    // zoomed again as it leaves full screen, and asking for the normal state would then unzoom it.
    if (!m_window_was_fullscreen_before_page) {
        auto state = windowState() & ~Qt::WindowFullScreen;
        if (m_window_was_maximized_before_page)
            state |= Qt::WindowMaximized;
        setWindowState(state);
    }
}

bool BrowserWindow::event(QEvent* event)
{
    if (event->type() == QEvent::Show)
        report_window_to_hub();
#if defined(AK_OS_WINDOWS)
    if (event->type() == QEvent::WinIdChange)
        give_frameless_window_native_frame_styles();
#endif

#if defined(AK_OS_MACOS)

    // Qt sends the show event before the native window appears, so it never shows with its controls unmoved.
    if (event->type() == QEvent::Show) {
        hide_appkit_window_title(*this);
        offset_appkit_window_controls(*this, NATIVE_WINDOW_CONTROL_X_OFFSET, NATIVE_WINDOW_CONTROL_Y_OFFSET);
        m_tabs_container->place_native_window_controls();
    }

    // Qt sends this right after it sets the native title, which also puts the controls back in their default place.
    if (event->type() == QEvent::WindowTitleChange)
        reapply_appkit_window_control_offsets(*this);

    if (event->type() == QEvent::PlatformSurface) {
        auto* platform_surface_event = static_cast<QPlatformSurfaceEvent*>(event);
        if (platform_surface_event->surfaceEventType() == QPlatformSurfaceEvent::SurfaceCreated) {
            QTimer::singleShot(0, this, [this] {
                hide_appkit_window_title(*this);
                offset_appkit_window_controls(*this, NATIVE_WINDOW_CONTROL_X_OFFSET, NATIVE_WINDOW_CONTROL_Y_OFFSET);
                m_tabs_container->place_native_window_controls();
            });
        }
    }
#endif

    // Qt activates the window that gains the focus before it deactivates the one that loses it, so the Hub never sees
    // the focus leave the browser as it moves between two of its windows.
    if (event->type() == QEvent::WindowActivate || event->type() == QEvent::WindowDeactivate)
        report_window_to_hub();

    if (event->type() == QEvent::WindowActivate) {
        Application::the().set_active_window(*this);
        Application::the().report_active_view();
        // A quit raises and closes windows in its own order, so the restore order keeps how they were used before it.
        if (!Application::the().is_quit_in_progress())
            report_activation_to_session_store();
        auto refresh_cursor = [this] { refresh_resize_cursor(mapFromGlobal(QCursor::pos())); };
        QTimer::singleShot(0, this, refresh_cursor);
        QTimer::singleShot(50, this, refresh_cursor);
    } else if (event->type() == QEvent::WindowDeactivate || event->type() == QEvent::Hide) {
        clear_resize_cursor();
        m_alt_key_pressed_alone = false;
        hide_temporary_menu_bar();
    }

    return QMainWindow::event(event);
}

bool BrowserWindow::eventFilter(QObject* object, QEvent* event)
{
    auto* widget = as_if<QWidget>(object);
    if (widget && s_resize_cursor_owner) {
        if ((event->type() == QEvent::Show && widget->windowType() == Qt::Popup)
            || (event->type() == QEvent::MouseButtonPress && static_cast<QMouseEvent*>(event)->button() == Qt::LeftButton)
            || ((event->type() == QEvent::Enter || event->type() == QEvent::MouseMove) && widget->window() != s_resize_cursor_owner))
            s_resize_cursor_owner->clear_resize_cursor();
    }
    if (!widget || widget->window() != this)
        return QMainWindow::eventFilter(object, event);
    if constexpr (show_menu_bar_option_available())
        handle_menu_bar_event(*widget, *event);
    if (!m_extension_digit_shortcuts.is_empty() && (event->type() == QEvent::ShortcutOverride || event->type() == QEvent::KeyPress)
        && widget == QApplication::focusWidget() && !qobject_cast<WebContentView*>(widget)) {
        auto const& key_event = static_cast<QKeyEvent const&>(*event);
        auto shortcut = extension_digit_shortcut(key_event);
        if (m_extension_digit_shortcuts.contains(shortcut)) {
            event->accept();
            if (event->type() == QEvent::KeyPress && !key_event.isAutoRepeat())
                activate_extension_command(shortcut);
            return true;
        }
    }
    if (!has_chrome_in_titlebar())
        return QMainWindow::eventFilter(object, event);

    // A double click whose first click landed on another widget, such as the sidebar's toggle, which then moved away
    // from under the pointer, is no double click on what is under the pointer now. On the empty chrome, it does not
    // toggle whether the window is maximized. Other widgets still get it, as it is their only event for that click.
    // NB: Widgets get the second click of a double click only as a double click, not as a press. An event that a
    //     widget ignores goes on to its parent, and is seen here again with the same timestamp. Only the widget it
    //     first went to counts.
    if (event->type() == QEvent::MouseButtonPress || event->type() == QEvent::MouseButtonDblClick) {
        auto* mouse_event = static_cast<QMouseEvent*>(event);
        if (mouse_event->button() == Qt::LeftButton) {
            if (event->type() == QEvent::MouseButtonPress && mouse_event->timestamp() != m_last_left_press_timestamp) {
                m_last_left_press_widget = widget;
                m_last_left_press_timestamp = mouse_event->timestamp();
            } else if (event->type() == QEvent::MouseButtonDblClick && mouse_event->timestamp() != m_last_double_click_timestamp) {
                m_last_double_click_timestamp = mouse_event->timestamp();
                m_double_click_started_elsewhere = m_last_left_press_widget != widget;
                m_last_left_press_widget = widget;
                m_last_left_press_timestamp = mouse_event->timestamp();
            }
        }
    }

    if (event->type() == QEvent::ContextMenu) {
        if (widget->contextMenuPolicy() == Qt::PreventContextMenu)
            return QMainWindow::eventFilter(object, event);

        auto* context_menu_event = static_cast<QContextMenuEvent*>(event);
        auto position = context_menu_event->pos();
        auto is_empty_menu_bar_area = widget == menuBar() && menuBar()->actionAt(position) == nullptr;
        if (!is_empty_window_drag_region(*widget, position) && !is_empty_menu_bar_area)
            return QMainWindow::eventFilter(object, event);

        show_window_context_menu(context_menu_event->globalPos());
        return true;
    }

    if (event->type() == QEvent::Leave) {
        if (widget == this)
            clear_resize_cursor();
        else if (s_resize_cursor_owner == this)
            update_resize_cursor(mapFromGlobal(QCursor::pos()));
        return QMainWindow::eventFilter(object, event);
    }

    if (event->type() == QEvent::MouseButtonRelease) {
        auto* mouse_event = static_cast<QMouseEvent*>(event);
        if (mouse_event->buttons() == Qt::NoButton && !QApplication::overrideCursor())
            refresh_resize_cursor(mapFromGlobal(mouse_event->globalPosition().toPoint()));
        return QMainWindow::eventFilter(object, event);
    }

    auto is_press = event->type() == QEvent::MouseButtonPress || event->type() == QEvent::MouseButtonDblClick;
    if (!is_press && event->type() != QEvent::Enter && event->type() != QEvent::MouseMove)
        return QMainWindow::eventFilter(object, event);

    auto position = widget->mapTo(this, static_cast<QSinglePointEvent*>(event)->position().toPoint());
    auto is_button = qobject_cast<QAbstractButton*>(object) != nullptr;

    // The window controls run to the window's edge. While the window can be resized, that edge still resizes it.
    if (is_button && uses_client_side_decorations() && !isMaximized() && !isFullScreen()) {
        if (auto edges = resize_edges_for_position(position); edges & (Qt::LeftEdge | Qt::RightEdge)) {
            // NB: Even if the resize does not start, a press here must not reach the button and close the window.
            if (is_press) {
                if (event->type() == QEvent::MouseButtonPress && static_cast<QMouseEvent*>(event)->button() == Qt::LeftButton)
                    m_tabs_container->start_window_resize(edges);
                return true;
            }
            is_button = false;
        }
    }

    if (!is_press) {
        if (is_button)
            clear_resize_cursor();
        else
            update_resize_cursor(position);
        return QMainWindow::eventFilter(object, event);
    }

    if (is_button)
        return QMainWindow::eventFilter(object, event);

    auto* mouse_event = static_cast<QMouseEvent*>(event);
    if (mouse_event->button() != Qt::LeftButton)
        return QMainWindow::eventFilter(object, event);

    auto edges = uses_client_side_decorations() ? resize_edges_for_position(position) : Qt::Edges {};
    if (event->type() == QEvent::MouseButtonPress && !isMaximized() && !isFullScreen()) {
        if (edges != Qt::Edges {} && m_tabs_container->start_window_resize(edges))
            return true;
    }

    if (is_empty_window_drag_region(*widget, mouse_event->position().toPoint()) && !isFullScreen()) {
        if (event->type() == QEvent::MouseButtonDblClick) {
            if (!m_double_click_started_elsewhere)
                toggle_window_maximized();
            return true;
        }

        if (start_window_move())
            return true;
    }

    if (isFullScreen() || widget != menuBar() || menuBar()->actionAt(mouse_event->position().toPoint()) != nullptr)
        return QMainWindow::eventFilter(object, event);

    if (event->type() == QEvent::MouseButtonDblClick) {
        if (!m_double_click_started_elsewhere)
            toggle_window_maximized();
        return true;
    }

    if (start_window_move())
        return true;

    return QMainWindow::eventFilter(object, event);
}

Qt::Edges BrowserWindow::resize_edges_for_position(QPoint const& position) const
{
    Qt::Edges edges;
    auto in_left_resize_edge = position.x() <= WINDOW_RESIZE_BORDER_WIDTH;
    auto in_right_resize_edge = position.x() >= width() - WINDOW_RESIZE_BORDER_WIDTH;
    auto in_top_resize_edge = position.y() <= WINDOW_RESIZE_BORDER_WIDTH;
    auto in_bottom_resize_edge = position.y() >= height() - WINDOW_RESIZE_BORDER_WIDTH;
    auto in_left_resize_corner = position.x() <= WINDOW_RESIZE_CORNER_WIDTH;
    auto in_right_resize_corner = position.x() >= width() - WINDOW_RESIZE_CORNER_WIDTH;
    auto in_top_resize_corner = position.y() <= WINDOW_RESIZE_CORNER_WIDTH;
    auto in_bottom_resize_corner = position.y() >= height() - WINDOW_RESIZE_CORNER_WIDTH;

    if (in_left_resize_edge || (in_left_resize_corner && (in_top_resize_corner || in_bottom_resize_corner)))
        edges |= Qt::LeftEdge;
    if (in_right_resize_edge || (in_right_resize_corner && (in_top_resize_corner || in_bottom_resize_corner)))
        edges |= Qt::RightEdge;
    if (in_top_resize_edge || (in_top_resize_corner && (in_left_resize_corner || in_right_resize_corner)))
        edges |= Qt::TopEdge;
    if (in_bottom_resize_edge || (in_bottom_resize_corner && (in_left_resize_corner || in_right_resize_corner)))
        edges |= Qt::BottomEdge;

    return edges;
}

Optional<Qt::CursorShape> BrowserWindow::resize_cursor_for_edges(Qt::Edges edges) const
{
    if (edges == Qt::Edges {})
        return {};

    if ((edges & Qt::TopEdge && edges & Qt::LeftEdge) || (edges & Qt::BottomEdge && edges & Qt::RightEdge))
        return Qt::SizeFDiagCursor;
    if ((edges & Qt::TopEdge && edges & Qt::RightEdge) || (edges & Qt::BottomEdge && edges & Qt::LeftEdge))
        return Qt::SizeBDiagCursor;
    if (edges & Qt::LeftEdge || edges & Qt::RightEdge)
        return Qt::SizeHorCursor;
    if (edges & Qt::TopEdge || edges & Qt::BottomEdge)
        return Qt::SizeVerCursor;

    return {};
}

void BrowserWindow::update_resize_cursor(QPoint const& position)
{
    if (!uses_client_side_decorations() || isMaximized() || isFullScreen() || !rect().contains(position)
        || QApplication::activePopupWidget() || QApplication::mouseButtons() != Qt::NoButton) {
        clear_resize_cursor();
        return;
    }

    auto cursor_shape = resize_cursor_for_edges(resize_edges_for_position(position));
    if (!cursor_shape.has_value()) {
        clear_resize_cursor();
        return;
    }

    if (s_resize_cursor_owner == this) {
        QApplication::changeOverrideCursor(*cursor_shape);
    } else if (!QApplication::overrideCursor()) {
        s_resize_cursor_owner = this;
        QApplication::setOverrideCursor(*cursor_shape);
    }
}

void BrowserWindow::refresh_resize_cursor(QPoint const& position)
{
    if (!isActiveWindow() || !isVisible() || !underMouse() || (s_resize_cursor_owner && s_resize_cursor_owner != this))
        return;

    clear_resize_cursor();
    auto* child = childAt(position);
    for (auto* object = child; object; object = qobject_cast<QWidget*>(object->parent())) {
        if (qobject_cast<QAbstractButton*>(object) && !(resize_edges_for_position(position) & (Qt::LeftEdge | Qt::RightEdge)))
            return;
    }

    update_resize_cursor(position);
}

void BrowserWindow::clear_resize_cursor()
{
    if (s_resize_cursor_owner != this)
        return;

    s_resize_cursor_owner = nullptr;
    QApplication::restoreOverrideCursor();
}

ExtensionSidePanel& BrowserWindow::open_extension_side_panel(Optional<u64> hub_view_id, String extension_id)
{
    auto* panel = new ExtensionSidePanel(*this, hub_view_id, AK::move(extension_id));
    m_extension_side_panels.set(panel->view().view_id(), panel);
    set_extension_side_panel_visible(*panel, true);
    return *panel;
}

void BrowserWindow::set_extension_side_panel_visible(ExtensionSidePanel& panel, bool visible)
{
    if (visible) {
        panel.set_panel_size(Application::settings().tab_settings().extension_side_panel_width.value_or(ExtensionSidePanel::default_width));
        panel.update_chrome_style();
        m_tabs_container->set_extension_side_panel(&panel);
        update_extension_side_panel_header();
    } else if (m_tabs_container->extension_side_panel() == &panel) {
        m_tabs_container->set_extension_side_panel(nullptr);
    }
}

void BrowserWindow::update_extension_side_panel_header()
{
    auto* panel = m_tabs_container->extension_side_panel();
    if (!panel)
        return;
    Hub::ExtensionAction const* sidebar = nullptr;
    for (auto const& action : extension_actions()) {
        if (action.extension_id != panel->extension_id())
            continue;
        sidebar = &action;
        if (action.button == WebView::ExtensionButton::Sidebar)
            break;
    }
    if (!sidebar)
        return;
    auto tab_id = m_current_tab ? Optional<u64> { m_current_tab->view().view_id() } : Optional<u64> {};
    auto const& state = extension_action_state(*sidebar, tab_id);
    panel->set_header(qstring_from_ak_string(state.title), icon_of_extension_action(state, Theme::chrome(*this).toolbar));
}

void BrowserWindow::for_each_view_beside_a_page(Function<void(WebContentView&)> const& callback)
{
    for (auto const& [_, panel] : m_extension_side_panels)
        callback(panel->view());
    for_each_tab([&](auto& tab) {
        if (auto* pane = tab.devtools_pane(); pane && pane->is_docked() && pane->view())
            callback(*pane->view());
    });
}

void BrowserWindow::close_extension_side_panel(ExtensionSidePanel& panel)
{
    m_extension_side_panels.remove(panel.view().view_id());
    set_extension_side_panel_visible(panel, false);
    panel.deleteLater();
}

void BrowserWindow::resizeEvent(QResizeEvent* event)
{
    if (auto* panel = m_tabs_container->extension_side_panel())
        panel->update_panel_size();
    QWidget::resizeEvent(event);
    update_window_border();

    for_each_tab([&](auto& tab) {
        tab.view().set_window_size({ width(), height() });
    });
    for_each_view_beside_a_page([&](auto& view) {
        view.set_window_size({ width(), height() });
    });

    report_session_window_geometry();
    report_window_to_hub();
}

void BrowserWindow::changeEvent(QEvent* event)
{
    // NB: The chrome's colors follow the color scheme as well as the palette, and a color scheme change can leave the
    //     palette as it was, so that only a ThemeChange arrives.
    if (event->type() == QEvent::PaletteChange || event->type() == QEvent::ApplicationPaletteChange || event->type() == QEvent::ThemeChange) {
        update_chrome_style();
        update_menu_bar_window_control_icons();
        m_tabs_container->update_window_button_icons();
        update_tab_button_icons();
    } else if (event->type() == QEvent::WindowStateChange) {
        if (isMaximized() || isFullScreen())
            clear_resize_cursor();
        if (isFullScreen()) {
            m_alt_key_pressed_alone = false;
            hide_temporary_menu_bar();
        }
        update_menu_bar_visibility();
        update_menu_bar_window_control_icons();
        m_tabs_container->update_window_button_icons();
        update_window_border();
        report_session_window_geometry();
        report_window_to_hub();

        QWindowStateChangeEvent* stateChangeEvent = static_cast<QWindowStateChangeEvent*>(event);
        bool was_fullscreen = stateChangeEvent->oldState() & Qt::WindowFullScreen;
        bool is_fullscreen = windowState() & Qt::WindowFullScreen;

        if (is_fullscreen && !was_fullscreen) {
            m_fullscreen_mode->entered_fullscreen();
        } else if (!is_fullscreen && was_fullscreen) {
            // NB: A window that leaves full screen without the page asking, such as from the window's own controls,
            //     takes the page out of full screen too.
            m_fullscreen_mode->exit(FullscreenMode::ExitInitiatedBy::UI);
        }
    }
    QWidget::changeEvent(event);
}

void BrowserWindow::appearance_changed()
{
    auto const& appearance = Application::settings().appearance();
    SystemAppearance::the().apply_interface_theme(appearance.interface_theme);
    SystemAppearance::the().apply_color_theme(appearance.color_theme);

    update_menu_bar_visibility();
    m_tabs_container->update_toolbar_button_visibility();
    m_tabs_container->update_bookmarks_bar_visibility();

    for_each_tab([](Tab& tab) {
        tab.view().update_palette();
    });
}

void BrowserWindow::new_tab_page_url_changed()
{
    if (Application::settings().appearance().show_bookmarks_bar == WebView::ShowBookmarksBar::OnNewTabPage)
        m_tabs_container->update_bookmarks_bar_visibility();
    m_tabs_container->hold_sidebar_on_new_tab_page();
}

void BrowserWindow::config_variable_changed(WebView::ConfigVariableID variable)
{
    if (variable == WebView::ConfigVariableID::UseClientSideWindowDecorations)
        update_window_decoration_state();
}

void BrowserWindow::set_client_side_decoration_flags(bool enabled)
{
    setWindowFlag(Qt::FramelessWindowHint, enabled);
#if defined(AK_OS_WINDOWS)
    give_frameless_window_native_frame_styles();
#endif
}

#if defined(AK_OS_WINDOWS)
// Windows gives a window with the styles of a resizable frame its shadow and its rounded corners. Qt leaves those
// styles off a frameless window, but answers for it that the whole window is its client area, so that there is no
// frame to see: the window keeps Qt's geometry, and the chrome still finds the edges to resize the window by itself.
void BrowserWindow::give_frameless_window_native_frame_styles()
{
    if (!windowFlags().testFlag(Qt::FramelessWindowHint) || internalWinId() == 0)
        return;
    auto window = reinterpret_cast<HWND>(internalWinId());
    static constexpr LONG_PTR frame_styles = WS_THICKFRAME | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;
    auto style = GetWindowLongPtrW(window, GWL_STYLE);
    if ((style & frame_styles) != frame_styles) {
        SetWindowLongPtrW(window, GWL_STYLE, style | frame_styles);
        SetWindowPos(window, nullptr, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
    }
    // A window that started out as a popup is not rounded unless it asks to be.
    DWM_WINDOW_CORNER_PREFERENCE corner_preference = DWMWCP_ROUND;
    DwmSetWindowAttribute(window, DWMWA_WINDOW_CORNER_PREFERENCE, &corner_preference, sizeof(corner_preference));
}

// A maximized window with the styles of a resizable frame hangs past the edges of the work area by as much as the frame
// would be thick. With no frame there to hide, the contents stay inside the work area. A full screen window covers the
// whole screen instead, though it stays maximized as well.
QMargins BrowserWindow::maximized_window_overhang() const
{
    if (!windowFlags().testFlag(Qt::FramelessWindowHint) || !isMaximized() || isFullScreen() || internalWinId() == 0)
        return {};
    auto window = reinterpret_cast<HWND>(internalWinId());
    RECT window_rect {};
    MONITORINFO monitor_info {};
    monitor_info.cbSize = sizeof(monitor_info);
    if (!GetWindowRect(window, &window_rect) || !GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &monitor_info))
        return {};
    auto const& work_area = monitor_info.rcWork;
    auto to_logical = [&](LONG overhang) { return qCeil(max<LONG>(overhang, 0) / devicePixelRatioF()); };
    return QMargins(to_logical(work_area.left - window_rect.left), to_logical(work_area.top - window_rect.top),
        to_logical(window_rect.right - work_area.right), to_logical(window_rect.bottom - work_area.bottom));
}
#endif

bool BrowserWindow::should_draw_window_border() const
{
#if defined(AK_OS_WINDOWS)
    // Windows draws the border of the window itself.
    return false;
#else
    return windowFlags().testFlag(Qt::FramelessWindowHint) && !isFullScreen() && !isMaximized();
#endif
}

// The window's background shows between its outline and its contents. It continues the chrome at the window's edges, as
// the system's palette may not match the interface theme, the color theme or a private window.
QColor BrowserWindow::window_background() const
{
    auto palette = Theme::chrome_palette(*this);
    if (m_sidebar_layout.has_value() && m_sidebar_layout->vertical_tabs_enabled)
        return Theme::chrome(palette).sidebar_background();
    return ChromeStyle::chrome_tab_strip_background(palette);
}

void BrowserWindow::update_window_border()
{
#if defined(AK_OS_WINDOWS)
    // A minimized window lies far off the screen, so it would seem to hang far past the work area. It keeps the margins
    // it had.
    if (isMinimized())
        return;
#endif
    auto draw_border = should_draw_window_border();

    // The rectangular contents must fit inside the inner edge of the rounded outline. Child widgets paint after us,
    // and native page surfaces on Wayland are not clipped by the window mask.
    auto contents_inset = draw_border ? qCeil(WINDOW_CORNER_RADIUS - ((WINDOW_CORNER_RADIUS - 1) / AK::sqrt(2.0))) : 0;
    auto contents_margins = QMargins(contents_inset, contents_inset, contents_inset, contents_inset);
#if defined(AK_OS_WINDOWS)
    contents_margins += maximized_window_overhang();
#endif
    setContentsMargins(contents_margins);

    if (draw_border) {
        QPainterPath outline;
        outline.addRoundedRect(QRectF(rect()), WINDOW_CORNER_RADIUS, WINDOW_CORNER_RADIUS);
        setMask(QRegion(outline.toFillPolygon().toPolygon()));
    } else {
        clearMask();
    }

    update();
}

void BrowserWindow::paintEvent(QPaintEvent* event)
{
    QMainWindow::paintEvent(event);

    QPainter painter(this);
    if (!should_draw_window_border()) {
#if !defined(AK_OS_MACOS)
        painter.fillRect(rect(), window_background());
#endif
        return;
    }

    auto background = window_background();
    if (testAttribute(Qt::WA_OpaquePaintEvent))
        painter.fillRect(rect(), background);
    painter.setRenderHint(QPainter::Antialiasing);

    auto color = ChromeStyle::chrome_window_outline(Theme::chrome_palette(*this));
    painter.setPen(QPen(color, 1));
    painter.setBrush(background);
    painter.drawRoundedRect(QRectF(rect()).adjusted(0.5, 0.5, -0.5, -0.5), WINDOW_CORNER_RADIUS - 0.5, WINDOW_CORNER_RADIUS - 0.5);
}

void BrowserWindow::moveEvent(QMoveEvent* event)
{
    QWidget::moveEvent(event);

    for_each_tab([&](auto& tab) {
        tab.view().set_window_position({ x(), y() });
    });
    for_each_view_beside_a_page([&](auto& view) {
        view.set_window_position({ x(), y() });
    });

    report_session_window_geometry();
    report_window_to_hub();
}

void BrowserWindow::wheelEvent(QWheelEvent* event)
{
    if (!m_current_tab)
        return;

    if (wheel_event_scrolls_continuously(*event))
        return;

    if ((event->modifiers() & Qt::ControlModifier) != 0) {
        if (event->angleDelta().y() > 0)
            m_current_tab->view().zoom_in();
        else if (event->angleDelta().y() < 0)
            m_current_tab->view().zoom_out();
    }
}

void BrowserWindow::closeEvent(QCloseEvent* event)
{
    if (!is_closing_after_checks()) {
        event->ignore();
        request_window_close([](bool) { });
        return;
    }

    // Keep window values before a closing report can remove its last live tab from the Hub.
    RefPtr<SavedSessionValues> window_values;
    if (m_session_window_id.has_value() && m_is_private == WebView::IsPrivate::No)
        window_values = keep_session_values(hub_window_key(), true);

    // NB: The Hub hears that the window closes before its tabs do, so that it tells extensions why they closed.
    m_closing_for_hub = true;
    report_window_to_hub();

    Vector<Function<void()>> close_requests;
    for_each_tab([&](auto& tab) {
        close_requests.append(tab.prepare_for_window_close());
    });
    for (auto& close_request : close_requests)
        close_request();

    for_each_tab([](auto& tab) { tab.close_devtools_window(); });

    clear_resize_cursor();

    auto active_tab_index = m_window_close_active_tab_index.value_or(static_cast<i64>(max(m_tabs_container->current_index(), 0)));

    if (m_is_private == WebView::IsPrivate::No) {
        if (m_is_popup_window == IsPopupWindow::No) {
            Application::settings().set_window_settings({
                .position = Gfx::IntPoint { pos().x(), pos().y() },
                .size = Gfx::IntSize { width(), height() },
                .maximized = isMaximized(),
            });
        }
    }

    QObject::deleteLater();

    QMainWindow::closeEvent(event);

    if (event->isAccepted() && m_session_window_id.has_value()) {
        SessionStore::WindowClosing closing {
            .window_id = *m_session_window_id,
            .active_tab_index = active_tab_index,
            .closed_at = UnixDateTime::now(),
            .extension_values = AK::move(window_values),
        };
        for (int i = 0; i < m_tabs_container->count(); ++i) {
            auto* tab = m_tabs_container->tab(i);
            if (auto id = tab->session_tab_id(); id.has_value()) {
                if (auto values = keep_tab_values(*tab))
                    closing.tab_extension_values.set(*id, AK::move(values));
            }
        }
        if (auto result = session().window_closing(AK::move(closing)); result.is_error())
            dbgln("Unable to record the closing window in the session store: {}", result.error());
        for (int i = 0; i < m_tabs_container->count(); ++i)
            m_tabs_container->tab(i)->clear_session_tab_id();
        Application::the().update_reopen_recently_closed_actions();
        if (auto* hub = HubConnection::the_if_connected(); hub && is_private() == WebView::IsPrivate::No)
            hub->async_closed_sessions_changed();
    }
}

bool BrowserWindow::is_window_close_approved() const
{
    if (!m_window_close_approved)
        return false;
    for (int i = 0; i < m_tabs_container->count(); ++i) {
        if (!tab_at(i)->is_window_close_preflight_current())
            return false;
    }
    return true;
}

void BrowserWindow::raise_for_close_prompt()
{
    if (!m_window_close_coordinator.is_running())
        return;

    // A page's beforeunload prompt shows inside this window, which may sit behind other windows or in the Dock while a
    // close check asks it, so the window comes to the front first, where the user can see the prompt.
    bring_to_front();
}

Tab* BrowserWindow::tab_for_view(RemoteView const& view) const
{
    for (int index = 0; index < m_tabs_container->count(); ++index) {
        // A restored tab that hasn't loaded yet has no view, so it can't be the tab of this one.
        auto* tab = m_tabs_container->tab(index);
        if (tab && tab->is_loaded() && &tab->view() == &view)
            return tab;
    }
    return nullptr;
}

void BrowserWindow::report_activation_to_session_store()
{
    if (m_session_window_id.has_value())
        session().window_activated(*m_session_window_id);
}

void BrowserWindow::report_session_window_geometry()
{
    if (!m_session_window_id.has_value())
        return;

    // Entering full screen clears the maximized state, and the window then fills the screen — so the last report from
    // before it, with its normal rect and maximized flag, stands as the window's saved geometry.
    if (isFullScreen())
        return;

    // A maximized window keeps the geometry it had before, for when it's restored.
    auto rect = isMaximized() ? normalGeometry() : geometry();
    SessionWindowGeometry window_geometry {
        .x = rect.x(),
        .y = rect.y(),
        .width = rect.width(),
        .height = rect.height(),
        .maximized = isMaximized(),
    };
    session().window_geometry_changed(*m_session_window_id, window_geometry);
}

void BrowserWindow::request_close_preflight(Function<void(bool approved)> on_complete)
{
    if (m_window_close_coordinator.is_running())
        cancel_window_close_preflight();

    m_tab_close_operation.clear();
    m_window_close_active_tab_index = static_cast<i64>(max(m_tabs_container->current_index(), 0));
    m_window_close_original_active_tab = m_current_tab;
    auto rechecking = exchange(m_window_close_approved, false);

    Vector<QPointer<Tab>> tabs;
    if (m_current_tab)
        tabs.append(m_current_tab);
    for_each_tab([&](auto& tab) {
        tab.clear_close_decision_callback();
        if (&tab != m_current_tab)
            tabs.append(&tab);
    });

    Vector<WindowCloseCoordinator::Preflight> preflights;
    preflights.ensure_capacity(tabs.size());
    for (auto tab : tabs) {
        if (rechecking && tab->is_window_close_preflight_current())
            continue;
        preflights.append([this, tab](Function<void(bool)> on_complete) mutable {
            if (!tab) {
                on_complete(true);
                return;
            }

            auto index = tab_index(tab);
            if (index < 0) {
                on_complete(true);
                return;
            }

            // A page only prompts while it's shown, so only tabs whose pages listen for beforeunload are switched to.
            if (tab->is_loaded() && tab->view().needs_beforeunload_check())
                select_tab_for_close_check(*tab);
            tab->request_window_close_preflight([window = QPointer { this }, on_complete = AK::move(on_complete)](bool approved) {
                if (window)
                    on_complete(approved);
            });
        });
    }

    m_window_close_preflight_on_complete = AK::move(on_complete);

    auto weak_this = QPointer<BrowserWindow>(this);
    m_window_close_coordinator.start(
        AK::move(preflights),
        [weak_this] {
            if (!weak_this)
                return;
            weak_this->m_window_close_approved = true;
            auto on_complete = AK::move(weak_this->m_window_close_preflight_on_complete);
            if (auto* original_tab = weak_this->m_window_close_original_active_tab.data())
                weak_this->select_tab_for_close_check(*original_tab);
            on_complete(true);
        },
        [weak_this] {
            if (!weak_this)
                return;
            if (auto* original_tab = weak_this->m_window_close_original_active_tab.data())
                weak_this->select_tab_for_close_check(*original_tab);
            weak_this->m_window_close_active_tab_index.clear();
            weak_this->m_window_close_original_active_tab = nullptr;
            weak_this->for_each_tab([](auto& tab) {
                tab.cancel_window_close_preflight();
            });
            if (auto on_complete = AK::move(weak_this->m_window_close_preflight_on_complete))
                on_complete(false);
        });
}

void BrowserWindow::cancel_window_close_preflight()
{
    if (m_window_close_coordinator.is_running()) {
        m_window_close_coordinator.cancel();
        return;
    }

    if (!m_window_close_approved)
        return;

    if (auto* original_tab = m_window_close_original_active_tab.data())
        select_tab_for_close_check(*original_tab);
    m_window_close_approved = false;
    m_window_close_active_tab_index.clear();
    m_window_close_original_active_tab = nullptr;
    for_each_tab([](auto& tab) {
        tab.cancel_window_close_preflight();
    });
}

void BrowserWindow::on_tab_navigated_by_user(Tab& tab)
{
    // The user is moving on from the page that the background tabs were opened from.
    tab.start_batch_for_opened_tabs();
}

}
