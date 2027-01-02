/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWebView/Settings.h>
#include <UI/Qt/WebUIPage.h>

#include <QPointer>

namespace Ladybird {

class DevToolsPane;

// The page that shows the developer tools of a tab, in the pane beside the page of that tab.
class DevToolsPage final : public WebUIPage {
public:
    AK_ALLOC_WITH_KMALLOC;

    // NB: There is no pane for a page that the user opened by its address, which has no tab to inspect.
    DevToolsPage(u64 web_ui_id, DevToolsPane*);
    virtual ~DevToolsPage() override;

    u64 id() const { return web_ui_id(); }

    void attach(WebView::TakeOver) const;
    void send_dock_state(WebView::DevToolsSide, String const& saved_settings = {}) const;
    void send_show_panel(StringView panel) const;
    void send_start_picker() const;
    void send_debugger_command(StringView command) const;

private:
    virtual void received_message(String const& name, JsonValue const& data) override;

    void open_url(StringView) const;

    QPointer<DevToolsPane> m_pane;
};

}
