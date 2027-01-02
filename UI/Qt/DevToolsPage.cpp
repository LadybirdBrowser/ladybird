/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <LibURL/Parser.h>
#include <LibWebView/WebUI/ApplicationWebUI.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/DevToolsPage.h>
#include <UI/Qt/DevToolsPane.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/Tab.h>

namespace Ladybird {

static StringView dock_side_to_string(WebView::DevToolsSide side)
{
    switch (side) {
    case WebView::DevToolsSide::Right:
        return "right"sv;
    case WebView::DevToolsSide::Bottom:
        return "bottom"sv;
    case WebView::DevToolsSide::Left:
        return "left"sv;
    }
    VERIFY_NOT_REACHED();
}

static Optional<WebView::DevToolsSide> dock_side_from_string(StringView side)
{
    if (side == "right"sv)
        return WebView::DevToolsSide::Right;
    if (side == "bottom"sv)
        return WebView::DevToolsSide::Bottom;
    if (side == "left"sv)
        return WebView::DevToolsSide::Left;
    return {};
}

DevToolsPage::DevToolsPage(u64 web_ui_id, DevToolsPane* pane)
    : WebUIPage(web_ui_id)
    , m_pane(pane)
{
    if (m_pane)
        m_pane->page_did_open(*this);
    else
        send_message("no-tab"_string, {});
}

DevToolsPage::~DevToolsPage()
{
    if (m_pane)
        m_pane->page_did_close(*this);
}

void DevToolsPage::attach(WebView::TakeOver take_over) const
{
    if (auto* hub = HubConnection::the_if_connected())
        hub->async_attach_devtools(web_ui_id(), take_over);
}

void DevToolsPage::send_dock_state(String const& saved_settings) const
{
    JsonObject data;
    data.set("side"sv, dock_side_to_string(m_pane->side()));
    data.set("isInWindow"sv, !m_pane->is_docked());
    data.set("isPrivate"sv, m_pane->tab().browser_window().is_private() == WebView::IsPrivate::Yes);
    if (!saved_settings.is_empty())
        data.set("settings"sv, saved_settings);
    send_message("dock-state"_string, move(data));
}

void DevToolsPage::send_show_panel(StringView panel) const
{
    JsonObject data;
    data.set("panel"sv, panel);
    send_message("show-panel"_string, move(data));
}

void DevToolsPage::send_start_picker() const
{
    send_message("start-picker"_string, {});
}

void DevToolsPage::send_debugger_command(StringView command) const
{
    JsonObject data;
    data.set("command"sv, command);
    send_message("debugger-command"_string, move(data));
}

// An address can come from the inspected page, so it opens only what a link in a web page could, and only as the user
// clicks it.
void DevToolsPage::open_url(StringView address) const
{
    auto url = URL::Parser::basic_parse(address);
    if (!url.has_value() || !url->scheme().is_one_of("http"sv, "https"sv) || !consume_user_activation())
        return;
    m_pane->tab().browser_window().new_tab_from_url(*url, Web::HTML::ActivateTab::Yes, BrowserWindow::TabLocation::after_current_tab());
    if (!m_pane->is_docked())
        m_pane->tab().browser_window().bring_to_front();
}

// The tools of every tab move to the place, so this happens only as the user clicks it.
void DevToolsPage::set_dock_side(StringView place) const
{
    if (!consume_user_activation())
        return;
    auto was_docked = m_pane->is_docked();
    if (place == "window"sv)
        DevToolsPane::move_all_to_windows();
    else if (auto side = dock_side_from_string(place); side.has_value())
        DevToolsPane::set_side_of_all(*side);
    if (was_docked != m_pane->is_docked())
        m_pane->bring_to_front();
}

void DevToolsPage::received_message(String const& name, JsonValue const& data)
{
    if (!m_pane || m_pane->is_closing())
        return;

    auto string_member = [&](StringView key) -> Optional<String const&> {
        return data.is_object() ? data.as_object().get_string(key) : Optional<String const&> {};
    };

    if (name == "set-dock-side"sv) {
        if (auto side = string_member("side"sv); side.has_value())
            set_dock_side(*side);
    } else if (name == "close"sv) {
        m_pane->tab().close_devtools();
    } else if (name == "open-url"sv) {
        if (auto url = string_member("url"sv); url.has_value())
            open_url(*url);
    } else if (name == "take-over"sv) {
        // NB: This ends the session of another tool, so only the user may ask for it.
        if (consume_user_activation())
            attach(WebView::TakeOver::Yes);
    } else if (name == "panel-shown"sv) {
        if (auto panel = string_member("panel"sv); panel.has_value())
            m_pane->did_show_panel(*panel);
    } else if (name == "save-settings"sv) {
        // NB: The page has no storage of its own.
        if (auto settings = string_member("settings"sv); settings.has_value())
            m_pane->save_page_settings(*settings);
    } else if (name == "paused"sv) {
        if (data.is_object())
            m_pane->tab().set_is_paused_in_debugger(data.as_object().get_bool("paused"sv).value_or(false));
    } else if (name == "focus-page"sv) {
        if (consume_user_activation())
            m_pane->give_focus_to_page();
    }
}

}
