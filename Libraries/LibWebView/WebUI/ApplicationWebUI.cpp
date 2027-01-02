/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/NeverDestroyed.h>
#include <LibDevTools/DevToolsServer.h>
#include <LibWebView/Application.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebUI/ApplicationWebUI.h>

namespace WebView {

static ApplicationWebUI::Callbacks& callbacks()
{
    static NeverDestroyed<ApplicationWebUI::Callbacks> s_callbacks;
    return *s_callbacks;
}

static HashMap<u64, ApplicationWebUI*>& web_uis()
{
    static NeverDestroyed<HashMap<u64, ApplicationWebUI*>> s_web_uis;
    return *s_web_uis;
}

static u64 s_next_id { 1 };

static constexpr auto s_developer_tools_host = "devtools"sv;

void ApplicationWebUI::set_callbacks(Callbacks callbacks)
{
    ::WebView::callbacks() = move(callbacks);
}

ApplicationWebUI* ApplicationWebUI::find(u64 id)
{
    return web_uis().get(id).value_or(nullptr);
}

ApplicationWebUI::~ApplicationWebUI()
{
    detach_devtools();
    web_uis().remove(m_id);
    if (callbacks().on_close)
        callbacks().on_close(m_id);
}

void ApplicationWebUI::register_interfaces()
{
    m_id = s_next_id++;
    web_uis().set(m_id, this);
    auto* page = client().page(page_id());
    if (page && callbacks().on_open)
        callbacks().on_open(m_id, page->view().view_id(), host(), client().is_private());
}

void ApplicationWebUI::received_message(String name, JsonValue data)
{
    if (host() == s_developer_tools_host && name.bytes_as_string_view().is_one_of("packet"sv, "packets-received"sv)) {
        // NB: The page can still have sent some of these when its session ended.
        if (!m_devtools_session.has_value())
            return;
        auto& server = Application::the().devtools_server();
        if (name == "packet"sv && data.is_string())
            server.receive(*m_devtools_session, data.as_string());
        else if (auto count = data.get_u64(); name == "packets-received"sv && count.has_value())
            server.packets_received(*m_devtools_session, *count);
        else
            server.close_session(*m_devtools_session, DevTools::CloseReason::InvalidPacket);
        return;
    }

    if (has_client() && callbacks().on_message)
        callbacks().on_message(m_id, move(name), move(data));
}

bool ApplicationWebUI::consume_user_activation()
{
    if (!has_client())
        return false;
    auto* page = client().page(page_id());
    return page && page->consume_transient_user_activation();
}

// Everything here comes from what the UI made, and not from what the page says: a view that the UI opened for a tab.
Optional<ViewImplementation&> ApplicationWebUI::tab_to_inspect() const
{
    if (host() != s_developer_tools_host || !has_client())
        return {};
    auto const* page = client().page(page_id());
    if (!page || !page->is_open() || !page->displays_tab() || page->web_ui().ptr() != this)
        return {};

    auto const& view = page->view();
    if (!view.owner_view_id().has_value())
        return {};
    auto tab = ViewImplementation::find_view_by_id(*view.owner_view_id());
    if (!tab.has_value() || tab->owner_view_id().has_value() || &tab->session() != &view.session())
        return {};
    return tab;
}

bool ApplicationWebUI::attach_devtools(TakeOver take_over)
{
    auto tab = tab_to_inspect();
    if (!tab.has_value()) {
        dbgln("Not letting a page inspect a tab, as it does not show the developer tools of one");
        return false;
    }
    auto tab_id = tab->view_id();

    detach_devtools();
    auto& server = Application::the().devtools_server();
    if (take_over == TakeOver::Yes)
        server.take_over(tab_id);

    auto attachment = ++m_devtools_attachment;
    m_devtools_session = server.open_session(tab_id,
        {
            .on_packet = [id = m_id, attachment](StringView packet) {
                if (auto* web_ui = find(id); web_ui && web_ui->m_devtools_attachment == attachment)
                    web_ui->send_to_page("packet"_string, String::from_utf8_without_validation(packet.bytes())); },
            .on_close = [id = m_id, attachment](DevTools::CloseReason reason) {
                auto* web_ui = find(id);
                if (!web_ui || web_ui->m_devtools_attachment != attachment)
                    return;
                web_ui->m_devtools_session.clear();

                switch (reason) {
                case DevTools::CloseReason::ClientClosed:
                case DevTools::CloseReason::ServerClosed:
                    return;
                case DevTools::CloseReason::InvalidPacket:
                    return web_ui->did_lose_devtools(DevToolsDetachReason::InvalidPacket);
                case DevTools::CloseReason::TooMuchData:
                    return web_ui->did_lose_devtools(DevToolsDetachReason::TooMuchData);
                case DevTools::CloseReason::TakenOver:
                    return web_ui->did_lose_devtools(DevToolsDetachReason::TakenOver);
                case DevTools::CloseReason::TabClosed:
                    return web_ui->did_lose_devtools(DevToolsDetachReason::TabClosed);
                case DevTools::CloseReason::TargetBecamePrivileged:
                    return web_ui->did_lose_devtools(DevToolsDetachReason::TargetBecamePrivileged);
                }
                VERIFY_NOT_REACHED(); },
        });
    return true;
}

void ApplicationWebUI::bring_devtools_to_front(u64 inspected_view_id)
{
    if (!callbacks().on_bring_devtools_to_front)
        return;
    auto session = Application::the().devtools_server().session_inspecting(inspected_view_id);
    if (!session.has_value())
        return;
    for (auto const& [id, web_ui] : web_uis()) {
        if (web_ui->m_devtools_session == session) {
            callbacks().on_bring_devtools_to_front(id);
            return;
        }
    }
}

void ApplicationWebUI::detach_devtools()
{
    if (auto session = exchange(m_devtools_session, {}); session.has_value())
        Application::the().devtools_server().close_session(*session, DevTools::CloseReason::ClientClosed);
}

void ApplicationWebUI::did_lose_devtools(DevToolsDetachReason reason)
{
    if (callbacks().on_devtools_detached)
        callbacks().on_devtools_detached(m_id, reason);
}

void ApplicationWebUI::send_to_page(String const& name, JsonValue const& data)
{
    if (has_client())
        async_send_message(name, data);
}

}
