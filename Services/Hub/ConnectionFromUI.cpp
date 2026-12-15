/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Hub/Application.h>
#include <Hub/ConnectionFromUI.h>
#include <Hub/HubRustFFI.h>
#include <Hub/Proxies.h>
#include <LibCore/EventLoop.h>
#include <LibHTTP/HeaderList.h>
#include <LibRequests/RequestClient.h>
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
        send<Messages::HubClient::SettingsChanged>(settings.serialized().to_byte_string(), m_last_applied_settings_change_id);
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

void ConnectionFromUI::start_request(u64 request_id, ByteString const& method, URL::URL const& url, HTTP::HeaderList const& headers, ByteString const& body, HTTP::CacheMode cache_mode, HTTP::Cookie::IncludeCredentials include_credentials, WebView::IsPrivate is_private, ReadonlySpan<StringView> response_header_names)
{
    RefPtr<Requests::Request> request;
    if (auto client = WebView::Application::request_server_client(is_private); !client.is_error())
        request = client.value()->start_request(method, url, HTTP::Cookie::SameSiteContext::same_site(), headers, body.bytes(), cache_mode, include_credentials);
    if (!request) {
        send<Messages::HubClient::RequestFinished>(request_id, true, Optional<u32> {}, ReadonlySpan<HTTP::Header> {}, StringView {});
        return;
    }

    request->set_buffered_request_finished_callback(
        [this, request_id, response_header_names](u64, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError> const& network_error,
            HTTP::HeaderList const& response_headers, Optional<u32> response_code, Optional<String> const&,
            Requests::CacheState, Core::ImmutableBytes payload) {
            // NB: The UI gets only the headers that the response is read for.
            Vector<HTTP::Header> headers_for_ui;
            for (auto name : response_header_names) {
                if (auto value = response_headers.get(name); value.has_value())
                    headers_for_ui.append({ name, value.release_value() });
            }
            send<Messages::HubClient::RequestFinished>(request_id, network_error.has_value(), response_code, move(headers_for_ui), ByteString::copy(payload.bytes()));

            // A request cannot be destroyed from inside its own callback.
            Core::deferred_invoke([this, request_id] {
                m_requests.remove(request_id);
            });
        });
    m_requests.set(request_id, request.release_nonnull());
}

void ConnectionFromUI::stop_request(u64 request_id)
{
    if (auto request = m_requests.take(request_id); request.has_value())
        (*request)->stop();
}

void ConnectionFromUI::update_settings(u64 change_id, ByteString changes_json)
{
    auto changes = JsonValue::from_string(changes_json);
    if (changes.is_error() || !changes.value().is_object())
        return;

    // NB: This process owns the settings, so what the UI did not change stays as it is here, however old its copy is.
    auto settings = Application::settings().serialize_json();
    WebView::Settings::apply_changes(settings.as_object(), changes.value().as_object());
    m_last_applied_settings_change_id = change_id;
    Application::settings().replace_with_json(settings, WebView::Settings::PersistChange::Yes);
}

}
