/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <LibCore/Process.h>
#include <LibGamepad/SDLGamepadSource.h>
#include <LibIPC/ReplyScope.h>
#include <LibWebView/AutocompleteService.h>
#include <LibWebView/CaptureAuthorizer.h>
#include <LibWebView/CrashReportOutbox.h>
#include <LibWebView/ExtensionPlaces.h>
#include <LibWebView/HistoryStore.h>
#include <LibWebView/NotificationBackend.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/Bookmarks.h>
#include <UI/Qt/DevToolsPane.h>
#include <UI/Qt/ExtensionInstall.h>
#include <UI/Qt/ExtensionPopover.h>
#include <UI/Qt/ExtensionSidePanel.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/RemoteDownloads.h>
#include <UI/Qt/RemoteView.h>
#include <UI/Qt/SessionStore.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/SuggestionProvider.h>
#include <UI/Qt/SystemAppearance.h>
#include <UI/Qt/SystemIdleTime.h>
#include <UI/Qt/Tab.h>
#include <UI/Qt/Theme.h>
#include <UI/Qt/WebContentView.h>
#include <UI/Qt/WebUIPage.h>
#include <UI/Qt/WindowToolbar.h>

namespace Ladybird {

static HubConnection* s_the;

HubConnection::HubConnection(NonnullOwnPtr<IPC::Transport> transport)
    : IPC::ConnectionToServer<HubClientEndpoint, HubServerEndpoint>(*this, move(transport))
{
    s_the = this;
}

HubConnection::~HubConnection()
{
    // NB: A connection can outlive the one that took its place, as when a launch connects to a second Hub.
    if (s_the == this)
        s_the = nullptr;
}

HubConnection& HubConnection::the()
{
    return *s_the;
}

HubConnection* HubConnection::the_if_connected()
{
    return s_the;
}

void HubConnection::did_initialize(Optional<URL::URL> new_tab_page_override)
{
    m_new_tab_page_override = move(new_tab_page_override);
    m_did_initialize = true;
    set_peer_owns_this_process(true);
}

void HubConnection::die()
{
    // NB: A Hub that ends before answering initialize() has just found that there is nothing for us to do.
    if (!m_did_initialize)
        return;

    // The UI has nothing left to show without the Hub.
    Core::Process::terminate_immediately(1);
}

void HubConnection::crash_reports_changed()
{
    // NB: The Hub has an outbox of its own, and it is that one that saw the change.
    WebView::CrashReportOutbox::the().reports_changed();
}

static auto response_or_failure_to(Function<void(Hub::RequestResponse)> on_response)
{
    return [on_response = move(on_response)](IPC::ReplyOr<Hub::RequestResponse> reply) {
        if (reply.is_error())
            on_response({ true, {}, {}, {} });
        else
            on_response(reply.release_value());
    };
}

Function<void()> HubConnection::fetch_search_suggestions(String engine_name, String query, WebView::IsPrivate is_private, Function<void(Hub::RequestResponse)> on_response)
{
    auto scope = make<IPC::ReplyScope>();
    async_fetch_search_suggestions(engine_name, query, is_private, scope->track(response_or_failure_to(move(on_response))));
    return [scope = move(scope)] { scope->close(); };
}

Function<void()> HubConnection::post_report(URL::URL const& url, Vector<HTTP::Header> headers, ByteString body, Function<void(Hub::RequestResponse)> on_response)
{
    auto scope = make<IPC::ReplyScope>();
    async_post_report(url, headers, body, scope->track(response_or_failure_to(move(on_response))));
    return [scope = move(scope)] { scope->close(); };
}

void HubConnection::view_install_backing_stores(u64 view_id, u64 page_id, Vector<i32> bitmap_ids, Vector<Gfx::SharedImage> backing_stores)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_install_backing_stores(page_id, move(bitmap_ids), move(backing_stores));
    else if (!bitmap_ids.is_empty())
        RemoteView::release_backing_store_to_page(page_id, bitmap_ids[0]);
}

void HubConnection::view_add_backing_stores(u64 view_id, Vector<i32> bitmap_ids, Vector<Gfx::SharedImage> backing_stores)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_add_backing_stores(move(bitmap_ids), move(backing_stores));
}

void HubConnection::view_retire_backing_stores(u64 view_id, Vector<i32> bitmap_ids)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_retire_backing_stores(bitmap_ids);
}

void HubConnection::view_present_backing_store(u64 view_id, u64 page_id, i32 bitmap_id, Gfx::IntSize size, double device_pixel_ratio)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_present_backing_store(page_id, bitmap_id, size, device_pixel_ratio);
    else
        RemoteView::release_backing_store_to_page(page_id, bitmap_id);
}

void HubConnection::view_accept_presented_backing_store(u64 view_id, i32 bitmap_id, Gfx::IntRect damage_rect)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_accept_backing_store(bitmap_id, damage_rect);
}

void HubConnection::view_keep_front_backing_store_as_backup(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_keep_front_backing_store_as_backup();
}

void HubConnection::view_clear_backup_backing_store(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_clear_backup_backing_store();
}

void HubConnection::view_clear_backing_stores(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_clear_backing_stores();
}

void HubConnection::page_host_set_remote_layer(u64 page_host_id, Compositing::RemoteLayerHostHandle host_handle)
{
    if (auto* page_host = PageHost::find(page_host_id))
        page_host->did_set_remote_layer(host_handle);
}

void HubConnection::view_did_present_frame_in_remote_layer(u64 view_id, Gfx::IntSize size, double device_pixel_ratio)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_present_frame_in_remote_layer(size, device_pixel_ratio);
}

void HubConnection::view_finish_handling_key_event(u64 view_id, u64 input_id, Web::KeyEvent event)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_finish_handling_key_event(input_id, move(event));
}

void HubConnection::view_finish_handling_mouse_event(u64 view_id, u64 input_id, Web::MouseEvent event, Web::EventResult result)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_finish_handling_mouse_event(input_id, move(event), result);
}

void HubConnection::view_finish_handling_drag_event(u64 view_id, u64 input_id, Web::DragEvent event)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_finish_handling_drag_event(input_id, move(event));
}

void HubConnection::view_release_input(u64 view_id, u64 input_id)
{
    if (auto* view = RemoteView::find(view_id))
        view->release_input(input_id);
}

void HubConnection::view_open_new_view(u64 view_id, u64 new_view_id, Hub::ViewState, Web::HTML::ActivateTab activate_tab, Web::HTML::WebViewHints hints)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_open_new_view)
        view->on_open_new_view(activate_tab, hints, new_view_id);
    else
        async_destroy_view(new_view_id);
}

void HubConnection::view_favicon_change(u64 view_id, Optional<Gfx::ShareableBitmap> favicon, Optional<URL::URL> icon_url, Vector<URL::URL> redirect_sources)
{
    auto* view = RemoteView::find(view_id);
    if (!view)
        return;
    if (favicon.has_value() && favicon->is_valid())
        view->did_change_favicon(*favicon->bitmap(), icon_url, redirect_sources);
    else
        view->did_change_favicon({});
    if (!view->on_favicon_change)
        return;
    if (favicon.has_value() && favicon->is_valid())
        view->on_favicon_change(*favicon->bitmap());
    else
        view->on_favicon_change({});
}

