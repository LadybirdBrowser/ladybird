/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Optional.h>
#include <LibWebCommon/PixelUnits.h>
#include <LibWebView/ExtensionTabs.h>

class QWidget;

namespace Ladybird {

// A window that reports its tabs to the Hub, from which extensions see it: a browser window, or the window of a page
// that an extension opened in one of its own.
class HubWindow {
public:
    virtual ~HubWindow() = default;

    QWidget& widget() { return m_widget; }

    // The window's name in its reports to the Hub.
    u64 hub_window_key() const { return m_hub_window_key; }
    void set_title_preface(String const&);

    void set_window_rect(Optional<Web::DevicePixels> x, Optional<Web::DevicePixels> y, Optional<Web::DevicePixels> width, Optional<Web::DevicePixels> height);
    // Unminimizes, raises and activates the window, so the user sees it in front.
    void bring_to_front();

    // Ask about downloads now and stop them only once the close is certain.
    // An empty function means the user declined.
    Function<void()> prepare_to_stop_downloads_on_close();
    // Asks every page of the window if the window may close, without closing it, and reports the answer.
    virtual void request_close_preflight(Function<void(bool approved)> on_complete) = 0;
    virtual void cancel_window_close_preflight() = 0;
    virtual bool is_window_close_approved() const = 0;
    // Only the caller that checked both the pages and the downloads can finish the close.
    bool close_after_checks();
    // Close just this window, asking about downloads if it is now the last one.
    virtual void request_window_close(Function<void(bool closed)> on_complete) = 0;

protected:
    explicit HubWindow(QWidget&);
    bool is_closing_after_checks() const { return m_is_closing_after_checks; }
    String const& title_preface() const { return m_title_preface; }
    virtual void title_preface_changed() = 0;

    // What the Hub is told of the window itself, to which the window adds its tabs.
    WebView::WindowReport report_without_tabs() const;

private:
    QWidget& m_widget;
    bool m_is_closing_after_checks { false };
    u64 m_hub_window_key { 0 };
    String m_title_preface;
};

}
