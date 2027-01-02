/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Hub/Application.h>
#include <Hub/ConnectionFromUI.h>
#include <Hub/HubCalls.h>
#include <Hub/HubRustFFI.h>
#include <Hub/Proxies.h>
#include <LibWebView/ExtensionIdle.h>
#include <LibWebView/ExtensionOmnibox.h>
#include <LibWebView/ExtensionPlaces.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ExtensionTheme.h>
#include <LibWebView/GamepadManager.h>
#include <LibWebView/Settings.h>
#include <LibWebView/TabPerformanceMonitor.h>
#include <LibWebView/WebUI/ApplicationWebUI.h>

namespace Hub {

static ConnectionFromUI* s_the;

ConnectionFromUI::ConnectionFromUI(FFI::Service const& service)
    : m_service(service)
{
    s_the = this;

    WebView::ExtensionTabs::set_ui_window_request_handler([this](auto const& request, auto on_done) {
        FFI::async_window_request(m_service, request, m_extension_requests.track([on_done = move(on_done)](IPC::ReplyOr<Messages::HubClient::WindowRequestResponse> reply) {
            if (reply.is_error())
                return on_done("The browser window is gone"_string, {});
            on_done(reply.value().take_error(), reply.value().window_key());
        }));
    });
    WebView::ExtensionTabs::set_ui_tab_successor_handler([this](u64 tab_id, Optional<u64> successor_id) {
        send<Messages::HubClient::ViewSetTabSuccessor>(tab_id, successor_id);
    });
    WebView::ExtensionIdle::set_ui([this](auto on_done) { FFI::async_extension_idle_time(m_service, m_extension_requests.track(move(on_done))); });
    WebView::ExtensionOmnibox::set_ui({
        .set_default_suggestion = [this](u64 serial, String const& description) { send<Messages::HubClient::ExtensionDefaultSuggestionChanged>(serial, description); },
        .show_suggestions = [this](u64 view_id, u64 serial, u64 query_id, auto suggestions) { send<Messages::HubClient::ExtensionSuggestionsChanged>(view_id, serial, query_id, move(suggestions)); },
    });
    WebView::ExtensionTheme::set_ui([this](u64 window_key, String const& colors) {
        send<Messages::HubClient::ExtensionThemeChanged>(window_key, colors);
    });
    WebView::ExtensionPlaces::set_ui({
        .search_history = [this](auto const& search, auto on_done) { FFI::async_extension_history_search(m_service, search, m_extension_requests.track(move(on_done))); },
        .add_history_visit = [this](auto const& visit, auto on_done) { FFI::async_extension_add_history_visit(m_service, visit, m_extension_requests.track(move(on_done))); },
        .remove_history_entry = [this](auto const& url, auto on_done) { FFI::async_extension_remove_history_entry(m_service, url, m_extension_requests.track(move(on_done))); },
        .clear_history = [this](auto on_done) { FFI::async_extension_clear_history(m_service, m_extension_requests.track(move(on_done))); },
        .read_bookmarks = [this](auto on_done) { FFI::async_extension_bookmarks_read(m_service, m_extension_requests.track(move(on_done))); },
        .edit_bookmarks = [this](auto const& edit, auto on_done) { FFI::async_extension_bookmarks_edit(m_service, edit, m_extension_requests.track(move(on_done))); },
        .read_closed_sessions = [this](auto max_results, auto on_done) { FFI::async_extension_read_closed_sessions(m_service, max_results, m_extension_requests.track(move(on_done))); },
        .forget_closed_session = [this](auto source_window_key, auto closed_session_id, auto is_window, auto on_done) { FFI::async_extension_forget_closed_session(m_service, source_window_key, closed_session_id, is_window, m_extension_requests.track(move(on_done))); },
        .restore_closed_session = [this](auto closed_session_id, auto on_done) { FFI::async_extension_restore_closed_session(m_service, closed_session_id, m_extension_requests.track([on_done = move(on_done)](IPC::ReplyOr<Messages::HubClient::ExtensionRestoreClosedSessionResponse> reply) {
                                                                                     if (reply.is_error())
                                                                                         return on_done("The closed sessions are not available"_string, 0, {});
                                                                                     on_done(reply.value().take_error(), reply.value().tab_id(), reply.value().window_key());
                                                                                 })); },
    });

    // NB: The UI reads the gamepads.
    WebView::GamepadManager::the().set_source(make<GamepadSourceInUI>());
    Application::settings().on_persist = [this] {
        auto json = Application::settings().serialized();
        FFI::hub_settings_changed(&m_service, json.bytes());
    };
    Application::settings().on_private_host_settings_forgotten = [this] {
        send<Messages::HubClient::PrivateHostSettingsForgotten>();
    };
    WebView::ApplicationWebUI::set_callbacks({
        .on_open = [this](u64 id, u64 view_id, String const& host, WebView::IsPrivate is_private) { send<Messages::HubClient::WebUiOpened>(id, view_id, host, is_private); },
        .on_message = [this](u64 id, String name, JsonValue data) { send<Messages::HubClient::WebUiMessage>(id, move(name), move(data)); },
        .on_close = [this](u64 id) { send<Messages::HubClient::WebUiClosed>(id); },
        .on_devtools_detached = [this](u64 id, WebView::DevToolsDetachReason reason) { send<Messages::HubClient::DevtoolsDetached>(id, reason); },
        .on_bring_devtools_to_front = [this](u64 id) { send<Messages::HubClient::BringDevtoolsToFront>(id); },
    });
    (void)WebView::TabPerformanceMonitor::the();

    auto& browser_process = Application::the().browser_process();
    browser_process.on_new_tab = [this](auto const& urls) { send<Messages::HubClient::AppOpenNewTab>(urls); };
    browser_process.on_new_window = [this](auto const& urls, WebView::IsPrivate is_private) { send<Messages::HubClient::AppOpenNewWindow>(urls, is_private); };
}

ConnectionFromUI::~ConnectionFromUI()
{
    WebView::ApplicationWebUI::set_callbacks({});
    Application::settings().on_persist = nullptr;
    Application::settings().on_private_host_settings_forgotten = nullptr;
    auto& browser_process = Application::the().browser_process();
    browser_process.on_new_tab = nullptr;
    browser_process.on_new_window = nullptr;
    WebView::ExtensionTabs::set_ui_tab_successor_handler({});
    WebView::ExtensionTabs::set_ui_window_request_handler({});
    WebView::ExtensionIdle::set_ui({});
    WebView::ExtensionOmnibox::set_ui({});
    WebView::ExtensionTheme::set_ui({});
    WebView::ExtensionPlaces::set_ui({});
    m_extension_requests.cancel_all();
    s_the = nullptr;
}

ConnectionFromUI* ConnectionFromUI::the()
{
    return s_the;
}

// NB: The Hub can't go on without the UI, so it doesn't close the connection over a message that's too big to send.
bool ConnectionFromUI::can_send(IPC::MessageBuffer const& message)
{
    if (!message.is_too_big_to_send())
        return true;
    warnln("Not sending message {} to the UI, as it's too big", message.header()->message_id);
    return false;
}

void ConnectionFromUI::post(IPC::MessageBuffer message)
{
    if (!can_send(message))
        return;
    auto attachments = IPC::release_raw_attachments(message.take_attachments());
    FFI::hub_post_event(&m_service, message.data().span(), attachments);
}

void ConnectionFromUI::did_send_request(FFI::Service const& service, u64 call_id, IPC::RequestTerms const& terms)
{
    VERIFY(!terms.time_limit.has_value());
    if (!terms.cancellable_request)
        return;
    terms.cancellable_request->did_send([&service, call_id] {
        if (s_the && &s_the->m_service == &service)
            FFI::hub_cancel_call(&service, call_id);
    });
}

static DownloadState state_of_download(WebView::FileDownloader::Download const& download)
{
    DownloadState state;
    state.id = download.id;
    state.is_private = download.is_private;
    state.url = download.url;
    state.destination = download.destination.string();
    state.status = download.status;
    state.downloaded_size = download.downloaded_size;
    state.total_size = download.total_size;
    state.error = download.error;
    state.can_resume = download.can_resume;
    state.can_retry = download.can_retry;
    state.bytes_per_second = download.bytes_per_second;
    state.is_waiting_to_retry = download.is_waiting_to_retry;
    state.created_time = download.created_time;
    state.segments = Application::the().file_downloader().segment_progress(download.id);
    return state;
}

Vector<DownloadState> ConnectionFromUI::downloads()
{
    Vector<DownloadState> downloads;
    for (auto const& download : Application::the().file_downloader().downloads()) {
        if (!download.is_detached)
            downloads.append(state_of_download(download));
    }
    return downloads;
}

void ConnectionFromUI::download_added(WebView::FileDownloader::Download const& download)
{
    send<Messages::HubClient::DownloadAdded>(state_of_download(download));
}

void ConnectionFromUI::download_updated(WebView::FileDownloader::Download const& download)
{
    send<Messages::HubClient::DownloadUpdated>(state_of_download(download));
}

void ConnectionFromUI::detached_downloads_changed(bool active)
{
    send<Messages::HubClient::DetachedDownloadsChanged>(active);
}

void ConnectionFromUI::download_removed(u64 id, WebView::IsPrivate is_private)
{
    send<Messages::HubClient::DownloadRemoved>(id, is_private);
}

void ConnectionFromUI::crash_reports_changed()
{
    send<Messages::HubClient::CrashReportsChanged>();
}

}