// Has the view take back what it asks the user once the Hub no longer waits for the answer.
static void withdraw_when_cancelled(IPC::ReplyBase const& reply, u64 view_id, Function<void()> RemoteView::* withdraw)
{
    reply.on_cancelled([view_id, withdraw] {
        if (auto* view = RemoteView::find(view_id); view && view->*withdraw)
            (view->*withdraw)();
    });
}

void HubConnection::view_request_before_unload(u64 view_id, String source, IPC::Reply<bool> reply)
{
    withdraw_when_cancelled(reply, view_id, &RemoteView::on_withdraw_dialog);
    if (auto* view = RemoteView::find(view_id); view && view->on_request_before_unload)
        view->on_request_before_unload(source, move(reply));
    else
        reply(true);
}

void HubConnection::view_request_external_url_confirmation(u64 view_id, URL::URL url, URL::Origin initiator_origin, String application_name, IPC::Reply<bool> reply)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_request_external_url_confirmation)
        view->on_request_external_url_confirmation(url, initiator_origin, application_name, move(reply));
    else
        reply(false);
}

void HubConnection::view_request_permission(u64 view_id, WebView::PermissionPromptRequest request, IPC::Reply<Web::Permissions::PromptOutcome> reply)
{
    auto* view = RemoteView::find(view_id);
    if (!view || !view->on_request_permission)
        return reply(Web::Permissions::PromptOutcome::Dismissed);
    reply.on_cancelled([view_id, request] {
        if (auto* view = RemoteView::find(view_id); view && view->on_cancel_permission_prompt)
            view->on_cancel_permission_prompt(request);
    });
    view->on_request_permission(request, move(reply));
}

void HubConnection::view_request_passkey_choice(u64 view_id, WebView::PasskeyChoiceKind kind, String rp_id, Vector<Utf16String> options, IPC::Reply<Optional<u32>> reply)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_request_passkey_choice)
        view->on_request_passkey_choice(kind, rp_id, options, move(reply));
    else
        reply({});
}

void HubConnection::view_request_security_key_prompt(u64 view_id, WebView::SecurityKeyPromptKind kind, String rp_id, ByteBuffer qr_code, IPC::Reply<> reply)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_request_security_key_prompt)
        view->on_request_security_key_prompt(kind, rp_id, qr_code, move(reply));
    else
        reply();
}

void HubConnection::view_update_phone_prompt(u64 view_id, WebView::PhonePromptState state)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_update_phone_prompt)
        view->on_update_phone_prompt(state);
}

void HubConnection::view_dismiss_passkey_prompt(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_dismiss_passkey_prompt)
        view->on_dismiss_passkey_prompt();
}

void HubConnection::view_request_pin(u64 view_id, WebView::PinPromptReason reason, String rp_id, IPC::Reply<Optional<String>> reply)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_request_pin)
        view->on_request_pin(reason, rp_id, move(reply));
    else
        reply({});
}

void HubConnection::view_show_passkey_message(u64 view_id, WebView::PasskeyMessage message, String rp_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_show_passkey_message)
        view->on_show_passkey_message(message, rp_id);
}

void HubConnection::view_request_date_picker(u64 view_id, Utf16String input_type, Utf16String value, Utf16String minimum, Utf16String maximum, IPC::Reply<Optional<Utf16String>> reply)
{
    withdraw_when_cancelled(reply, view_id, &RemoteView::on_withdraw_date_picker);
    if (auto* view = RemoteView::find(view_id); view && view->on_request_date_picker)
        view->on_request_date_picker(input_type, value, minimum, maximum, move(reply));
    else
        reply({});
}

void HubConnection::view_request_dictionary_lookup(u64 view_id, WebView::DictionaryLookup lookup, Gfx::IntPoint position)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_request_dictionary_lookup)
        view->on_request_dictionary_lookup(lookup, position);
}

void HubConnection::app_open_url_in_new_tab(URL::URL url, Web::HTML::ActivateTab activate_tab, Optional<u64> source_view_id, WebView::IsPrivate is_private)
{
    Application::the().open_url_in_new_tab(url, activate_tab, source_view_id, is_private);
}

void HubConnection::app_open_url_in_new_window(URL::URL url, WebView::IsPrivate is_private)
{
    Application::the().open_url_in_new_window(move(url), move(is_private));
}

void HubConnection::app_open_navigation_in_new_tab(Web::HTML::PreparedNavigationDescriptor navigation, Web::HTML::ActivateTab activate_tab, Optional<u64> source_view_id, WebView::IsPrivate is_private)
{
    Application::the().open_navigation_in_new_tab(move(navigation), activate_tab, source_view_id, is_private);
}

void HubConnection::app_open_navigation_in_new_window(Web::HTML::PreparedNavigationDescriptor navigation, WebView::IsPrivate is_private)
{
    Application::the().open_navigation_in_new_window(move(navigation), move(is_private));
}

void HubConnection::app_set_clipboard_text(String text, WebView::Application::ClipboardType type)
{
    Application::the().set_clipboard_text(move(text), move(type));
}

void HubConnection::app_insert_clipboard_item(Web::Clipboard::SystemClipboardItem item)
{
    Application::the().insert_clipboard_item(move(item));
}

void HubConnection::app_update_tabs_display()
{
    Application::the().update_tabs_display();
}

void HubConnection::app_clear_history_since(UnixDateTime since, IPC::Reply<bool> reply)
{
    reply(Application::the().clear_history_since(since));
}

void HubConnection::app_quit_for_signal()
{
    Application::the().quit_for_signal();
}

void HubConnection::app_did_enable_devtools(u16 port)
{
    Application::the().did_enable_devtools(port);
}

void HubConnection::app_did_disable_devtools()
{
    Application::the().did_disable_devtools();
}

void HubConnection::app_gpu_painting_changed(bool gpu_painting_enabled)
{
    Application::the().did_change_gpu_painting(gpu_painting_enabled);
}

void HubConnection::app_open_urls_in_new_tabs(Vector<URL::URL> urls)
{
    Application::the().open_urls_in_new_tabs(urls);
}

void HubConnection::app_open_view_in_new_tab(u64 view_id, Optional<u64> source_view_id, WebView::IsPrivate is_private, Web::HTML::ActivateTab activate_tab)
{
    Application::the().open_view_in_new_tab(view_id, source_view_id, is_private, activate_tab);
}

void HubConnection::window_request(WebView::WindowRequest request, IPC::Reply<Optional<String>, Optional<u64>> reply)
{
    Application::the().do_window_request(request, move(reply));
}

void HubConnection::extension_idle_time(IPC::Reply<u64> reply)
{
    query_system_idle_seconds([reply = move(reply)](u64 seconds) { reply(seconds); });
}

void HubConnection::extension_history_search(WebView::ExtensionHistorySearch search, IPC::Reply<Optional<Vector<WebView::ExtensionHistoryPage>>> reply)
{
    // NB: Without a database connection of its own, the omnibox thread does not see the history of the UI's store.
    Application::the().autocomplete_service().search_history(search, [search, reply = move(reply)](auto entries) {
        if (!entries.has_value())
            entries = search.find_in(Application::history_store());
        reply(search.pages_from(entries.release_value()));
    });
}

