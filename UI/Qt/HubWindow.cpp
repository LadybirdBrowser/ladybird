/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/TemporaryChange.h>
#include <AK/TypeCasts.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/HubWindow.h>
#include <UI/Qt/Popover.h>
#include <UI/Qt/RemoteDownloads.h>

#include <QApplication>
#include <QPointer>
#include <QScreen>
#include <QWidget>

namespace Ladybird {

void bring_window_to_front(QWidget& window)
{
    close_popups_of_other_windows(window);
    if (window.isMinimized())
        window.setWindowState(window.windowState() & ~Qt::WindowMinimized);
    window.raise();
    window.activateWindow();
}

void place_beside_browser_window_or_over_its_top_right_corner(QWidget& window, QWidget const& browser_window)
{
    auto browser_frame = browser_window.frameGeometry();
    auto window_size = window.size();
    auto screen = browser_window.screen()->availableGeometry();
    auto x = browser_frame.right() + GAP_BESIDE_BROWSER_WINDOW;
    if (x + window_size.width() > screen.right())
        x = browser_frame.left() - GAP_BESIDE_BROWSER_WINDOW - window_size.width();
    if (x < screen.left())
        x = browser_frame.right() - window_size.width() - GAP_BESIDE_BROWSER_WINDOW;
    window.move(x, browser_frame.top() + GAP_BESIDE_BROWSER_WINDOW);
}

HubWindow::HubWindow(QWidget& widget)
    : m_widget(widget)
{
    static u64 s_next_hub_window_key = 1;
    m_hub_window_key = s_next_hub_window_key++;
}

void HubWindow::set_title_preface(String const& prefix)
{
    if (m_title_preface == prefix)
        return;
    m_title_preface = prefix;
    title_preface_changed();
}

void HubWindow::set_window_rect(Optional<Web::DevicePixels> x, Optional<Web::DevicePixels> y, Optional<Web::DevicePixels> width, Optional<Web::DevicePixels> height)
{
    x = x.value_or(0);
    y = y.value_or(0);
    if (!width.has_value() || width.value() == 0)
        width = 800;
    if (!height.has_value() || height.value() == 0)
        height = 600;

    m_widget.setGeometry(x.value().value(), y.value().value(), width.value().value(), height.value().value());
}

bool HubWindow::is_last_window() const
{
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (widget != &m_widget && widget->isVisible() && is<HubWindow>(*widget))
            return false;
    }
    return true;
}

bool HubWindow::is_deciding_on_downloads() const
{
    return Application::the().is_deciding_on_downloads() && is_last_window();
}

Function<void()> HubWindow::prepare_to_stop_downloads_on_close()
{
    if (!RemoteDownloads::the().has_active_downloads() || !is_last_window())
        return [] { };
    QPointer window { &m_widget };
    auto stop_downloads = Application::the().prepare_to_stop_active_downloads(this);
    if (!stop_downloads)
        return {};
    // Another window can open while the user or a page is deciding.
    return [window, stop_downloads = move(stop_downloads)] {
        if (window && as<HubWindow>(*window).is_last_window())
            stop_downloads();
    };
}

void HubWindow::request_window_close(Function<void(bool)> on_complete)
{
    if (m_is_closing_individually || is_deciding_on_downloads() || !can_request_window_close()) {
        on_complete(false);
        return;
    }

    m_is_closing_individually = true;
    auto finish = [window = QPointer { &m_widget }, on_complete = move(on_complete)](bool closed) {
        if (window)
            as<HubWindow>(*window).m_is_closing_individually = false;
        on_complete(closed);
    };

    request_close_preflight([window = QPointer { &m_widget }, on_complete = move(finish)](bool approved) mutable {
        if (!approved || !window) {
            on_complete(!window);
            return;
        }

        // A page can agree inside closeEvent(). Qt ignores a nested close() until that event has returned.
        QMetaObject::invokeMethod(qApp, [window, on_complete = move(on_complete)]() mutable {
            if (window)
                as<HubWindow>(*window).finish_window_close(move(on_complete));
            else
                on_complete(true); }, Qt::QueuedConnection);
    });
}

void HubWindow::finish_window_close(Function<void(bool)> on_complete)
{
    if (!m_window_close_approved) {
        on_complete(false);
        return;
    }

    QPointer window { &m_widget };
    auto asks_about_downloads = RemoteDownloads::the().has_unresumable_downloads() && is_last_window();
    auto stop_downloads = prepare_to_stop_downloads_on_close();
    if (!window) {
        on_complete(true);
        return;
    }
    if (!stop_downloads) {
        cancel_window_close_preflight();
        on_complete(false);
        return;
    }
    auto close = [window, stop_downloads = move(stop_downloads), on_complete = move(on_complete)](bool approved) {
        if (window && approved)
            stop_downloads();
        on_complete(!window || (approved && as<HubWindow>(*window).close_after_checks()));
    };
    if (asks_about_downloads && !is_window_close_approved())
        request_close_preflight(move(close));
    else
        close(m_window_close_approved);
}

bool HubWindow::close_after_checks()
{
    TemporaryChange closing { m_is_closing_after_checks, true };
    return m_widget.close();
}

WebView::WindowReport HubWindow::report_without_tabs() const
{
    WebView::WindowReport report;
    report.window_key = m_hub_window_key;
    report.title_preface = m_title_preface;
    if (m_widget.isFullScreen())
        report.state = WebView::WindowState::Fullscreen;
    else if (m_widget.isMinimized())
        report.state = WebView::WindowState::Minimized;
    else if (m_widget.isMaximized())
        report.state = WebView::WindowState::Maximized;
    report.is_focused = m_widget.isActiveWindow();
    auto frame = m_widget.frameGeometry();
    report.bounds = { frame.x(), frame.y(), frame.width(), frame.height() };
    return report;
}

}
