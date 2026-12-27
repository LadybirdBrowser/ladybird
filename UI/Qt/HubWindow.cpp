/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/TypeCasts.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/HubWindow.h>
#include <UI/Qt/Popover.h>
#include <UI/Qt/RemoteDownloads.h>

#include <QApplication>
#include <QPointer>
#include <QWidget>

namespace Ladybird {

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

void HubWindow::bring_to_front()
{
    close_popups_of_other_windows(m_widget);
    if (m_widget.isMinimized())
        m_widget.setWindowState(m_widget.windowState() & ~Qt::WindowMinimized);
    m_widget.raise();
    m_widget.activateWindow();
}

Function<void()> HubWindow::prepare_to_stop_downloads_on_close()
{
    auto is_last_window = [window = QPointer { &m_widget }] {
        if (!window)
            return false;
        for (auto* widget : QApplication::topLevelWidgets()) {
            if (widget != window && widget->isVisible() && is<HubWindow>(*widget))
                return false;
        }
        return true;
    };
    if (!RemoteDownloads::the().has_active_downloads() || !is_last_window())
        return [] { };
    auto stop_downloads = Application::the().prepare_to_stop_active_downloads(&m_widget);
    if (!stop_downloads)
        return {};
    // Another window can open while the user or a page is deciding.
    return [is_last_window, stop_downloads = move(stop_downloads)] {
        if (is_last_window())
            stop_downloads();
    };
}

bool HubWindow::close_after_preflight()
{
    if (m_is_confirming_close || !is_window_close_approved())
        return false;

    // Another window may have closed, or a download started, while the pages were deciding.
    QPointer window { &m_widget };
    m_is_confirming_close = true;
    auto stop_downloads = prepare_to_stop_downloads_on_close();
    if (!window)
        return true;
    m_is_confirming_close = false;

    // The prompt runs an event loop in which a navigation can withdraw the approval.
    if (!is_window_close_approved())
        return false;
    if (!stop_downloads) {
        cancel_window_close_preflight();
        return false;
    }
    stop_downloads();
    return window->close();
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