bool HubConnection::record_history_visit(WebView::ExtensionHistoryVisit const& visit)
{
    auto recorded = Application::history_store().record_visit(visit.url, visit.title, UnixDateTime::from_milliseconds_since_epoch(visit.time_in_milliseconds), visit.transition);
    if (!recorded.entry.has_value())
        return false;
    async_history_page_visited(WebView::ExtensionPlaces::history_page(*recorded.entry), recorded.title_changed);
    return true;
}

void HubConnection::extension_add_history_visit(WebView::ExtensionHistoryVisit visit, IPC::Reply<bool> reply)
{
    reply(record_history_visit(visit));
}

bool HubConnection::remove_history_entry(URL::URL const& url)
{
    // NB: What was typed to reach a bookmarked page stays, so the omnibox keeps offering it.
    auto remove_engagements = Application::bookmark_store().is_bookmarked(url, URL::ExcludeFragment::Yes) ? WebView::RemoveHistoryEntryEngagements::No : WebView::RemoveHistoryEntryEngagements::Yes;
    auto result = Application::the().autocomplete_service().remove_history_entry(Application::history_store(), url, remove_engagements);
    if (result == WebView::HistoryStore::Removal::Removed)
        async_history_pages_removed(false, Vector<String> { url.serialize(URL::ExcludeFragment::Yes) });
    return result != WebView::HistoryStore::Removal::Failed;
}

void HubConnection::extension_remove_history_entry(URL::URL url, IPC::Reply<bool> reply)
{
    reply(remove_history_entry(url));
}

void HubConnection::extension_clear_history(IPC::Reply<bool> reply)
{
    // history.deleteAll() clears the visit history, leaving recently closed tabs available to restore.
    auto success = Application::the().autocomplete_service().clear_history_since(Application::history_store(), UnixDateTime::earliest());
    if (success)
        async_history_pages_removed(true, {});
    reply(success);
}

// The sessions API lists tabs closed individually and whole windows, outside private browsing.
// A window left by an interrupted run is offered separately by startup recovery.
void HubConnection::extension_read_closed_sessions(u64 max_results, IPC::Reply<String> reply)
{
    // A window ID is meaningful to extensions only while the original window is still around.
    HashMap<SessionWindowId, u64> window_keys;
    for (auto* widget : QApplication::topLevelWidgets()) {
        auto* window = as_if<BrowserWindow>(widget);
        if (window && window->is_private() == WebView::IsPrivate::No && window->session_window_id().has_value())
            window_keys.set(*window->session_window_id(), window->hub_window_key());
    }
    auto& session = Application::session_store(WebView::IsPrivate::No);
    Vector<JsonObject> entries;
    for (auto const& unit : session.recently_closed_units(max_results, SessionStore::ClosedUnitsFor::ExtensionList)) {
        JsonObject object;
        object.set("id"sv, static_cast<u64>(unit.id));
        object.set("closedAt"sv, unit.closed_at.milliseconds_since_epoch());
        if (unit.was_window) {
            JsonArray tabs;
            for (auto const& tab : unit.tabs) {
                JsonObject item;
                item.set("url"sv, tab.url.serialize());
                item.set("active"sv, tab.active);
                item.set("pinned"sv, tab.pinned);
                if (tab.source_view_id.has_value())
                    item.set("sourceView"sv, *tab.source_view_id);
                tabs.must_append(move(item));
            }
            object.set("tabs"sv, move(tabs));
            object.set("maximized"sv, unit.maximized);
        } else {
            object.set("url"sv, unit.active_url.serialize());
            if (unit.source_view_id.has_value())
                object.set("sourceView"sv, *unit.source_view_id);
            if (unit.source_window_id.has_value()) {
                if (auto key = window_keys.get(*unit.source_window_id); key.has_value())
                    object.set("window"sv, *key);
            }
            if (unit.source_tab_index.has_value() && *unit.source_tab_index >= 0)
                object.set("index"sv, *unit.source_tab_index);
            object.set("pinned"sv, unit.pinned);
        }
        entries.append(move(object));
    }
    reply(WebView::ExtensionPlaces::serialize_closed_sessions(entries));
}

void HubConnection::extension_forget_closed_session(Optional<u64> source_window_key, u64 closed_session_id, bool is_window, IPC::Reply<bool> reply)
{
    Optional<SessionWindowId> source_window_id;
    if (source_window_key.has_value()) {
        auto* window = as_if<BrowserWindow>(Application::window_with_hub_key(*source_window_key));
        if (!window || window->is_private() == WebView::IsPrivate::Yes || !window->session_window_id().has_value()) {
            reply(false);
            return;
        }
        source_window_id = window->session_window_id();
    }
    auto& session = Application::session_store(WebView::IsPrivate::No);
    auto result = session.forget_closed_unit(source_window_id, static_cast<SessionWindowId>(closed_session_id), is_window);
    reply(!result.is_error() && result.value());
}

void HubConnection::extension_restore_closed_session(Optional<u64> closed_session_id, IPC::Reply<Optional<String>, u64, Optional<u64>> reply)
{
    auto& session = Application::session_store(WebView::IsPrivate::No);
    auto closed_sessions = session.recently_closed_units(NumericLimits<size_t>::max(), SessionStore::ClosedUnitsFor::ExtensionRestore);
    auto closed_session = closed_sessions.find_if([&](auto const& unit) {
        return !closed_session_id.has_value() || static_cast<u64>(unit.id) == *closed_session_id;
    });
    if (closed_session == closed_sessions.end()) {
        reply("Could not restore object using sessionId."_string, 0, {});
        return;
    }
    auto& application = Application::the();
    auto restored = application.reopen_closed_session_for_extension(*closed_session);
    if (!restored.has_value()) {
        reply("The session could not be reopened"_string, 0, {});
        return;
    }
    application.update_reopen_recently_closed_actions();
    async_closed_sessions_changed();
    reply({}, restored->tab_id, restored->window_key);
}

// NB: Extensions see no favicons of bookmarks, so the items go without them.
void HubConnection::extension_bookmarks_read(IPC::Reply<String> reply)
{
    reply(Application::bookmark_store().serialize_items().serialized());
}

void HubConnection::extension_bookmarks_edit(String edit_json, IPC::Reply<String> reply)
{
    reply(WebView::ExtensionPlaces::edit_bookmarks(Application::bookmark_store(), edit_json));
}

void HubConnection::app_display_error_dialog(String message)
{
    Application::the().display_error_dialog(message);
}

void HubConnection::app_display_openssl_mismatch(String curl_openssl_version, String linked_openssl_version)
{
    Application::the().display_openssl_mismatch(curl_openssl_version, linked_openssl_version);
}

