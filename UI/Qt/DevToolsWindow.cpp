/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/TypeCasts.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/DevToolsPane.h>
#include <UI/Qt/DevToolsWindow.h>
#include <UI/Qt/HubWindow.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/Tab.h>
#include <UI/Qt/Theme.h>
#include <UI/Qt/WebContentView.h>
#include <UI/Qt/WindowScreenObserver.h>

#include <QApplication>
#include <QCloseEvent>
#include <QScreen>
#include <QVBoxLayout>

namespace Ladybird {

static constexpr QSize DEFAULT_SIZE { 960, 680 };
static constexpr QSize MINIMUM_SIZE { 400, 240 };
// Narrower than this, the window opens over the browser window rather than beside it.
static constexpr int MINIMUM_WIDTH_BESIDE_BROWSER_WINDOW = 480;

DevToolsWindow::DevToolsWindow(DevToolsPane& pane, Tab& tab)
    : m_pane(&pane)
{
    auto& browser_window = tab.browser_window();
    // The tools alone do not keep the browser running.
    setAttribute(Qt::WA_QuitOnClose, false);
    if (browser_window.is_private() == WebView::IsPrivate::Yes)
        Theme::mark_private_window(*this);
    setWindowIcon(browser_window.windowIcon());
    setMinimumSize(MINIMUM_SIZE);
    setAutoFillBackground(true);
    auto* layout = new QVBoxLayout(this);
    layout->setContentsMargins(0, 0, 0, 0);
    layout->setSpacing(0);

    place();

    m_screen_observer = new WindowScreenObserver(*this);
    m_screen_observer->on_device_pixel_ratio_change = [this] { update_view_of_pane(); };
    m_screen_observer->on_display_metadata_change = [this] { update_view_of_pane(); };

    update_title(tab.title());
    connect(&tab, &Tab::title_changed, this, [this](int, QString const& title) { update_title(title); });
    Application::the().add_devtools_window_actions(*this);
}

DevToolsWindow::~DevToolsWindow() = default;

DevToolsWindow* DevToolsWindow::active()
{
    auto* window = as_if<DevToolsWindow>(QApplication::activeWindow());
    return window && window->m_pane ? window : nullptr;
}

Tab& DevToolsWindow::tab() const
{
    return m_pane->tab();
}

void DevToolsWindow::place()
{
    auto const& settings = Application::settings().devtools_window_settings();
    if (settings.position.has_value()) {
        QRect rect { settings.position->x(), settings.position->y(), settings.size.width(), settings.size.height() };
        rect = BrowserWindow::rect_fitted_into_its_screen(rect);
        // The tools of each tab remember the same place.
        for (auto* widget : QApplication::topLevelWidgets()) {
            if (widget != this && widget->isVisible() && is<DevToolsWindow>(*widget) && widget->pos() == rect.topLeft())
                rect = BrowserWindow::rect_fitted_into_its_screen(rect.translated(NEW_WINDOW_CASCADE_OFFSET, NEW_WINDOW_CASCADE_OFFSET));
        }
        move(rect.topLeft());
        resize(rect.size());
        m_opens_maximized = settings.maximized;
        return;
    }

    auto& browser_window = tab().browser_window();
    auto frame = browser_window.frameGeometry();
    auto screen = browser_window.screen()->availableGeometry();
    auto room = max(screen.right() - frame.right(), frame.left() - screen.left()) - 2 * GAP_BESIDE_BROWSER_WINDOW;
    auto size = DEFAULT_SIZE.boundedTo(screen.size());
    if (room >= MINIMUM_WIDTH_BESIDE_BROWSER_WINDOW)
        size.setWidth(min(size.width(), room));
    resize(size);
    place_beside_browser_window_or_over_its_top_right_corner(*this, browser_window);
    move(BrowserWindow::rect_fitted_into({ pos(), size }, screen).topLeft());
}

void DevToolsWindow::save_geometry() const
{
    // NB: A private window leaves no trace in the settings, as BrowserWindow has it.
    if (!m_was_shown || tab().browser_window().is_private() == WebView::IsPrivate::Yes)
        return;
    auto position = pos();
    auto size = this->size();
    if (isMaximized() || isFullScreen()) {
        auto normal = normalGeometry();
        position = normal.topLeft() - m_size_of_frame_at_top_left;
        size = normal.size();
    }
    Application::settings().set_devtools_window_settings({
        .position = Gfx::IntPoint { position.x(), position.y() },
        .size = Gfx::IntSize { size.width(), size.height() },
        .maximized = isMaximized(),
    });
}

void DevToolsWindow::show_pane()
{
    layout()->addWidget(m_pane);
    m_pane->show();
    update_view_of_pane();
}

// NB: This can be running for something that happened in the window.
void DevToolsWindow::release_pane()
{
    if (!m_pane)
        return;
    save_geometry();
    m_pane = nullptr;
    hide();
    deleteLater();
}

void DevToolsWindow::update_title(QString const& page_title)
{
    auto title = page_title.isEmpty() ? QStringLiteral("Developer Tools") : QStringLiteral("Developer Tools - %1").arg(page_title);
    if (m_pane && tab().browser_window().is_private() == WebView::IsPrivate::Yes)
        title += QStringLiteral(" (Private)");
    setWindowTitle(title);
}

void DevToolsWindow::update_chrome_style()
{
    setPalette(m_pane->palette());
}

void DevToolsWindow::update_view(WebContentView& view) const
{
    view.set_window_position({ x(), y() });
    view.set_window_size({ width(), height() });
    view.set_device_pixel_ratio(m_screen_observer->device_pixel_ratio());
    view.set_display_metadata(m_screen_observer->display_id(), m_screen_observer->refresh_rate(), m_screen_observer->high_dynamic_range_headroom());
}

void DevToolsWindow::update_view_of_pane() const
{
    if (m_pane && m_pane->view())
        update_view(*m_pane->view());
}

bool DevToolsWindow::event(QEvent* event)
{
    if (event->type() == QEvent::Show && !event->spontaneous()) {
        m_was_shown = true;
        if (exchange(m_opens_maximized, false))
            setWindowState(windowState() | Qt::WindowMaximized);
    } else if (event->type() == QEvent::WindowActivate && m_pane) {
        Application::the().set_active_window(tab().browser_window());
        Application::the().report_active_view();
    }
    return QWidget::event(event);
}

void DevToolsWindow::closeEvent(QCloseEvent* event)
{
    event->accept();
    if (m_pane)
        tab().close_devtools();
}

void DevToolsWindow::moveEvent(QMoveEvent* event)
{
    QWidget::moveEvent(event);
    if (m_pane && m_pane->view())
        m_pane->view()->set_window_position({ x(), y() });
}

void DevToolsWindow::resizeEvent(QResizeEvent* event)
{
    QWidget::resizeEvent(event);
    if (auto size_of_frame = geometry().topLeft() - frameGeometry().topLeft(); !size_of_frame.isNull())
        m_size_of_frame_at_top_left = size_of_frame;
    if (m_pane && m_pane->view())
        m_pane->view()->set_window_size({ width(), height() });
}

}
