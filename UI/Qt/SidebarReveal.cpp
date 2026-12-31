/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebView/Settings.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/Popover.h>
#include <UI/Qt/SidebarReveal.h>

#include <QAction>
#include <QApplication>
#include <QCursor>
#include <QDropEvent>
#include <QEvent>
#include <QMainWindow>
#include <QMenu>
#include <QMenuBar>
#include <QMouseEvent>
#include <QTimer>
#include <QWidget>
#include <QWindow>

namespace Ladybird {

// Where the sidebar hides completely, the pointer has to come this close to the window's edge, so that what a page has
// beside it stays in reach.
static constexpr int REVEAL_ZONE_WIDTH = 8;
// A pointer thrown at the edge of a window that is not at the edge of the screen ends up a little outside of it.
static constexpr int ROOM_OUTSIDE_WINDOW = 24;
// The pointer can stray this far from the sidebar without the sidebar leaving.
static constexpr int CONCEAL_MARGIN = 16;
// Not everything that keeps the sidebar in use tells when it ends, such as a menu that closes.
static constexpr int USE_POLL_INTERVAL_MS = 100;

// A Wayland compositor takes the pointer from the window soon after it is asked to move or resize it.
static constexpr int WINDOW_DRAG_START_MS = 500;

// A Wayland client only knows where the pointer is while it is over one of the client's windows.
static bool pointer_is_only_known_over_windows()
{
    static bool const is_wayland = QGuiApplication::platformName().startsWith(QStringLiteral("wayland"));
    return is_wayland;
}

SidebarReveal::SidebarReveal(QWidget& area, QWidget& sidebar, Function<bool(QWidget const&)> is_in_sidebar)
    : QObject(&area)
    , m_area(area)
    , m_sidebar(sidebar)
    , m_is_in_sidebar(AK::move(is_in_sidebar))
{
    m_reveal_timer = new QTimer(this);
    m_reveal_timer->setSingleShot(true);
    m_reveal_timer->setTimerType(Qt::PreciseTimer);
    connect(m_reveal_timer, &QTimer::timeout, this, [this] {
        if (pointer_can_reveal_sidebar())
            reveal(Animate::Yes);
    });

    m_use_poll_timer = new QTimer(this);
    m_use_poll_timer->setInterval(USE_POLL_INTERVAL_MS);
    connect(m_use_poll_timer, &QTimer::timeout, this, &SidebarReveal::update_conceal_timer);

    m_conceal_timer = new QTimer(this);
    m_conceal_timer->setSingleShot(true);
    connect(m_conceal_timer, &QTimer::timeout, this, [this] {
        if (!is_in_use())
            conceal();
    });

    connect(qApp, &QApplication::focusChanged, this, [this](QWidget*, QWidget* now) {
        if (m_enabled && !m_revealed && now && m_is_in_sidebar(*now))
            reveal(Animate::Yes);
    });
}

void SidebarReveal::set_concealed_sidebar(Side side, int width)
{
    m_side = side;
    m_concealed_width = width;
}

void SidebarReveal::set_enabled(bool enabled)
{
    if (m_enabled == enabled)
        return;
    m_enabled = enabled;
    m_revealed = enabled && m_held;
    m_left_on_its_own = false;
    m_last_pointer_position.clear();
    m_reveal_timer->stop();
    m_use_poll_timer->stop();
    m_conceal_timer->stop();
    if (enabled)
        qApp->installEventFilter(this);
    else
        qApp->removeEventFilter(this);
}

void SidebarReveal::reveal(Animate animate)
{
    if (!m_enabled || (m_revealed && animate == Animate::Yes))
        return;
    m_revealed = true;
    m_reveal_timer->stop();
    m_conceal_timer->stop();
    if (!m_held)
        m_use_poll_timer->start();
    if (on_change)
        on_change(animate);
}

void SidebarReveal::set_held(bool held)
{
    if (m_held == held)
        return;
    m_held = held;
    if (!m_enabled)
        return;

    if (!m_held) {
        m_use_poll_timer->start();
        return;
    }
    m_use_poll_timer->stop();
    m_conceal_timer->stop();
    reveal(Animate::Yes);
}

void SidebarReveal::window_drag_started()
{
    m_window_drag_takes_pointer.setRemainingTime(WINDOW_DRAG_START_MS);
}

void SidebarReveal::conceal()
{
    m_revealed = false;
    m_left_on_its_own = true;
    m_use_poll_timer->stop();
    if (on_change)
        on_change(Animate::Yes);
}

bool SidebarReveal::event_is_for_this_window(QObject* watched) const
{
    // The pointer's events go to the windows first, which see it wherever the widgets under it don't track it.
    auto* event_window = qobject_cast<QWindow*>(watched);
    if (!event_window)
        return false;
    while (event_window->parent())
        event_window = event_window->parent();
    return event_window == m_area.window()->windowHandle();
}

bool SidebarReveal::eventFilter(QObject* watched, QEvent* event)
{
    switch (event->type()) {
    // The pointer can enter the window at the edge and stop there, which not every platform follows up with a move.
    case QEvent::Enter:
        if (event_is_for_this_window(watched)) {
            auto const& enter_event = *static_cast<QEnterEvent*>(event);
            pointer_moved(enter_event.globalPosition().toPoint(), QApplication::mouseButtons() != Qt::NoButton);
        }
        break;
    case QEvent::MouseMove:
        if (event_is_for_this_window(watched)) {
            auto const& mouse_event = *static_cast<QMouseEvent*>(event);
            pointer_moved(mouse_event.globalPosition().toPoint(), mouse_event.buttons() != Qt::NoButton);
        }
        break;
    // A press at the edge is meant for what is there now, which the sidebar would cover.
    case QEvent::MouseButtonPress:
        if (event_is_for_this_window(watched))
            m_reveal_timer->stop();
        break;
    // Something dragged to the edge, such as a tab of another window, can be dropped in the sidebar.
    case QEvent::DragEnter:
    case QEvent::DragMove:
        if (event_is_for_this_window(watched)) {
            auto const& drag_event = *static_cast<QDropEvent*>(event);
            pointer_moved(static_cast<QWindow*>(watched)->mapToGlobal(drag_event.position()).toPoint(), false);
        }
        break;
    case QEvent::Leave:
    case QEvent::DragLeave:
        if (event_is_for_this_window(watched)) {
            if (!pointer_is_only_known_over_windows()) {
                pointer_moved(QCursor::pos(), QApplication::mouseButtons() != Qt::NoButton);
            } else if (m_window_drag_takes_pointer.hasExpired()) {
                pointer_moved({}, false);
            } else {
                // The window goes along with the pointer, which stays where it is in it. It enters the window again once
                // the drag is over.
                m_window_drag_takes_pointer.setRemainingTime(0);
            }
        }
        break;
    default:
        break;
    }
    return false;
}

void SidebarReveal::pointer_moved(Optional<QPoint> global_position, bool button_is_down)
{
    m_last_pointer_position = global_position;
    if (m_revealed) {
        if (!m_held)
            update_conceal_timer();
        return;
    }
    if (!button_is_down && pointer_caught_leaving_sidebar()) {
        reveal(Animate::Yes);
        return;
    }
    // A press that is dragged to the edge, such as a text selection, isn't headed for the sidebar.
    if (button_is_down || !pointer_can_reveal_sidebar()) {
        m_reveal_timer->stop();
        return;
    }
    if (!m_reveal_timer->isActive())
        m_reveal_timer->start(Application::settings().config_variable_as_integer<int>(WebView::ConfigVariableID::VerticalTabsHoverExpandDelay));
}

Optional<QPoint> SidebarReveal::pointer_position() const
{
    if (pointer_is_only_known_over_windows())
        return m_last_pointer_position;
    return QCursor::pos();
}

bool SidebarReveal::pointer_is_within(int width) const
{
    auto position = pointer_position();
    if (!position.has_value())
        return false;
    QRect zone { -ROOM_OUTSIDE_WINDOW, m_sidebar.y(), ROOM_OUTSIDE_WINDOW + width, m_sidebar.height() };
    if (m_side == Side::Right)
        zone.moveLeft(m_area.width() - width);
    return zone.contains(m_area.mapFromGlobal(*position));
}

int SidebarReveal::reveal_zone_width() const
{
    return max(REVEAL_ZONE_WIDTH, m_concealed_width);
}

bool SidebarReveal::pointer_can_reveal_sidebar() const
{
    // What is left of the sidebar can have a menu open, which would lose its place next to the button it opened from.
    if (m_concealed_width > 0 && QApplication::activePopupWidget())
        return false;
    return pointer_is_within(reveal_zone_width());
}

// The pointer can return to the sidebar while it is on its way out. It is also still over the sidebar when the user hides
// it with its own button, which must not bring it back.
bool SidebarReveal::pointer_caught_leaving_sidebar() const
{
    auto visible_width = m_side == Side::Right ? m_area.width() - m_sidebar.x() : m_sidebar.x() + m_sidebar.width();
    return m_left_on_its_own && visible_width > m_concealed_width && pointer_is_within(visible_width);
}

bool SidebarReveal::is_in_use() const
{
    // The pointer can leave the sidebar with a button held down, such as while it resizes the sidebar.
    if (QApplication::mouseButtons() != Qt::NoButton || pointer_is_within(m_sidebar.width() + CONCEAL_MARGIN))
        return true;
    if (auto* focus_widget = QApplication::focusWidget(); focus_widget && m_is_in_sidebar(*focus_widget))
        return true;

    // Menus and popovers are windows of their own, so QWidget::isAncestorOf() does not follow them back to this one.
    auto belongs_to_this_window = [&](QWidget const* widget) {
        for (; widget; widget = widget->parentWidget()) {
            if (widget == m_area.window())
                return true;
        }
        return false;
    };
    if (belongs_to_this_window(QApplication::activePopupWidget()))
        return true;

    // The active popup is not always enough to go by. A popover that leaves the input to the window, such as a permission
    // prompt, is not one. The application's own menus, such as History, are shared by every window and belong to none, but
    // the Ladybird menu that they open from belongs to its window, and stays open along with them.
    for (auto const* widget : QApplication::topLevelWidgets()) {
        if (widget->isVisible() && (is<Popover>(*widget) || is<QMenu>(*widget)) && belongs_to_this_window(widget))
            return true;
    }

    // The menu bar holds the shared menus as well, with no other menu around them.
    auto const* main_window = qobject_cast<QMainWindow const*>(m_area.window());
    auto const* menu_bar = main_window ? qobject_cast<QMenuBar const*>(main_window->menuWidget()) : nullptr;
    auto const* active_action = menu_bar ? menu_bar->activeAction() : nullptr;
    return active_action && active_action->menu() && active_action->menu()->isVisible();
}

void SidebarReveal::update_conceal_timer()
{
    if (is_in_use())
        m_conceal_timer->stop();
    else if (!m_conceal_timer->isActive())
        m_conceal_timer->start(Application::settings().config_variable_as_integer<int>(WebView::ConfigVariableID::VerticalTabsHoverCollapseDelay));
}

}