void HubConnection::app_display_update_check_result([[maybe_unused]] WebView::UpdateCheckResult::Kind kind, [[maybe_unused]] Optional<String> version, [[maybe_unused]] Optional<URL::URL> release_notes, [[maybe_unused]] WebView::InstallMethod install_method, [[maybe_unused]] bool has_artifact, [[maybe_unused]] WebView::UpdateCheckTrigger trigger)
{
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    Application::the().display_update_check_result(kind, version, release_notes, install_method, has_artifact, trigger);
#endif
}

void HubConnection::app_finish_update_download([[maybe_unused]] String version, [[maybe_unused]] WebView::UpdateDownloadResult result, [[maybe_unused]] ByteString path)
{
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    Application::the().finish_update_download(version, result, move(path));
#endif
}

void HubConnection::app_display_download_confirmation_dialog(String download_name, ByteString path)
{
    Application::the().display_download_confirmation_dialog(download_name, path);
}

void HubConnection::app_read_clipboard_text(WebView::Application::ClipboardType type, IPC::Reply<Utf16String> reply)
{
    reply(Application::the().clipboard_text(type));
}

void HubConnection::app_read_clipboard_item(IPC::Reply<Web::Clipboard::SystemClipboardItem> reply)
{
    reply(Application::the().clipboard_item());
}

void HubConnection::app_ask_user_for_download_path(ByteString file, IPC::Reply<Optional<ByteString>> reply)
{
    // The picker can be the last window. Give the Hub time to report a canceled save
    // before closing the picker lets Qt quit.
    if (++m_pending_download_paths == 1 && QApplication::quitOnLastWindowClosed())
        m_download_path_quit_lock.emplace();
    Application::the().ask_user_for_download_path(file, move(reply));
}

void HubConnection::app_did_handle_download_path()
{
    VERIFY(m_pending_download_paths > 0);
    if (--m_pending_download_paths == 0)
        m_download_path_quit_lock.clear();
}

void HubConnection::download_added(Hub::DownloadState download)
{
    RemoteDownloads::the().did_add(download);
}

void HubConnection::download_updated(Hub::DownloadState download)
{
    RemoteDownloads::the().did_update(download);
}

void HubConnection::detached_downloads_changed(bool active)
{
    RemoteDownloads::the().set_has_detached_downloads(active);
}

void HubConnection::download_removed(u64 id, WebView::IsPrivate is_private)
{
    RemoteDownloads::the().did_remove(id, is_private);
}

void HubConnection::pip_open(u64 view_id, u64 owner_view_id, Gfx::IntSize video_size)
{
    Application::the().open_picture_in_picture_window(view_id, owner_view_id, video_size);
}

void HubConnection::pip_hide(u64 view_id)
{
    Application::the().hide_picture_in_picture_window(view_id);
}

void HubConnection::pip_set_video_size(u64 view_id, Gfx::IntSize video_size)
{
    Application::the().set_picture_in_picture_video_size(view_id, video_size);
}

void HubConnection::pip_close(u64 view_id)
{
    Application::the().close_picture_in_picture_window(view_id);
}

void HubConnection::new_tab_page_override_changed(Optional<URL::URL> url)
{
    if (m_new_tab_page_override == url)
        return;
    m_new_tab_page_override = move(url);
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<BrowserWindow>(widget))
            window->new_tab_page_url_changed();
    }
}

void HubConnection::extension_suggestions_changed(u64 view_id, u64 load_serial, u64 query_id, Vector<WebView::ExtensionOmnibox::Suggestion> suggestions)
{
    SuggestionProvider::suggestions_changed(view_id, load_serial, query_id, move(suggestions));
}

void HubConnection::extension_default_suggestion_changed(u64 load_serial, String description)
{
    for (auto& entry : m_extension_keywords) {
        if (entry.load_serial == load_serial) {
            entry.description = move(description);
            SuggestionProvider::default_suggestion_changed(load_serial, entry.description);
            return;
        }
    }
}

void HubConnection::extension_theme_changed(u64 window_key, String colors_json)
{
    if (auto* window = as_if<BrowserWindow>(Application::window_with_hub_key(window_key))) {
        if (Theme::set_extension_colors(*window, colors_json))
            SystemAppearance::notify_widgets_of_palette_change(window);
    }
}

void HubConnection::extension_shortcuts_changed(Vector<String> shortcuts, Vector<String> private_shortcuts, Vector<Hub::ExtensionKeyword> keywords)
{
    m_extension_keywords = move(keywords);
    if (shortcuts == m_extension_shortcuts && private_shortcuts == m_private_extension_shortcuts)
        return;
    m_extension_shortcuts = move(shortcuts);
    m_private_extension_shortcuts = move(private_shortcuts);
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<BrowserWindow>(widget))
            window->update_extension_shortcuts();
    }
}

void HubConnection::extension_actions_changed(Vector<Hub::ExtensionAction> actions, bool has_loaded_extensions)
{
    set_extension_actions(move(actions), has_loaded_extensions);
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<BrowserWindow>(widget)) {
            window->toolbar().update_extensions_button();
            window->update_extension_side_panel_header();
        }
    }
}

static ExtensionSidePanel* extension_side_panel(u64 view_id)
{
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<BrowserWindow>(widget)) {
            if (auto* panel = window->extension_side_panel(view_id))
                return panel;
        }
    }
    return nullptr;
}

void HubConnection::extension_sidebar_open(u64 view_id, u64 window_key, String extension_id)
{
    if (auto* window = as_if<BrowserWindow>(Application::window_with_hub_key(window_key))) {
        window->open_extension_side_panel(view_id, move(extension_id));
        async_extension_sidebar_opened(view_id);
    } else {
        async_destroy_view(view_id);
    }
}

void HubConnection::extension_sidebar_visibility(u64 view_id, bool visible)
{
    if (auto* panel = extension_side_panel(view_id))
        panel->browser_window().set_extension_side_panel_visible(*panel, visible);
}

void HubConnection::extension_sidebar_close(u64 view_id)
{
    if (auto* panel = extension_side_panel(view_id))
        panel->browser_window().close_extension_side_panel(*panel);
}

// The popup opens in the window of the tab that it is part of, while that window shows the tab. Otherwise, the user has
// moved on before it opened, so it closes. It stays hidden until its page is ready to be seen.
void HubConnection::extension_popup_open(u64 view_id, u64 owner_view_id, String extension_id, WebView::ExtensionButton button, Gfx::IntSize size)
{
    auto* owner_view = RemoteView::find(owner_view_id);
    auto* window = Application::the().window_of_view(owner_view_id);
    auto* tab = window ? window->current_tab() : nullptr;
    if (!owner_view || !tab || !tab->is_loaded() || &tab->view() != owner_view) {
        async_extension_popup_dismissed(view_id);
        return;
    }

    // NB: The header names the extension as the Hub knows it, never as its page calls itself.
    auto extension_name = qstring_from_ak_string(extension_id);
    for (auto const& action : extension_actions()) {
        if (action.extension_id == extension_id)
            extension_name = qstring_from_ak_string(action.display_name);
    }
    window->toolbar().open_extension_popup(*owner_view, view_id, extension_id, button, extension_name, size);
}

void HubConnection::extension_popup_resize(u64 view_id, Gfx::IntSize size)
{
    if (auto* popover = ExtensionPopover::find(view_id))
        popover->set_page_size(size);
}

