/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Hub/Application.h>
#include <Hub/ConnectionFromUI.h>
#include <Hub/HubRustFFI.h>
#include <Hub/Proxies.h>
#include <LibWebView/ExtensionPlaces.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/GamepadManager.h>
#include <LibWebView/Settings.h>
#include <LibWebView/TabPerformanceMonitor.h>
#include <LibWebView/WebUI/ApplicationWebUI.h>

namespace Hub {

static ConnectionFromUI* s_the;

ErrorOr<NonnullOwnPtr<ConnectionFromUI>> ConnectionFromUI::create(IPC::TransportHandle handle)
{
    FFI::Service const* service = nullptr;
    TRY(handle.hand_over_to_rust([&](auto transport) { service = FFI::hub_connect(&Application::the().browser(), transport); }));
    if (!service)
        return Error::from_string_literal("Could not connect to the UI");
    return adopt_own(*new ConnectionFromUI(*service));
}

ConnectionFromUI::ConnectionFromUI(FFI::Service const& service)
    : m_service(service)
{
    s_the = this;

    WebView::ExtensionTabs::set_ui_window_request_handler([this](WebView::WindowRequest const& request) {
        send<Messages::HubClient::WindowRequest>(request);
    });
    WebView::ExtensionPlaces::set_ui_history_search_handler([this](WebView::ExtensionHistorySearch const& search) {
        send<Messages::HubClient::ExtensionHistorySearch>(search);
    });
    WebView::ExtensionPlaces::set_ui_bookmarks_handler([this](u64 request_id) {
        send<Messages::HubClient::ExtensionBookmarksRead>(request_id);
    });
    WebView::ExtensionPlaces::set_ui_sessions_handler([this](u64 request_id, bool restore, Optional<u64> closed_tab_id) {
        send<Messages::HubClient::ExtensionSessionsRequest>(request_id, restore, closed_tab_id);
    });

    // NB: The UI reads the gamepads.
    WebView::GamepadManager::the().set_source(make<GamepadSourceInUI>());
    Application::settings().on_persist = [this](JsonValue const& settings) {
        auto json = settings.serialized();
        FFI::hub_settings_changed(&m_service, json.bytes());
    };
    Application::settings().on_private_host_settings_forgotten = [this] {
        send<Messages::HubClient::PrivateHostSettingsForgotten>();
    };
    WebView::ApplicationWebUI::set_callbacks({
        .on_open = [this](u64 id, String const& host, WebView::IsPrivate is_private) { send<Messages::HubClient::WebUiOpened>(id, host, is_private); },
        .on_message = [this](u64 id, String name, JsonValue data) { send<Messages::HubClient::WebUiMessage>(id, move(name), move(data)); },
        .on_close = [this](u64 id) { send<Messages::HubClient::WebUiClosed>(id); },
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
    WebView::ExtensionTabs::set_ui_window_request_handler({});
    WebView::ExtensionPlaces::set_ui_history_search_handler({});
    WebView::ExtensionPlaces::set_ui_bookmarks_handler({});
    WebView::ExtensionPlaces::set_ui_sessions_handler({});
    s_the = nullptr;
    FFI::hub_disconnect(&m_service);
}

ConnectionFromUI* ConnectionFromUI::the()
{
    return s_the;
}

void ConnectionFromUI::post(IPC::MessageBuffer message)
{
    auto attachments = IPC::release_raw_attachments(message.take_attachments());
    FFI::hub_post_event(&m_service, message.data().span(), attachments);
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
    for (auto const& download : Application::the().file_downloader().downloads())
        downloads.append(state_of_download(download));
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

void ConnectionFromUI::download_removed(u64 id, WebView::IsPrivate is_private)
{
    send<Messages::HubClient::DownloadRemoved>(id, is_private);
}

void ConnectionFromUI::crash_reports_changed()
{
    send<Messages::HubClient::CrashReportsChanged>();
}

}
