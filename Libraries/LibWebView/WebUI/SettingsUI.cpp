/*
 * Copyright (c) 2025-2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <LibCore/BrowserVersion.h>
#include <LibCore/EventLoop.h>
#include <LibCore/GeolocationProvider.h>
#include <LibCore/Promise.h>
#include <LibRequests/RequestControlClient.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CrashReport.h>
#include <LibWebView/CrashReportStore.h>
#include <LibWebView/DefaultBrowser.h>
#include <LibWebView/Passkeys.h>
#include <LibWebView/PermissionManager.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/StringFFI.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebUI/SettingsUI.h>

namespace WebView {

using Event = FFI::SettingsPageEvent::Tag;

SettingsUISitePermissionsObserver::SettingsUISitePermissionsObserver(SettingsUI& settings_ui)
    : m_settings_ui(settings_ui)
    , m_manager(*Application::default_session().permission_manager)
{
    m_manager->register_observer(*this);
}

// The settings page can outlive the browsing session at shutdown.
SettingsUISitePermissionsObserver::~SettingsUISitePermissionsObserver()
{
    if (auto* manager = m_manager.ptr())
        manager->unregister_observer(*this);
}

void SettingsUISitePermissionsObserver::permissions_changed(PermissionManager const&)
{
    m_settings_ui.broadcast_settings_change();
}

SettingsUI::~SettingsUI()
{
    if (m_page)
        FFI::webview_settings_page_destroy(m_page);
}

void SettingsUI::register_interfaces()
{
    m_page = FFI::webview_settings_page_create(host() == "welcome"sv);
    m_site_permissions_observer = make<SettingsUISitePermissionsObserver>(*this);
}

void SettingsUI::received_message(String name, JsonValue data)
{
    if (!has_client())
        return;
    if (name == "loadFeatures"sv)
        update_website_appearance();
    auto json = data.serialized();
    receive_event({ .tag = Event::Message, .message = { .name = ffi_bytes(name), .data = ffi_bytes(json) } });
}

// The page follows the browser theme, but its layout previews show the appearance requested of websites.
void SettingsUI::update_website_appearance()
{
    if (auto* page = client().page(page_id())) {
        if (auto* view = page->view_if_exists())
            async_send_message("websitesPreferDark"sv, view->websites_prefer_dark());
    }
}

void SettingsUI::broadcast_settings_change()
{
    if (m_settings_change_scheduled)
        return;
    m_settings_change_scheduled = true;

    // Defer to allow the current handler to finish, including any downloads started after changing a setting.
    Core::deferred_invoke([weak_this = make_weak_ptr<SettingsUI>()] {
        if (auto self = weak_this.strong_ref()) {
            self->m_settings_change_scheduled = false;
            self->receive_event({ Event::Changed, {} });
        }
    });
}

void SettingsUI::crash_reports_changed()
{
    if (has_client())
        receive_event({ .tag = Event::CrashReportsWaiting, .crash_reports_waiting = { CrashReportOutbox::the().waiting_report_count() } });
}

void SettingsUI::receive_event(FFI::SettingsPageEvent const& event)
{
    auto& application = Application::the();
    FFI::BrowserFacts facts {
        .is_final_release = BROWSER_IS_FINAL_RELEASE,
        .supports_system_menu_bar = application.supports_system_menu_bar(),
        .supports_primary_paste = application.supports_clipboard_type(Application::ClipboardType::Selection),
        .supports_vertical_tabs = application.supports_vertical_tabs(),
        .supports_client_side_window_decorations = application.supports_client_side_window_decorations(),
        .supports_geolocation = Core::GeolocationProvider::is_available(),
        .autoplay_is_forcibly_enabled = Application::web_content_options().enable_autoplay == EnableAutoplay::Yes,
        .content_blocker_lists_are_updating = application.content_blocker_list_update_in_progress(),
        .default_browser = static_cast<FFI::DefaultBrowserStatus>(application.default_browser().status()),
    };
    auto& settings = Application::settings();
    Vector<FFI::ListUpdateTime> update_times;
    for (auto const& list : settings.content_blocker_lists()) {
        auto time = application.content_blocker_list_last_updated_at(list.identifier);
        update_times.append({ .is_known = time.has_value(), .milliseconds_since_epoch = time.has_value() ? time->milliseconds_since_epoch() : 0 });
    }
    auto const& permissions = Application::default_session().permission_manager->store_for_page({});
    FFI::webview_settings_page_receive(m_page, &event, &settings.settings_for_page({}), &permissions, facts, update_times.data(), update_times.size());

    // An action can lead to this page being closed.
    NonnullRefPtr protector { *this };
    while (true) {
        auto action = FFI::webview_settings_page_next_action(m_page);
        if (action.tag == FFI::SettingsPageAction::Tag::Nothing)
            break;
        perform_action(action);
    }
}

// NB: The text of the action goes away with the next event.
void SettingsUI::perform_action(FFI::SettingsPageAction const& action)
{
    using Tag = FFI::SettingsPageAction::Tag;

    auto& application = Application::the();
    auto since = [](i64 milliseconds) {
        return milliseconds == NumericLimits<i64>::min() ? UnixDateTime::earliest() : UnixDateTime::from_milliseconds_since_epoch(milliseconds);
    };

    switch (action.tag) {
    case Tag::Nothing:
        break;
    case Tag::SendMessage:
        async_send_message(MUST(String::from_utf8(string_view(action.send_message.name))), MUST(JsonValue::from_string(string_view(action.send_message.data))));
        break;
    case Tag::DidChangeSettings:
        Application::settings().did_change(action.did_change_settings._0);
        break;
    case Tag::SetSiteDecision: {
        auto const& site = action.set_site_decision;
        auto decision = site.has_decision ? static_cast<PermissionDecision>(site.decision) : Optional<PermissionDecision> {};
        auto origin = URL::Parser::basic_parse(string_view(site.origin)).release_value().origin();
        Application::default_session().permission_manager->set_decision(static_cast<Web::Permissions::PermissionName>(site.permission), origin, decision);
        break;
    }
    case Tag::DownloadContentBlockerListIfNeeded:
        application.download_content_blocker_list_if_needed({}, string_view(action.download_content_blocker_list_if_needed._0));
        break;
    case Tag::UpdateContentBlockerLists:
        application.update_content_blocker_lists({});
        broadcast_settings_change();
        break;
    case Tag::RemoveContentBlockerList:
        application.remove_content_blocker_list({}, string_view(action.remove_content_blocker_list._0));
        break;
    case Tag::ImportContentBlockerList: {
        auto name = MUST(String::from_utf8(string_view(action.import_content_blocker_list.name)));
        auto result = application.import_local_content_blocker_list(name, MUST(String::from_utf8(string_view(action.import_content_blocker_list.contents))));
        auto error = result.is_error() ? ByteString::formatted("{}", result.error()) : ByteString {};
        receive_event({ .tag = Event::ImportedContentBlockerList, .imported_content_blocker_list = { .name = ffi_bytes(name), .error = ffi_bytes(error) } });
        break;
    }
    case Tag::MakeDefaultBrowser:
        application.default_browser().make_default([weak_this = make_weak_ptr<SettingsUI>()](MakeDefaultBrowserResult const& result) {
            auto message = result.system_message.value_or({});
            if (auto self = weak_this.strong_ref())
                self->receive_event({ .tag = Event::MadeDefaultBrowser, .made_default_browser = { .failed = result.failed, .system_message = ffi_bytes(message) } });
        });
        break;
    case Tag::CountWaitingCrashReports:
        crash_reports_changed();
        break;
    case Tag::ShowCrashReportsFolder: {
        auto folder = !CrashReport::is_supported()                ? FFI::CrashReportsFolder::Unsupported
            : CrashReportStore::the().show_directory().is_error() ? FFI::CrashReportsFolder::Failed
                                                                  : FFI::CrashReportsFolder::Shown;
        receive_event({ .tag = Event::CrashReportsFolder, .crash_reports_folder = { folder } });
        break;
    }
    case Tag::DiscardCrashReports:
        CrashReportOutbox::the().discard_all();
        break;
    case Tag::EstimateBrowsingDataSizes:
        application.estimate_browsing_data_size_accessed_since(since(action.estimate_browsing_data_sizes.since_milliseconds))
            ->when_resolved([weak_this = make_weak_ptr<SettingsUI>()](Application::BrowsingDataSizes const& sizes) {
                if (auto self = weak_this.strong_ref())
                    self->receive_event({ .tag = Event::EstimatedBrowsingDataSizes, .estimated_browsing_data_sizes = { sizes.cache_size_since_requested_time, sizes.total_cache_size, sizes.site_data_size_since_requested_time, sizes.total_site_data_size } });
            })
            .when_rejected([](Error const& error) {
                dbgln("Failed to estimate browsing data sizes: {}", error);
            });
        break;
    case Tag::ClearBrowsingData: {
        using Delete = Application::ClearBrowsingDataOptions::Delete;
        auto const& options = action.clear_browsing_data;
        application.clear_browsing_data({
                                            .since = since(options.since_milliseconds),
                                            .delete_cached_files = options.cached_files ? Delete::Yes : Delete::No,
                                            .delete_history = options.history ? Delete::Yes : Delete::No,
                                            .delete_download_history = options.download_history ? Delete::Yes : Delete::No,
                                            .delete_site_data = options.site_data ? Delete::Yes : Delete::No,
                                            .scope = { .all_private_sessions = true },
                                        })
            ->when_resolved([weak_this = make_weak_ptr<SettingsUI>()](Empty) {
                if (auto self = weak_this.strong_ref())
                    self->receive_event({ Event::ClearedBrowsingData, {} });
            })
            .when_rejected([weak_this = make_weak_ptr<SettingsUI>()](Error const& error) {
                dbgln("Failed to clear browser data: {}", error);
                if (auto self = weak_this.strong_ref())
                    self->async_send_message("browsingDataRemovalFailed"sv, JsonValue {});
            });
        break;
    }
    case Tag::DetectDnsServer: {
        auto const& request = action.detect_dns_server;
        detect_dns_server(string_view(request.server), request.port, string_view(request.asked));
        break;
    }
    case Tag::LoadPasskeys:
        load_passkeys();
        break;
    case Tag::RemovePasskey:
        remove_passkey(MUST(String::from_utf8(string_view(action.remove_passkey._0))));
        break;
    case Tag::OpenNewTabPage:
        if (!has_client())
            break;
        if (auto* page = client().page(page_id()); page && page->displays_tab())
            page->view().load_from_browser_ui(Application::settings().new_tab_page_url(), Web::Bindings::NavigationHistoryBehavior::Replace);
        break;
    }
}

// Finds the preferred way to ask the DNS server, where a port of 0 means the default one.
void SettingsUI::detect_dns_server(ByteString server, u16 port, ByteString asked)
{
    auto report = [weak_this = make_weak_ptr<SettingsUI>(), asked = move(asked)](ByteString const& url) {
        if (auto self = weak_this.strong_ref())
            self->receive_event({ .tag = Event::DetectedDnsServer, .detected_dns_server = { .asked = ffi_bytes(asked), .url = ffi_bytes(url) } });
    };
    auto report_failure = [report](Error const& error) {
        dbgln("Failed to detect the DNS server: {}", error);
        report({});
    };

    auto instance = Application::request_server_manager().browser_instance(Application::default_session());
    if (instance.is_error())
        return report_failure(instance.error());
    instance.value()->control_client().detect_dns_server(move(server), port)->when_resolved(move(report)).when_rejected(move(report_failure));
}

void SettingsUI::load_passkeys()
{
    // NB: The user opened the settings to see the passkeys, so the platform can ask them to open what keeps them.
    Passkeys::open_storage([weak_this = make_weak_ptr<SettingsUI>()] {
        if (auto self = weak_this.strong_ref())
            self->send_passkeys();
    });
}

void SettingsUI::platform_passkeys_did_change()
{
    if (m_shows_passkeys)
        send_passkeys();
}

void SettingsUI::send_passkeys()
{
    // NB: A first read of the passkeys tells the pages that show them that they changed. This page gets them below.
    m_shows_passkeys = false;
    auto data = Passkeys::passkeys_for_settings();
    m_shows_passkeys = true;
    async_send_message("loadPasskeys"sv, move(data));
}

void SettingsUI::remove_passkey(JsonValue const& id)
{
    if (!id.is_string())
        return;
    // NB: The user asked to remove the passkey, so the platform can ask them to open what keeps it. The platform
    //     removes nothing while that is not open.
    Passkeys::open_storage([weak_this = make_weak_ptr<SettingsUI>(), id = id.as_string()] {
        auto self = weak_this.strong_ref();
        if (!self)
            return;
        // NB: A removal that passes sends the passkeys to each page that shows them, and this is one.
        if (!Passkeys::remove_passkey(id)) {
            self->async_send_message("passkeyRemovalFailed"sv, JsonValue {});
            self->send_passkeys();
        }
    });
}

}