void HubConnection::extension_popup_show(u64 view_id)
{
    if (auto* popover = ExtensionPopover::find(view_id))
        popover->show_when_ready();
}

void HubConnection::extension_popup_close(u64 view_id)
{
    if (auto* popover = ExtensionPopover::find(view_id))
        popover->dismiss();
}

void HubConnection::extension_install_prompt(Hub::ExtensionInstallPrompt prompt, IPC::Reply<bool> reply)
{
    show_extension_install_prompt(prompt, move(reply));
}

void HubConnection::extension_permission_prompt(Hub::ExtensionPermissionPrompt prompt, IPC::Reply<bool> reply)
{
    show_extension_permission_prompt(prompt, move(reply));
}

void HubConnection::extension_notice(String title, String text)
{
    show_extension_notice(title, text);
}

void HubConnection::choose_extension_to_install()
{
    Ladybird::choose_extension_to_install();
}

void HubConnection::media_session_update(Optional<Web::MediaSession::MediaSessionState> state)
{
    if (auto* backend = Application::the().media_session_platform_backend())
        backend->update(state);
}

void HubConnection::notification_show(u64 id, u64 page_id, Optional<u64> replaces, Web::NotificationsAPI::NotificationData data, String attribution, Optional<Gfx::ShareableBitmap> icon)
{
    RefPtr<Gfx::Bitmap const> icon_bitmap;
    if (icon.has_value() && icon->is_valid())
        icon_bitmap = icon->bitmap();
    Application::the().notification_backend().show({
        .id = id,
        .page_id = Web::PageId { page_id },
        .replaces = replaces,
        .data = move(data),
        .attribution = move(attribution),
        .icon = move(icon_bitmap),
    });
}

void HubConnection::notification_close(u64 id)
{
    Application::the().notification_backend().close(id);
}

Core::GeolocationProvider* HubConnection::ensure_geolocation_provider()
{
    if (m_geolocation_provider)
        return m_geolocation_provider.ptr();

    auto provider = Core::GeolocationProvider::create();
    if (provider.is_error()) {
        dbgln("Unable to create the geolocation provider: {}", provider.error());
        return nullptr;
    }
    m_geolocation_provider = provider.release_value();
    m_geolocation_provider->on_authorization_change = [this] {
        async_geolocation_authorization_changed(m_geolocation_provider->authorization());
    };
    m_geolocation_provider->on_system_prompt_change = [this](bool is_asking_user) {
        m_geolocation_prompt = is_asking_user ? make<SystemPrompt>() : OwnPtr<SystemPrompt> {};
    };
    // A question would end full screen, and a try that fails without one looks the same as one that asks.
    m_geolocation_provider->may_ask_user_unprompted = [] {
        for (auto* widget : QApplication::topLevelWidgets()) {
            if (auto* window = as_if<BrowserWindow>(widget); window && window->fullscreen_mode().is_api_fullscreen())
                return false;
        }
        return true;
    };
    async_geolocation_authorization_changed(m_geolocation_provider->authorization());
    return m_geolocation_provider.ptr();
}

static Core::GeolocationError geolocation_provider_unavailable_error()
{
    return { Core::GeolocationError::Type::PositionUnavailable, "The location provider is not available"_string };
}

// NB: Our provider tells the Hub of changes to the system's authorization from when it exists, so the Hub has it made
//     as soon as it needs the location rather than with the first position request.
void HubConnection::geolocation_start()
{
    (void)ensure_geolocation_provider();
}

void HubConnection::geolocation_request_position(IPC::Reply<Hub::GeolocationResult> reply)
{
    auto* provider = ensure_geolocation_provider();
    if (!provider)
        return reply(geolocation_provider_unavailable_error());

    auto id = m_next_geolocation_request_id++;
    reply.on_cancelled([this, id] {
        if (auto request = m_geolocation_requests.take(id); request.has_value())
            m_geolocation_provider->cancel_current_position_request(request->provider_id);
    });
    m_geolocation_requests.set(id, { 0, move(reply) });
    auto finish = [this, id](Hub::GeolocationResult result) {
        if (auto request = m_geolocation_requests.take(id); request.has_value())
            request->reply(result);
    };
    auto request = provider->request_current_position(
        [finish](Core::GeolocationCoordinates coordinates) { finish(move(coordinates)); },
        [finish](Core::GeolocationError error) { finish(move(error)); });
    if (request.is_error())
        return finish(request.release_error());
    if (auto it = m_geolocation_requests.find(id); it != m_geolocation_requests.end())
        it->value.provider_id = request.value();
}

void HubConnection::geolocation_start_watching(u64 id)
{
    auto* provider = ensure_geolocation_provider();
    if (!provider) {
        async_geolocation_error(id, geolocation_provider_unavailable_error());
        return;
    }
    auto watch = provider->start_watching_position(
        [this, id](Core::GeolocationCoordinates coordinates) { async_geolocation_position(id, coordinates); },
        [this, id](Core::GeolocationError error) { async_geolocation_error(id, error); });
    if (watch.is_error()) {
        async_geolocation_error(id, watch.release_error());
        return;
    }
    m_geolocation_watches.set(id, watch.value());
}

void HubConnection::geolocation_stop_watching(u64 id)
{
    if (auto watch = m_geolocation_watches.take(id); watch.has_value())
        m_geolocation_provider->stop_watching_position(*watch);
}

void HubConnection::translator_detect_language(Web::TranslationLanguageSample sample, IPC::Reply<Optional<String>> reply)
{
    auto* translator = Application::the().translator();
    if (!translator)
        return reply({});
    translator->detect_language(sample, move(reply));
}

void HubConnection::translator_target_languages(String source_language, Vector<String> candidates, IPC::Reply<Vector<WebView::Translator::TargetLanguage>> reply)
{
    auto* translator = Application::the().translator();
    if (!translator)
        return reply({});
    translator->target_languages(source_language, candidates, move(reply));
}

void HubConnection::translator_create_session(u64 session_id, String source_language, String target_language, bool prefer_higher_quality)
{
    if (auto* translator = Application::the().translator())
        m_translator_sessions.set(session_id, translator->create_session(source_language, target_language, prefer_higher_quality));
}

void HubConnection::translator_choose_session_model_again(u64 session_id, bool prefer_higher_quality)
{
    if (auto session = m_translator_sessions.get(session_id); session.has_value())
        Application::the().translator()->choose_session_model_again(*session, prefer_higher_quality);
}

void HubConnection::translator_close_session(u64 session_id)
{
    if (auto session = m_translator_sessions.take(session_id); session.has_value())
        Application::the().translator()->close_session(*session);
}

void HubConnection::translator_translate(u64 session_id, Web::TranslationUnit unit, IPC::Reply<Optional<Vector<Web::TranslationRun>>> reply)
{
    auto session = m_translator_sessions.get(session_id);
    if (!session.has_value())
        return reply({});
    Application::the().translator()->translate(*session, move(unit), move(reply));
}

void HubConnection::translator_open_language_download_settings()
{
    if (auto* translator = Application::the().translator())
        translator->open_language_download_settings();
}

