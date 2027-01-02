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

// How far a window is from the one that it opens beside, and from one that it would hide.
inline constexpr int GAP_BESIDE_BROWSER_WINDOW = 12;
inline constexpr int NEW_WINDOW_CASCADE_OFFSET = 32;

// Unminimizes, raises and activates the window, so the user sees it in front.
void bring_window_to_front(QWidget&);
void place_beside_browser_window_or_over_its_top_right_corner(QWidget& window, QWidget const& browser_window);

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
    void bring_to_front() { bring_window_to_front(m_widget); }

    // Ask about downloads now and stop them only once the close is certain.
    // An empty function means the user declined.
    Function<void()> prepare_to_stop_downloads_on_close();
    // Asks every page of the window if the window may close, without closing it, and reports the answer.
    virtual void request_close_preflight(Function<void(bool approved)> on_complete) = 0;
    virtual void cancel_window_close_preflight() = 0;
    bool has_agreed_to_close() const { return m_window_close_approved; }
    virtual bool is_window_close_approved() const = 0;
    bool is_deciding_on_downloads() const;
    // Only the caller that checked both the pages and the downloads can finish the close.
    bool close_after_checks();
    // Close just this window, asking about downloads if it is now the last one.
    void request_window_close(Function<void(bool closed)> on_complete);
    bool is_closing_individually() const { return m_is_closing_individually; }

protected:
    explicit HubWindow(QWidget&);
    bool is_last_window() const;
    bool m_window_close_approved { false };
    virtual bool can_request_window_close() const = 0;
    bool is_closing_after_checks() const { return m_is_closing_after_checks; }
    String const& title_preface() const { return m_title_preface; }
    virtual void title_preface_changed() = 0;

    // What the Hub is told of the window itself, to which the window adds its tabs.
    WebView::WindowReport report_without_tabs() const;

private:
    void finish_window_close(Function<void(bool)> on_complete);

    QWidget& m_widget;
    bool m_is_closing_individually { false };
    bool m_is_closing_after_checks { false };
    u64 m_hub_window_key { 0 };
    String m_title_preface;
};

}