void HubConnection::capture_request_authorization(WebView::CaptureDevice device, IPC::Reply<WebView::CaptureAuthorization> reply)
{
    auto* authorizer = Application::the().capture_authorizer();
    if (!authorizer)
        return reply(WebView::CaptureAuthorization::Authorized);
    if (authorizer->authorization(device) != WebView::CaptureAuthorization::NotDetermined)
        return authorizer->request_authorization(device, move(reply));
    authorizer->request_authorization(device, [reply = move(reply), prompt = make<SystemPrompt>()](WebView::CaptureAuthorization authorization) mutable {
        reply(authorization);
    });
}

void HubConnection::system_prompt_did_open()
{
    m_system_prompts_of_hub.append(make<SystemPrompt>());
}

void HubConnection::system_prompt_did_close()
{
    if (!m_system_prompts_of_hub.is_empty())
        (void)m_system_prompts_of_hub.take_last();
}

void HubConnection::default_browser_make_default(IPC::Reply<WebView::MakeDefaultBrowserResult> reply)
{
    auto* default_browser = Application::the().default_browser();
    if (!default_browser)
        return reply({ .failed = true, .system_message = {} });
    default_browser->make_default(move(reply));
}

// NB: The gamepads are read here, as the Hub links no platform input library. The Hub decides which pages learn of them.
void HubConnection::gamepad_start(bool ignore_system_gamepads)
{
    if (m_gamepad_source)
        return;
    m_gamepad_source = make<Gamepad::SDLGamepadSource>(ignore_system_gamepads ? Gamepad::IgnoreSystemGamepads::Yes : Gamepad::IgnoreSystemGamepads::No);
    m_gamepad_source->on_gamepad_connected = [this](auto description, auto state) {
        async_gamepad_connected(description, state);
    };
    m_gamepad_source->on_gamepad_disconnected = [this](auto handle) {
        async_gamepad_disconnected(handle);
    };
    m_gamepad_source->on_gamepad_states_changed = [this](auto states) {
        if (!states.is_empty())
            async_gamepad_states_changed(states);
    };
    m_gamepad_source->start();
}

void HubConnection::gamepad_set_polling(bool polling)
{
    if (m_gamepad_source)
        m_gamepad_source->set_polling(polling);
}

void HubConnection::gamepad_rumble(u32 handle, u16 low_frequency_magnitude, u16 high_frequency_magnitude, u32 duration_ms)
{
    if (m_gamepad_source)
        m_gamepad_source->rumble(handle, low_frequency_magnitude, high_frequency_magnitude, duration_ms);
}

void HubConnection::gamepad_rumble_triggers(u32 handle, u16 left_magnitude, u16 right_magnitude, u32 duration_ms)
{
    if (m_gamepad_source)
        m_gamepad_source->rumble_triggers(handle, left_magnitude, right_magnitude, duration_ms);
}

// The Hub picks its own tag for each document, and the platform gets a tag of its own the first time one is used.
WebView::SpellChecker::DocumentTag HubConnection::spell_document_tag(WebView::SpellChecker& spell_checker, i64 document_tag)
{
    return m_spell_document_tags.ensure(document_tag, [&] { return spell_checker.create_document_tag(); });
}

void HubConnection::spell_checker_close_document(i64 document_tag)
{
    auto native_tag = m_spell_document_tags.take(document_tag);
    if (auto* spell_checker = Application::the().spell_checker(); spell_checker && native_tag.has_value())
        spell_checker->close_document_tag(*native_tag);
}

void HubConnection::spell_checker_check(i64 document_tag, Utf16String text, IPC::Reply<Vector<Web::SpellingError>> reply)
{
    auto* spell_checker = Application::the().spell_checker();
    if (!spell_checker)
        return reply({});
    spell_checker->check(spell_document_tag(*spell_checker, document_tag), text, move(reply));
}

void HubConnection::spell_checker_guesses(i64 document_tag, Utf16String word, IPC::Reply<Vector<Utf16String>> reply)
{
    auto* spell_checker = Application::the().spell_checker();
    if (!spell_checker)
        return reply({});
    spell_checker->guesses(spell_document_tag(*spell_checker, document_tag), word, move(reply));
}

void HubConnection::spell_checker_ignore(i64 document_tag, Utf16String word)
{
    if (auto* spell_checker = Application::the().spell_checker())
        spell_checker->ignore(spell_document_tag(*spell_checker, document_tag), word);
}

void HubConnection::spell_checker_learn(i64 document_tag, Utf16String word)
{
    if (auto* spell_checker = Application::the().spell_checker())
        spell_checker->learn(spell_document_tag(*spell_checker, document_tag), word);
}

void HubConnection::spell_checker_suggest(i64 document_tag, Utf16String text, u32 caret_offset, IPC::Reply<Optional<Web::WritingSuggestion>> reply)
{
    auto* spell_checker = Application::the().spell_checker();
    if (!spell_checker)
        return reply({});
    spell_checker->suggest(spell_document_tag(*spell_checker, document_tag), text, caret_offset, move(reply));
}

void HubConnection::spell_checker_find_text_replacement(i64 document_tag, Utf16String text, IPC::Reply<Optional<Web::TextReplacement>> reply)
{
    auto* spell_checker = Application::the().spell_checker();
    if (!spell_checker)
        return reply({});
    spell_checker->find_text_replacement(spell_document_tag(*spell_checker, document_tag), text, move(reply));
}

void HubConnection::app_focus_view_from_notification(u64 view_id)
{
    Application::the().focus_view_from_notification(view_id);
}

void HubConnection::app_open_url_in_new_tab_from_notification(URL::URL url, Optional<u64> view_id, WebView::IsPrivate is_private)
{
    Application::the().open_url_in_new_tab_from_notification(url, view_id, is_private);
}

void HubConnection::external_url_resolve_handler(URL::URL url, IPC::Reply<Optional<u64>, String, bool> reply)
{
    Application::the().resolve_external_url_handler_for_hub(url, move(reply));
}

void HubConnection::external_url_launch(u64 handler_id, URL::URL url, IPC::Reply<bool> reply)
{
    Application::the().launch_external_url(handler_id, url, move(reply));
}

void HubConnection::external_url_release_handler(u64 handler_id)
{
    Application::the().release_external_url_handler(handler_id);
}

void HubConnection::fetch_platform_features_description(Function<void(ByteString)> callback)
{
    async_request_platform_features_description([callback = move(callback)](auto reply) {
        callback(reply.is_error() ? ByteString {} : reply.release_value());
    });
}

void HubConnection::app_open_new_tab(Vector<URL::URL> urls)
{
    if (auto& application = Application::the(); application.on_new_tab)
        application.on_new_tab(urls);
}

void HubConnection::app_open_new_window(Vector<URL::URL> urls, WebView::IsPrivate is_private)
{
    if (auto& application = Application::the(); application.on_new_window)
        application.on_new_window(urls, is_private);
}

void HubConnection::web_ui_opened(u64 web_ui_id, u64 view_id, String host, WebView::IsPrivate is_private)
{
    Application::web_ui_pages().page_opened(web_ui_id, view_id, host, is_private);
}

void HubConnection::web_ui_message(u64 web_ui_id, String name, JsonValue data)
{
    Application::web_ui_pages().page_received_message(web_ui_id, name, data);
}

void HubConnection::web_ui_closed(u64 web_ui_id)
{
    Application::web_ui_pages().page_closed(web_ui_id);
}

void HubConnection::devtools_detached(u64 web_ui_id, WebView::DevToolsDetachReason reason)
{
    if (auto* pane = DevToolsPane::for_page(web_ui_id))
        pane->did_detach(reason);
}

void HubConnection::bring_devtools_to_front(u64 web_ui_id)
{
    // NB: Docked tools show as the user comes back to their tab.
    if (auto* pane = DevToolsPane::for_page(web_ui_id); pane && !pane->is_docked())
        pane->bring_to_front();
}

void HubConnection::settings_changed(ByteString settings_json, u64 last_applied_change_id)
{
    Application::settings().follow_hub(settings_json, last_applied_change_id);
}

void HubConnection::private_host_settings_forgotten()
{
    Application::settings().forget_private_host_settings();
}

void HubConnection::view_refresh_extension_menu(u64 view_id, u64 request_id, WebView::ExtensionMenu menu)
{
    if (auto* view = RemoteView::find(view_id); view && view->extension_menu_request_id == request_id && view->on_refresh_extension_menu)
        view->on_refresh_extension_menu(menu);
}

void HubConnection::view_request_context_menu(u64 view_id, WebView::ContextMenuRequest request)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_request_context_menu(request);
}

void HubConnection::view_visited_page(u64 view_id, URL::URL url, Optional<String> title, WebView::HistoryVisitTransition transition)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_visit_page(url, title, transition);
}

void HubConnection::view_visited_page_title_change(u64 view_id, URL::URL url, String title)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_change_visited_page_title(url, title);
}

void HubConnection::view_session_history_changed(u64 view_id, WebView::SessionHistorySnapshot history, URL::URL url)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_change_session_history(move(history), move(url));
}

void HubConnection::view_did_make_link_to_highlight(u64 view_id, Optional<URL::URL> url)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_make_link_to_highlight(move(url));
}

void HubConnection::view_update_zoom(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_update_zoom();
}

void HubConnection::view_navigation_load_start(u64 view_id, URL::URL url)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_start_navigation_load(url);
}

void HubConnection::view_navigation_load_finish(u64 view_id, URL::URL url)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_finish_navigation_load(url);
}

void HubConnection::view_state_changed(u64 view_id, Hub::ViewState state)
{
    if (auto* view = RemoteView::find(view_id)) {
        // NB: Whether the page is bookmarked depends on its URL alone, and most state changes leave that as it is.
        auto url_changed = view->url() != state.url;
        view->set_state(move(state));
        if (url_changed)
            view->update_bookmark_action();
        // NB: The application actions follow the active view only, and background tabs change state often.
        if (Application::the().actions_follow_view(*view))
            Application::the().update_actions_for_active_view();
    }
}

void HubConnection::view_load_finish(u64 view_id, URL::URL url)
{
    auto* view = RemoteView::find(view_id);
    if (!view)
        return;
    view->did_finish_loading(url);
    if (view->on_load_finish)
        view->on_load_finish(move(url));
}

void HubConnection::view_activate_tab(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_activate_tab)
        view->on_activate_tab();
}

void HubConnection::view_activate_tab_and_window(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_activate_tab_and_window)
        view->on_activate_tab_and_window();
}

void HubConnection::view_set_tab_successor(u64 view_id, Optional<u64> successor_id)
{
    if (auto* view = RemoteView::find(view_id))
        view->set_tab_successor(successor_id);
}

void HubConnection::view_discard(u64 view_id, u64 generation)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_discard)
        view->on_discard(generation);
}

void HubConnection::view_close(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_close)
        view->on_close();
}

void HubConnection::view_link_hover(u64 view_id, URL::URL url)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_link_hover)
        view->on_link_hover(move(url));
}

void HubConnection::view_link_unhover(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_link_unhover)
        view->on_link_unhover();
}

void HubConnection::view_title_change(u64 view_id, Utf16String title)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_title_change)
        view->on_title_change(move(title));
}

void HubConnection::view_url_change(u64 view_id, URL::URL url)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_url_change)
        view->on_url_change(move(url));
}

void HubConnection::view_loading_state_change(u64 view_id, bool is_loading)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_loading_state_change)
        view->on_loading_state_change(move(is_loading));
}

void HubConnection::view_top_level_navigation_commit(u64 view_id, bool commits_load)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_top_level_navigation_commit)
        view->on_top_level_navigation_commit(commits_load);
}

void HubConnection::view_browser_history_traversal_complete(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_browser_history_traversal_complete)
        view->on_browser_history_traversal_complete();
}

void HubConnection::view_cursor_change(u64 view_id, Gfx::Cursor cursor)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_cursor_change)
        view->on_cursor_change(move(cursor));
}

void HubConnection::view_input_method_state_change(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_input_method_state_change)
        view->on_input_method_state_change();
}

void HubConnection::view_enter_tooltip_area(u64 view_id, ByteString tooltip)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_enter_tooltip_area)
        view->on_enter_tooltip_area(move(tooltip));
}

void HubConnection::view_leave_tooltip_area(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_leave_tooltip_area)
        view->on_leave_tooltip_area();
}

void HubConnection::view_content_blocking_change(u64 view_id, WebView::ContentBlockingSnapshot snapshot)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_content_blocking_change)
        view->on_content_blocking_change(move(snapshot));
}

void HubConnection::view_request_alert(u64 view_id, URL::Origin origin, Utf16String message, IPC::Reply<> reply)
{
    withdraw_when_cancelled(reply, view_id, &RemoteView::on_withdraw_dialog);
    if (auto* view = RemoteView::find(view_id); view && view->on_request_alert)
        view->on_request_alert(move(origin), move(message), move(reply));
    else
        reply();
}

void HubConnection::view_request_confirm(u64 view_id, URL::Origin origin, Utf16String message, IPC::Reply<bool> reply)
{
    withdraw_when_cancelled(reply, view_id, &RemoteView::on_withdraw_dialog);
    if (auto* view = RemoteView::find(view_id); view && view->on_request_confirm)
        view->on_request_confirm(move(origin), move(message), move(reply));
    else
        reply(false);
}

void HubConnection::view_request_prompt(u64 view_id, URL::Origin origin, Utf16String message, Utf16String default_value, IPC::Reply<Optional<Utf16String>> reply)
{
    withdraw_when_cancelled(reply, view_id, &RemoteView::on_withdraw_dialog);
    if (auto* view = RemoteView::find(view_id); view && view->on_request_prompt)
        view->on_request_prompt(move(origin), move(message), move(default_value), move(reply));
    else
        reply({});
}

void HubConnection::view_request_authentication(u64 view_id, URL::URL url, bool navigates_top_level_traversable, IPC::Reply<Optional<Utf16String>, Utf16String> reply)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_request_authentication)
        view->on_request_authentication(url, navigates_top_level_traversable, move(reply));
    else
        reply({}, {});
}

void HubConnection::view_page_cover_change(u64 view_id, bool is_covered)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_page_cover_change)
        view->on_page_cover_change(is_covered);
}

void HubConnection::view_request_set_prompt_text(u64 view_id, Utf16String message)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_request_set_prompt_text)
        view->on_request_set_prompt_text(move(message));
}

void HubConnection::view_before_browser_initiated_navigation(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_before_browser_initiated_navigation)
        view->on_before_browser_initiated_navigation();
}

void HubConnection::view_history_traversal_from_input(u64 view_id, u64 input_id)
{
    if (auto* view = RemoteView::find(view_id))
        view->did_traverse_history_from_input(input_id);
}

void HubConnection::view_request_accept_dialog(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_request_accept_dialog)
        view->on_request_accept_dialog();
}

void HubConnection::view_request_dismiss_dialog(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_request_dismiss_dialog)
        view->on_request_dismiss_dialog();
}

void HubConnection::view_request_website_issue_report(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_request_website_issue_report)
        view->on_request_website_issue_report();
}

void HubConnection::view_request_screenshot(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_request_screenshot)
        view->on_request_screenshot();
}

void HubConnection::view_accessibility_tree_received(u64 view_id, u64 sequence, WebView::EncodedAccessibilityTree tree)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_accessibility_tree_received)
        view->on_accessibility_tree_received(move(sequence), move(tree));
}

void HubConnection::view_accessibility_tree_changed(u64 view_id, u64 base_sequence, u64 sequence, WebView::EncodedAccessibilityTreeDelta delta)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_accessibility_tree_changed)
        view->on_accessibility_tree_changed(move(base_sequence), move(sequence), move(delta));
}

void HubConnection::view_accessibility_focus_changed(u64 view_id, i64 node_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_accessibility_focus_changed)
        view->on_accessibility_focus_changed(move(node_id));
}

void HubConnection::view_restore_window(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_restore_window)
        view->on_restore_window();
}

void HubConnection::view_reposition_window(u64 view_id, Gfx::IntPoint position)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_reposition_window)
        view->on_reposition_window(move(position));
}

void HubConnection::view_resize_window(u64 view_id, Gfx::IntSize size)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_resize_window)
        view->on_resize_window(move(size));
}

void HubConnection::view_maximize_window(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_maximize_window)
        view->on_maximize_window();
}

void HubConnection::view_minimize_window(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_minimize_window)
        view->on_minimize_window();
}

void HubConnection::view_fullscreen_window(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_fullscreen_window)
        view->on_fullscreen_window();
}

void HubConnection::view_exit_fullscreen_window(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_exit_fullscreen_window)
        view->on_exit_fullscreen_window();
}

void HubConnection::view_pointer_lock_change(u64 view_id, bool locked, String host)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_pointer_lock_change)
        view->on_pointer_lock_change(locked, host);
}

void HubConnection::view_request_color_picker(u64 view_id, u64 picker_id, Color current_color)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_request_color_picker)
        view->on_request_color_picker(picker_id, move(current_color));
    else
        async_view_color_picker_update(view_id, picker_id, Optional<Color> {}, Web::HTML::ColorPickerUpdateState::Closed);
}

void HubConnection::view_withdraw_color_picker(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_withdraw_color_picker)
        view->on_withdraw_color_picker();
}

void HubConnection::view_request_paste_confirmation(u64 view_id, IPC::Reply<bool> reply)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_request_paste_confirmation)
        view->on_request_paste_confirmation(move(reply));
    else
        reply(false);
}

void HubConnection::view_request_display_capture_choice(u64 view_id, ScreenCapture::SelectionOptions options, URL::Origin origin_of_asking_document, IPC::Reply<Optional<WebView::DisplayCaptureChoice>> reply)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_request_display_capture_choice)
        view->on_request_display_capture_choice(options, origin_of_asking_document, move(reply));
    else
        reply({});
}

void HubConnection::view_tab_indicator_change(u64 view_id, WebView::TabIndicator indicator, bool visible)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_tab_indicator_change)
        view->on_tab_indicator_change(move(indicator), move(visible));
}

void HubConnection::view_request_file_picker(u64 view_id, Web::HTML::FileFilter accepted_file_types, Web::HTML::AllowMultipleFiles allow_multiple_files, IPC::Reply<Vector<Web::HTML::SelectedFile>> reply)
{
    withdraw_when_cancelled(reply, view_id, &RemoteView::on_withdraw_file_picker);
    if (auto* view = RemoteView::find(view_id); view && view->on_request_file_picker)
        view->on_request_file_picker(move(accepted_file_types), move(allow_multiple_files), move(reply));
    else
        reply({});
}

void HubConnection::view_show_validation_message(u64 view_id, Gfx::IntPoint position, Utf16String message)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_show_validation_message)
        view->on_show_validation_message(position, message);
}

void HubConnection::view_update_select_dropdown(u64 view_id, Gfx::IntRect select_rect, float item_font_size, Vector<Web::HTML::SelectItem> items)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_update_select_dropdown)
        view->on_update_select_dropdown(select_rect, item_font_size, move(items));
}

void HubConnection::view_request_select_dropdown(u64 view_id, Gfx::IntRect select_rect, float item_font_size, Vector<Web::HTML::SelectItem> items, IPC::Reply<Optional<u32>> reply)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_request_select_dropdown)
        view->on_request_select_dropdown(select_rect, item_font_size, move(items), move(reply));
    else
        reply({});
}

void HubConnection::view_picture_in_picture_control_activated(u64 view_id, Compositing::PictureInPictureControl control)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_picture_in_picture_control_activated)
        view->on_picture_in_picture_control_activated(move(control));
}

void HubConnection::view_find_in_page(u64 view_id, size_t current_match_index, Optional<size_t> total_match_count)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_find_in_page)
        view->on_find_in_page(move(current_match_index), move(total_match_count));
}

void HubConnection::view_page_background_color_change(u64 view_id, Gfx::Color color)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_page_background_color_change)
        view->on_page_background_color_change(move(color));
}

void HubConnection::view_screen_wake_lock_state_changed(u64 view_id, Web::ScreenWakeLockState state)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_screen_wake_lock_state_changed)
        view->on_screen_wake_lock_state_changed(move(state));
}

void HubConnection::view_web_content_crashed(u64 view_id, WebView::ViewImplementation::WebContentCrashReason reason)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_web_content_crashed)
        view->on_web_content_crashed(move(reason));
}

void HubConnection::view_crash_overlay_state_change(u64 view_id, bool active)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_crash_overlay_state_change)
        view->on_crash_overlay_state_change(move(active));
}

void HubConnection::view_crash_report_saved(u64 view_id)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_crash_report_saved)
        view->on_crash_report_saved();
}

void HubConnection::view_performance_stats(u64 view_id, WebView::TabPerformanceStats stats)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_performance_stats)
        view->on_performance_stats(move(stats));
}

void HubConnection::view_compositor_layers_change(u64 view_id, Compositing::CompositorLayersDescription layers)
{
    if (auto* view = RemoteView::find(view_id); view && view->on_compositor_layers_change)
        view->on_compositor_layers_change(layers);
}

}
