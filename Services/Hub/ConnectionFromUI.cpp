/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/Array.h>
#include <Hub/Application.h>
#include <Hub/ConnectionFromUI.h>
#include <Hub/Proxies.h>
#include <LibCore/Environment.h>
#include <LibCore/EventLoop.h>
#include <LibHTTP/HeaderList.h>
#include <LibRequests/RequestClient.h>
#include <LibWebCommon/Loader/UserAgent.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CaptureAuthorizer.h>
#include <LibWebView/CrashReportStore.h>
#include <LibWebView/DefaultBrowser.h>
#include <LibWebView/ExtensionActions.h>
#include <LibWebView/ExtensionMenus.h>
#include <LibWebView/ExtensionPlaces.h>
#include <LibWebView/ExtensionPopup.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/GamepadManager.h>
#include <LibWebView/PageHost.h>
#include <LibWebView/PageTranslation.h>
#include <LibWebView/ProcessSnapshot.h>
#include <LibWebView/ReportSubmission.h>
#include <LibWebView/Settings.h>
#include <LibWebView/TabPerformanceMonitor.h>
#include <LibWebView/UpdateCheck.h>
#include <LibWebView/WebCompatReport.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebUI/ApplicationWebUI.h>

namespace Hub {

static ConnectionFromUI* s_the;

ConnectionFromUI::ConnectionFromUI(NonnullOwnPtr<IPC::Transport> transport)
    : IPC::ConnectionFromClient<HubClientEndpoint, HubServerEndpoint>(*this, move(transport), 1)
{
    s_the = this;

    WebView::ExtensionTabs::set_ui_window_request_handler([this](WebView::WindowRequest const& request) {
        async_window_request(request);
    });
    WebView::ExtensionPlaces::set_ui_history_search_handler([this](WebView::ExtensionHistorySearch const& search) {
        async_extension_history_search(search);
    });
    WebView::ExtensionPlaces::set_ui_bookmarks_handler([this](u64 request_id) {
        async_extension_bookmarks_read(request_id);
    });
    WebView::ExtensionPlaces::set_ui_sessions_handler([this](u64 request_id, bool restore, Optional<u64> closed_tab_id) {
        async_extension_sessions_request(request_id, restore, closed_tab_id);
    });

    // NB: The UI reads the gamepads.
    WebView::GamepadManager::the().set_source(make<GamepadSourceInUI>());
    Application::settings().on_persist = [this](JsonValue const& settings) {
        async_settings_changed(settings.serialized().to_byte_string(), m_last_applied_settings_change_id);
    };
    Application::settings().on_private_host_settings_forgotten = [this] {
        async_private_host_settings_forgotten();
    };
    WebView::ApplicationWebUI::set_callbacks({
        .on_open = [this](u64 id, String const& host, WebView::IsPrivate is_private) { async_web_ui_opened(id, host, is_private); },
        .on_message = [this](u64 id, String name, JsonValue data) { async_web_ui_message(id, move(name), move(data)); },
        .on_close = [this](u64 id) { async_web_ui_closed(id); },
    });
    (void)WebView::TabPerformanceMonitor::the();

    auto& browser_process = Application::the().browser_process();
    browser_process.on_new_tab = [this](auto const& urls) { async_app_open_new_tab(urls); };
    browser_process.on_new_window = [this](auto const& urls, WebView::IsPrivate is_private) { async_app_open_new_window(urls, is_private); };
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
}

ConnectionFromUI* ConnectionFromUI::the()
{
    return s_the;
}

void ConnectionFromUI::die()
{
    // The UI is gone, which ends the browser, however that came to be.
    Core::EventLoop::current().quit(0);
}

// What the UI knows an input event by, while the Hub has it. The event carries it through the view's queue, in place of
// the data about the event that only the UI can hold. Once the event is gone, the UI can let go of that data.
struct InputFromUI final : public Web::BrowserInputData {
    InputFromUI(u64 view_id, u64 input_id)
        : view_id(view_id)
        , input_id(input_id)
    {
    }

    virtual ~InputFromUI() override
    {
        if (auto* ui = ConnectionFromUI::the())
            ui->async_view_release_input(view_id, input_id);
    }

    u64 view_id { 0 };
    u64 input_id { 0 };
};

Optional<u64> ConnectionFromUI::input_id_of(Web::BrowserInputData const* browser_data)
{
    if (auto const* input_from_ui = as_if<InputFromUI>(browser_data))
        return input_from_ui->input_id;
    return {};
}

template<typename EventType>
static void enqueue_input_from_ui(View& view, u64 input_id, EventType event)
{
    event.browser_data = make<InputFromUI>(view.view_id(), input_id);
    view.enqueue_input_event(move(event));
    view.push_state_to_ui();
}

void ConnectionFromUI::view_enqueue_key_event(u64 view_id, u64 input_id, Web::KeyEvent event)
{
    if (auto* view = find_view_accepting_input(view_id))
        enqueue_input_from_ui(*view, input_id, move(event));
}

void ConnectionFromUI::view_enqueue_mouse_event(u64 view_id, u64 input_id, Web::MouseEvent event)
{
    if (auto* view = find_view_accepting_input(view_id))
        enqueue_input_from_ui(*view, input_id, move(event));
}

void ConnectionFromUI::view_enqueue_drag_event(u64 view_id, u64 input_id, Web::DragEvent event)
{
    if (auto* view = find_view_accepting_input(view_id))
        enqueue_input_from_ui(*view, input_id, move(event));
}

void ConnectionFromUI::view_enqueue_pinch_event(u64 view_id, Web::PinchEvent event)
{
    if (auto* view = find_view_accepting_input(view_id)) {
        view->enqueue_input_event(move(event));
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::release_backing_store(u64 page_id, i32 bitmap_id)
{
    // NB: A page can outlive its view, and a view can stop showing a page, so this goes by the page.
    Web::PageId id { page_id };
    auto client = WebView::WebContentClient::client_for_compositor_context_id(Web::compositor_context_id_for_page(id));
    if (!client.has_value())
        return;
    if (auto* page = client->page(id))
        page->release_presented_bitmap(bitmap_id);
}

void ConnectionFromUI::did_refresh_display(u64 display_id, MonotonicTime refresh_time, AK::Duration refresh_interval)
{
    WebView::Application::the().notify_compositor_display_refreshed(display_id, refresh_time, refresh_interval);
}

void ConnectionFromUI::view_answer(u64 view_id, u64 answer_id, bool answer)
{
    if (auto* view = find_view(view_id)) {
        view->did_get_answer(answer_id, answer);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_answer_permission_request(u64 view_id, u64 answer_id, Web::Permissions::PromptOutcome outcome)
{
    if (auto* view = find_view(view_id)) {
        view->did_get_permission_answer(answer_id, outcome);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_answer_passkey_choice(u64 view_id, u64 answer_id, Optional<u32> index)
{
    if (auto* view = find_view(view_id))
        view->did_get_passkey_choice(answer_id, index);
}

void ConnectionFromUI::view_answer_pin(u64 view_id, u64 answer_id, Optional<String> pin)
{
    if (auto* view = find_view(view_id))
        view->did_get_pin(answer_id, move(pin));
}

void ConnectionFromUI::active_view_changed(Optional<u64> view_id)
{
    Application::the().set_active_view(view_id);
}

void ConnectionFromUI::window_did_report(WebView::WindowReport report)
{
    (void)WebView::ExtensionTabs::window_did_report(report);
}

void ConnectionFromUI::window_request_done(u64 request_id, Optional<String> error, Optional<u64> window_key)
{
    WebView::ExtensionTabs::window_request_done(request_id, move(error), window_key);
}

void ConnectionFromUI::extension_history_search_done(u64 search_id, Vector<WebView::ExtensionHistoryPage> pages)
{
    WebView::ExtensionPlaces::history_search_done(search_id, pages);
}

void ConnectionFromUI::extension_closed_tabs_read(u64 request_id, String closed_tabs_json)
{
    WebView::ExtensionPlaces::closed_tabs_read(request_id, closed_tabs_json);
}

void ConnectionFromUI::extension_closed_tab_restored(u64 request_id, Optional<String> error, u64 tab_id)
{
    WebView::ExtensionPlaces::closed_tab_restored(request_id, error, tab_id);
}

void ConnectionFromUI::closed_tabs_changed()
{
    WebView::ExtensionPlaces::closed_tabs_changed();
}

void ConnectionFromUI::history_page_visited(WebView::ExtensionHistoryPage page)
{
    WebView::ExtensionPlaces::history_page_visited(page);
}

void ConnectionFromUI::history_pages_removed(bool all_history, Vector<String> urls)
{
    WebView::ExtensionPlaces::history_pages_removed(all_history, urls);
}

void ConnectionFromUI::extension_bookmarks_read(u64 request_id, String items_json)
{
    WebView::ExtensionPlaces::bookmarks_read(request_id, items_json);
}

void ConnectionFromUI::answer_clipboard_text(u64 request_id, Utf16String text)
{
    Application::the().did_read_clipboard_text(request_id, move(text));
}

void ConnectionFromUI::answer_clipboard_item(u64 request_id, Web::Clipboard::SystemClipboardItem item)
{
    Application::the().did_read_clipboard_item(request_id, move(item));
}

void ConnectionFromUI::answer_download_path(u64 request_id, Optional<ByteString> path)
{
    Application::the().did_get_download_path(request_id, move(path));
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
    async_download_added(state_of_download(download));
}

void ConnectionFromUI::download_updated(WebView::FileDownloader::Download const& download)
{
    async_download_updated(state_of_download(download));
}

void ConnectionFromUI::download_removed(u64 id, WebView::IsPrivate is_private)
{
    async_download_removed(id, is_private);
}

void ConnectionFromUI::cancel_download(u64 id)
{
    Application::the().file_downloader().cancel_download(id);
}

void ConnectionFromUI::pause_download(u64 id)
{
    Application::the().file_downloader().pause_download(id);
}

void ConnectionFromUI::resume_download(u64 id)
{
    Application::the().file_downloader().resume_download(id);
}

void ConnectionFromUI::retry_download(u64 id)
{
    Application::the().file_downloader().retry_download(id);
}

void ConnectionFromUI::remove_inactive_download(u64 id)
{
    Application::the().file_downloader().remove_inactive_download(id);
}

void ConnectionFromUI::prune_inactive_downloads(WebView::IsPrivate is_private)
{
    Application::the().file_downloader().prune_inactive_downloads(is_private);
}

void ConnectionFromUI::pause_active_downloads()
{
    Application::the().file_downloader().pause_active_downloads();
}

void ConnectionFromUI::cancel_unresumable_downloads()
{
    Application::the().file_downloader().cancel_unresumable_downloads();
}

void ConnectionFromUI::set_extension_pinned(String extension_id, bool pinned)
{
    Application::the().set_extension_pinned(extension_id, pinned);
}

void ConnectionFromUI::extension_sidebar_opened(u64 view_id)
{
    Application::the().extension_sidebar_opened(view_id);
}

void ConnectionFromUI::extension_command_activated(u64 view_id, String shortcut)
{
    auto* view = find_view(view_id);
    if (view && view->is_tab())
        WebView::ExtensionActions::dispatch_command(*view, shortcut);
}

void ConnectionFromUI::extension_action_clicked(u64 owner_view_id, String extension_id, bool sidebar)
{
    // NB: The UI shows the toolbar buttons of extensions in the windows of tabs.
    auto* view = find_view(owner_view_id);
    if (!view || !view->is_tab()) {
        dbgln("Hub: The popup of an extension can only open for a tab, which the view {} is not", owner_view_id);
        return;
    }
    if (auto result = sidebar ? WebView::ExtensionActions::toggle_sidebar(*view, extension_id) : WebView::ExtensionActions::click(*view, extension_id); result.is_error())
        dbgln("Hub: Unable to run the toolbar button of the extension {}: {}", extension_id, result.error());
}

Messages::HubServer::ExtensionButtonMenuItemsResponse ConnectionFromUI::extension_button_menu_items(u64 owner_view_id, String extension_id)
{
    auto* view = find_view(owner_view_id);
    if (!view || !view->is_tab())
        return Vector<WebView::ExtensionMenu> {};
    return WebView::ExtensionMenus::button_menu_for(*view, extension_id);
}

void ConnectionFromUI::open_extension_options_page(u64 owner_view_id, String extension_id)
{
    auto* view = find_view(owner_view_id);
    if (!view || !view->is_tab())
        return;
    if (auto result = WebView::ExtensionActions::open_options_page(*view, extension_id); result.is_error())
        dbgln("Hub: Unable to open the options page of the extension {}: {}", extension_id, result.error());
}

// The popup takes input once the user sees it, so that no input meant for what was there before lands on it as it
// appears. As it resizes, it is the extension's page that changes, which the user already sees.
void ConnectionFromUI::extension_popup_did_show(u64 view_id)
{
    if (auto* popup = Application::the().extension_popup_with_view(view_id))
        popup->view().set_accepts_input(true);
}

void ConnectionFromUI::extension_popup_dismissed(u64 view_id)
{
    if (auto* popup = Application::the().extension_popup_with_view(view_id))
        Application::the().close_extension_popup(popup->owner_view_id());
}

// NB: The path is one that the user picked in the UI's file dialog. The Hub copies the package into the profile and
//     judges that copy, so nothing is installed that the user did not see the prompt of.
void ConnectionFromUI::install_extension_from_file(ByteString path)
{
    Application::the().begin_extension_install(path);
}

void ConnectionFromUI::answer_extension_install(u64 request_id, bool accepted)
{
    Application::the().answer_extension_install(request_id, accepted);
}

void ConnectionFromUI::answer_extension_permission_prompt(u64 request_id, bool accepted)
{
    Application::the().answer_extension_permission_prompt(request_id, accepted);
}

void ConnectionFromUI::pip_did_resize(u64 view_id, Gfx::IntSize size)
{
    if (auto* window = PictureInPictureWindowInUI::find(view_id))
        window->did_resize(size);
}

void ConnectionFromUI::pip_did_close(u64 view_id, bool video_keeps_playing)
{
    if (auto* window = PictureInPictureWindowInUI::find(view_id))
        window->did_close(video_keeps_playing);
}

void ConnectionFromUI::geolocation_position(u64 id, Core::GeolocationCoordinates coordinates)
{
    if (auto* provider = GeolocationProviderInUI::the())
        provider->did_receive_position(id, move(coordinates));
}

void ConnectionFromUI::geolocation_error(u64 id, Core::GeolocationError error)
{
    if (auto* provider = GeolocationProviderInUI::the())
        provider->did_receive_error(id, move(error));
}

void ConnectionFromUI::geolocation_authorization_changed(Core::GeolocationAuthorization authorization)
{
    if (auto* provider = GeolocationProviderInUI::the())
        provider->did_change_authorization(authorization);
}

void ConnectionFromUI::capture_authorization_changed(WebView::CaptureDevice device, WebView::CaptureAuthorization authorization)
{
    // The authorizer starts from what the UI reported when it connected, so it has to exist to take a change.
    Application::the().capture_authorizer();
    if (auto* authorizer = CaptureAuthorizerInUI::the())
        authorizer->did_change_authorization(device, authorization);
}

void ConnectionFromUI::default_browser_status_changed(WebView::DefaultBrowserStatus status)
{
    Application::the().default_browser().did_read_status(status);
}

void ConnectionFromUI::default_browser_make_default_finished(bool failed, Optional<String> system_message)
{
    if (auto* default_browser = DefaultBrowserInUI::the())
        default_browser->did_make_default({ .failed = failed, .system_message = move(system_message) });
}

void ConnectionFromUI::gamepad_connected(Web::Gamepad::GamepadDescription description, Web::Gamepad::GamepadState state)
{
    if (auto* source = GamepadSourceInUI::the(); source && source->on_gamepad_connected)
        source->on_gamepad_connected(move(description), move(state));
}

void ConnectionFromUI::gamepad_disconnected(u32 handle)
{
    if (auto* source = GamepadSourceInUI::the(); source && source->on_gamepad_disconnected)
        source->on_gamepad_disconnected(handle);
}

void ConnectionFromUI::gamepad_states_changed(Vector<Web::Gamepad::GamepadState> states)
{
    if (auto* source = GamepadSourceInUI::the(); source && source->on_gamepad_states_changed)
        source->on_gamepad_states_changed(move(states));
}

void ConnectionFromUI::translator_language_detected(u64 request_id, Optional<String> language)
{
    if (auto* translator = TranslatorInUI::the())
        translator->did_detect_language(request_id, move(language));
}

void ConnectionFromUI::translator_target_languages_ready(u64 request_id, Vector<WebView::Translator::TargetLanguage> target_languages)
{
    if (auto* translator = TranslatorInUI::the())
        translator->did_get_target_languages(request_id, move(target_languages));
}

void ConnectionFromUI::translator_translation_finished(u64 request_id, Optional<Vector<Web::TranslationRun>> runs)
{
    if (auto* translator = TranslatorInUI::the())
        translator->did_translate(request_id, move(runs));
}

void ConnectionFromUI::translator_languages_changed()
{
    if (auto* translator = TranslatorInUI::the(); translator && translator->on_languages_changed)
        translator->on_languages_changed();
}

void ConnectionFromUI::spell_checker_checked(u64 request_id, Vector<Web::SpellingError> errors)
{
    if (auto* spell_checker = SpellCheckerInUI::the())
        spell_checker->did_check(request_id, move(errors));
}

void ConnectionFromUI::spell_checker_guessed(u64 request_id, Vector<Utf16String> guesses)
{
    if (auto* spell_checker = SpellCheckerInUI::the())
        spell_checker->did_guess(request_id, move(guesses));
}

void ConnectionFromUI::spell_checker_suggested(u64 request_id, Optional<Web::WritingSuggestion> suggestion)
{
    if (auto* spell_checker = SpellCheckerInUI::the())
        spell_checker->did_suggest(request_id, move(suggestion));
}

void ConnectionFromUI::spell_checker_found_text_replacement(u64 request_id, Optional<Web::TextReplacement> replacement)
{
    if (auto* spell_checker = SpellCheckerInUI::the())
        spell_checker->did_find_text_replacement(request_id, move(replacement));
}

void ConnectionFromUI::system_time_zone_changed()
{
    WebView::WebContentClient::for_each_client([](WebView::WebContentClient& client) {
        client.async_system_time_zone_changed();
        return IterationDecision::Continue;
    });
}

void ConnectionFromUI::media_session_action(Web::Bindings::MediaSessionAction action, Optional<double> seek_offset, Optional<double> seek_time, Optional<bool> fast_seek)
{
    Application::the().media_session_coordinator().handle_action(action, seek_offset, seek_time, fast_seek);
}

void ConnectionFromUI::notification_shown(u64 id)
{
    if (auto* backend = NotificationBackendInUI::the(); backend && backend->on_shown)
        backend->on_shown(id);
}

void ConnectionFromUI::notification_failed(u64 id)
{
    if (auto* backend = NotificationBackendInUI::the(); backend && backend->on_failed)
        backend->on_failed(id);
}

void ConnectionFromUI::notification_clicked(u64 id)
{
    if (auto* backend = NotificationBackendInUI::the(); backend && backend->on_clicked)
        backend->on_clicked(id);
}

void ConnectionFromUI::notification_closed(u64 id, bool by_user)
{
    if (auto* backend = NotificationBackendInUI::the(); backend && backend->on_closed)
        backend->on_closed(id, by_user ? WebView::NotificationBackend::ByUser::Yes : WebView::NotificationBackend::ByUser::No);
}

void ConnectionFromUI::external_url_handler_resolved(u64 request_id, Optional<u64> handler_id, String application_name, bool is_ladybird)
{
    Application::the().did_resolve_external_url_handler(request_id, handler_id, move(application_name), is_ladybird);
}

void ConnectionFromUI::external_url_launched(u64 request_id, bool launched)
{
    Application::the().did_launch_external_url(request_id, launched);
}

void ConnectionFromUI::view_set_site_permission(u64 view_id, URL::Origin origin, Web::Permissions::PermissionName name, Optional<WebView::PermissionDecision> decision)
{
    if (auto* view = find_view(view_id)) {
        view->set_site_permission(origin, name, decision);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_did_show_permission_prompt(u64 view_id, WebView::PermissionPromptRequest request)
{
    if (auto* view = find_view(view_id))
        view->did_show_permission_prompt(request);
}

void ConnectionFromUI::view_did_choose_permission_prompt_device(u64 view_id, WebView::PermissionPromptRequest request, ByteString device_id)
{
    if (auto* view = find_view(view_id))
        view->did_choose_permission_prompt_device(request, device_id);
}

void ConnectionFromUI::view_load_navigation(u64 view_id, Web::HTML::PreparedNavigationDescriptor navigation)
{
    if (auto* view = find_view(view_id))
        view->load(move(navigation));
    else
        WebView::WebContentPage::release_held_source_of_navigation(navigation.navigation_id);
}

void ConnectionFromUI::view_open_navigation_in_new_tab(u64 view_id, Web::HTML::PreparedNavigationDescriptor navigation, Web::HTML::ActivateTab activate_tab)
{
    if (auto* view = find_view(view_id))
        view->open_navigation_in_new_tab(move(navigation), activate_tab);
}

void ConnectionFromUI::view_open_navigation_in_new_window(u64 view_id, Web::HTML::PreparedNavigationDescriptor navigation, WebView::IsPrivate is_private)
{
    if (auto* view = find_view(view_id))
        view->open_navigation_in_new_window(move(navigation), is_private);
}

void ConnectionFromUI::view_traverse_the_history_to_step(u64 view_id, i32 step)
{
    if (auto* view = find_view(view_id))
        view->traverse_the_history_to_step(step);
}

void ConnectionFromUI::view_set_reports_session_history(u64 view_id, bool reports_session_history)
{
    if (auto* view = find_view(view_id))
        view->set_reports_session_history(reports_session_history);
}

void ConnectionFromUI::view_set_compositor_layer_hidden(u64 view_id, u64 layer_id, bool hidden)
{
    if (auto* view = find_view(view_id))
        view->set_compositor_layer_hidden(layer_id, hidden);
}

void ConnectionFromUI::view_set_selected_compositor_layers(u64 view_id, Vector<u64> layer_ids)
{
    if (auto* view = find_view(view_id))
        view->set_selected_compositor_layers(move(layer_ids));
}

void ConnectionFromUI::view_set_hovered_compositor_layer(u64 view_id, Optional<u64> layer_id)
{
    if (auto* view = find_view(view_id))
        view->set_hovered_compositor_layer(layer_id);
}

void ConnectionFromUI::view_show_only_compositor_layers(u64 view_id, Vector<u64> layer_ids)
{
    if (auto* view = find_view(view_id))
        view->show_only_compositor_layers(layer_ids);
}

void ConnectionFromUI::view_show_all_compositor_layers(u64 view_id)
{
    if (auto* view = find_view(view_id))
        view->show_all_compositor_layers();
}

void ConnectionFromUI::view_reset_compositor_layer_raster_counts(u64 view_id)
{
    if (auto* view = find_view(view_id))
        view->reset_compositor_layer_raster_counts();
}

void ConnectionFromUI::view_file_picker_closed(u64 view_id, Vector<Web::HTML::SelectedFile> selected_files)
{
    if (auto* view = find_view(view_id))
        view->file_picker_closed(move(selected_files));
}

void ConnectionFromUI::view_save_screenshot(u64 view_id, Gfx::ShareableBitmap bitmap)
{
    auto* view = find_view(view_id);
    if (view && bitmap.is_valid())
        view->save_screenshot(*bitmap.bitmap());
}

void ConnectionFromUI::view_request_selected_text(u64 view_id, u64 request_id)
{
    auto* view = find_view(view_id);
    if (!view) {
        async_view_selected_text(view_id, request_id, {});
        return;
    }
    auto promise = view->selected_text();
    promise->when_resolved([this, view_id, request_id](ByteString& text) {
        async_view_selected_text(view_id, request_id, text);
    });
    promise->when_rejected([this, view_id, request_id](Error const&) {
        async_view_selected_text(view_id, request_id, {});
    });
}

void ConnectionFromUI::view_request_close_preflight(u64 view_id, u64 request_id)
{
    auto* view = find_view(view_id);
    if (!view) {
        async_view_close_preflight_finished(view_id, request_id, true);
        return;
    }
    view->request_close_preflight([this, view_id, request_id](bool may_close) {
        async_view_close_preflight_finished(view_id, request_id, may_close);
    });
}

void ConnectionFromUI::view_request_page_dumps(u64 view_id, u64 request_id)
{
    auto* view = find_view(view_id);
    if (!view) {
        async_view_page_dumps(view_id, request_id, {});
        return;
    }
    auto promise = WebView::WebCompatReport::request_page_dumps(*view);
    promise->when_resolved([this, view_id, request_id](String& dumps) {
        async_view_page_dumps(view_id, request_id, dumps);
    });
    promise->when_rejected([this, view_id, request_id](Error const&) {
        async_view_page_dumps(view_id, request_id, {});
    });
}

void ConnectionFromUI::request_platform_features_description(u64 request_id)
{
    async_platform_features_description(request_id, Application::the().describe_platform_features_for_report({}));
}

void ConnectionFromUI::view_prepare_for_immediate_close(u64 view_id)
{
    auto* view = find_view(view_id);
    if (!view)
        return;
    // NB: The UI looked before it asked, but a page can start to need a beforeunload check at any moment, and the user
    //     still wants the tab gone. A page must not be able to take the Hub down by racing that, and the UI has
    //     already closed the tab, so the page closes without prompting.
    if (view->needs_beforeunload_check()) {
        view->prepare_for_close_without_prompting()();
        return;
    }
    view->prepare_for_immediate_close();
}

void ConnectionFromUI::view_prepare_for_close_without_prompting(u64 view_id, u64 close_id)
{
    if (auto* view = find_view(view_id))
        m_prepared_closes.set(close_id, view->prepare_for_close_without_prompting());
}

void ConnectionFromUI::finish_prepared_close(u64 close_id)
{
    if (auto close = m_prepared_closes.take(close_id); close.has_value())
        (*close)();
}

void ConnectionFromUI::add_web_ui_page(String host, String title)
{
    WebView::WebUI::add_application_page(move(host), move(title));
}

void ConnectionFromUI::send_web_ui_message(u64 web_ui_id, String name, JsonValue data)
{
    if (auto* web_ui = WebView::ApplicationWebUI::find(web_ui_id))
        web_ui->send_to_page(name, data);
}

Messages::HubServer::WebUiConsumeUserActivationResponse ConnectionFromUI::web_ui_consume_user_activation(u64 web_ui_id)
{
    auto* web_ui = WebView::ApplicationWebUI::find(web_ui_id);
    return web_ui && web_ui->consume_user_activation();
}

Messages::HubServer::InitializeResponse ConnectionFromUI::initialize()
{
    auto const& options = Application::browser_options();

    InitialState state;
    state.settings_json = Application::settings().serialize_json().serialized().to_byte_string();
    state.user_agent = Application::the().user_agent_string();
    state.navigator_compatibility_mode = Application::the().navigator_compatibility_mode();
    state.scripting_enabled = Application::the().scripting_enabled();
    state.blocks_pop_ups = Application::the().blocks_pop_ups();
    state.devtools_enabled = Application::the().devtools_enabled();
    state.sandbox_is_disabled = options.disable_sandbox == WebView::DisableSandbox::Yes;
    state.gpu_painting_enabled = Application::the().compositor_gpu_painting_enabled();
    state.downloads = downloads();
    state.urls = options.urls;
    state.raw_urls = options.raw_urls;
    state.new_window = options.new_window;
    state.crash_report_directory = WebView::CrashReportStore::the().directory();
    state.devtools_port = options.devtools_port;
    auto const& profile = Application::profile();
    state.config_directory = profile.paths().config;
    state.data_directory = profile.paths().data;
    state.persists_sessions = Application::the().persists_sessions();
    state.uses_sql_database = options.disable_sql_database == WebView::DisableSQLDatabase::No;
    state.profile_identifier = profile.identifier();
    state.profile_identity = profile.paths().identity;
    state.profile_is_temporary = profile.is_temporary();
    return state;
}

static Hub::ViewState empty_view_state()
{
    // IPC decodes a URL by parsing its serialization. A default-constructed URL cannot make that round trip.
    Hub::ViewState state;
    state.url = URL::about_blank();
    state.displayed_url = URL::about_blank();
    state.permission_origin = URL::Origin::create_opaque();
    state.zoom_level = 1.0;
    return state;
}

Messages::HubServer::CreateViewResponse ConnectionFromUI::create_view(Hub::NewViewRequest request)
{
    auto* view = Application::the().create_view_for_new_tab({
        .is_private = request.is_private,
        .device_pixel_ratio = request.device_pixel_ratio,
        .maximum_frames_per_second = request.maximum_frames_per_second,
        .display_id = request.display_id,
        .high_dynamic_range_headroom = request.high_dynamic_range_headroom,
        .system_theme = move(request.system_theme),
        .screen_rects = move(request.screen_rects),
        .owner_view_id = request.owner_view_id,
        .page_host_id = request.page_host_id,
        .websites_prefer_dark = request.websites_prefer_dark,
        .is_tab = request.is_tab,
    });
    if (!view) {
        auto state = empty_view_state();
        state.crash_overlay_active = true;
        return { 0, move(state) };
    }
    return { view->view_id(), view->current_state() };
}

Messages::HubServer::ViewDescriptionResponse ConnectionFromUI::view_description(u64 view_id)
{
    // NB: The UI can ask about a view that the Hub has let go of already, and must not take the Hub down by that.
    auto* view = find_view(view_id);
    if (!view)
        return empty_view_state();
    return { view->current_state() };
}

void ConnectionFromUI::crash_reports_changed()
{
    async_crash_reports_changed();
}

void ConnectionFromUI::ui_did_start()
{
    Application::the().ui_did_start();
}

// NB: The UI makes no requests of its own choosing. It names a search engine and a query, and the Hub makes the request
//     for that engine's suggestions, as the UI's own settings say.
void ConnectionFromUI::fetch_search_suggestions(u64 request_id, String engine_name, String query, WebView::IsPrivate is_private)
{
    Optional<URL::URL> url;
    if (auto engine = Application::settings().find_search_engine_by_name(engine_name); engine.has_value())
        url = engine->suggestions_url_for_query(query);
    if (!url.has_value()) {
        async_request_finished(request_id, true, {}, {}, {});
        return;
    }

    auto request_headers = HTTP::HeaderList::create();
    request_headers->set({ "User-Agent"sv, Web::default_user_agent });

    static constexpr Array response_header_names { "Content-Type"sv };
    start_request(request_id, "GET"sv, *url, request_headers, {}, HTTP::CacheMode::Default, HTTP::Cookie::IncludeCredentials::Yes, is_private, response_header_names);
}

// NB: A report goes only to the report server, with no credentials, and with only the headers that reports carry.
void ConnectionFromUI::post_report(u64 request_id, URL::URL url, Vector<HTTP::Header> headers, ByteString body)
{
    if (!WebView::ReportSubmission::is_report_server_url(url)) {
        async_request_finished(request_id, true, {}, {}, {});
        return;
    }
    static constexpr Array report_header_names { "Content-Type"sv, "X-Ladybird-Challenge"sv, "X-Ladybird-Nonce"sv };
    auto request_headers = HTTP::HeaderList::create();
    for (auto& header : headers) {
        if (any_of(report_header_names, [&](auto name) { return header.name.equals_ignoring_ascii_case(name); }))
            request_headers->append(move(header));
    }
    static constexpr Array response_header_names { "Retry-After"sv };
    start_request(request_id, "POST"sv, url, *request_headers, body, HTTP::CacheMode::NoStore, HTTP::Cookie::IncludeCredentials::No, WebView::IsPrivate::No, response_header_names);
}

void ConnectionFromUI::start_request(u64 request_id, ByteString const& method, URL::URL const& url, HTTP::HeaderList const& headers, ByteString const& body, HTTP::CacheMode cache_mode, HTTP::Cookie::IncludeCredentials include_credentials, WebView::IsPrivate is_private, ReadonlySpan<StringView> response_header_names)
{
    RefPtr<Requests::Request> request;
    if (auto client = WebView::Application::request_server_client(is_private); !client.is_error())
        request = client.value()->start_request(method, url, HTTP::Cookie::SameSiteContext::same_site(), headers, body.bytes(), cache_mode, include_credentials);
    if (!request) {
        async_request_finished(request_id, true, {}, {}, {});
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
            async_request_finished(request_id, network_error.has_value(), response_code, move(headers_for_ui), ByteString::copy(payload.bytes()));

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

void ConnectionFromUI::check_for_updates([[maybe_unused]] WebView::UpdateCheckTrigger trigger)
{
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    if (auto* update_checker = Application::the().update_checker())
        update_checker->check(trigger);
#endif
}

void ConnectionFromUI::skip_update_version([[maybe_unused]] String version)
{
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    if (auto* update_checker = Application::the().update_checker())
        update_checker->skip_version(version);
#endif
}

void ConnectionFromUI::toggle_devtools_enabled()
{
    if (auto result = Application::the().toggle_devtools_enabled(); result.is_error())
        static_cast<WebView::Application&>(Application::the()).display_error_dialog(MUST(String::formatted("Unable to start DevTools: {}", result.error())));
}

void ConnectionFromUI::set_preferred_contrast(Web::CSS::PreferredContrast contrast)
{
    Application::the().set_preferred_contrast(contrast);
}

void ConnectionFromUI::set_preferred_motion(Web::CSS::PreferredMotion motion)
{
    Application::the().set_preferred_motion(motion);
}

void ConnectionFromUI::set_user_agent_string(String user_agent)
{
    Application::the().set_user_agent_string(move(user_agent));
}

void ConnectionFromUI::set_navigator_compatibility_mode(Web::NavigatorCompatibilityMode mode)
{
    Application::the().set_navigator_compatibility_mode(mode);
}

void ConnectionFromUI::set_scripting_enabled(bool enabled)
{
    Application::the().set_scripting_enabled(enabled);
}

void ConnectionFromUI::set_blocks_pop_ups(bool blocks)
{
    Application::the().set_blocks_pop_ups(blocks);
}

void ConnectionFromUI::set_shows_line_box_borders(bool shows)
{
    Application::the().set_shows_line_box_borders(shows);
}

void ConnectionFromUI::set_shows_caret_hit_test_debug_overlay(bool shows)
{
    Application::the().set_shows_caret_hit_test_debug_overlay(shows);
}

void ConnectionFromUI::set_shows_compositor_layers(bool shows)
{
    Application::the().set_shows_compositor_layers(shows);
}

void ConnectionFromUI::dump_cookies()
{
    Application::the().dump_cookies();
}

void ConnectionFromUI::crash_compositor_process()
{
    Application::the().crash_compositor_process();
}

void ConnectionFromUI::launch_devtools_client()
{
    if (auto result = Application::the().launch_devtools_client(); result.is_error())
        WebView::Application::the().display_error_dialog(MUST(String::formatted("Unable to launch the DevTools client: {}", result.error())));
}

void ConnectionFromUI::reset_private_browsing_session()
{
    Application::the().reset_private_browsing_session();
}

void ConnectionFromUI::ui_info_changed(Hub::UIInfo info)
{
    Application::the().set_ui_info(move(info));
}

Messages::HubServer::ProcessSnapshotsResponse ConnectionFromUI::process_snapshots()
{
    auto snapshots = WebView::process_snapshots(Application::process_manager());
    for (auto& snapshot : snapshots) {
        if (snapshot.type == WebView::ProcessType::Browser)
            snapshot.type = WebView::ProcessType::Hub;
    }
    return snapshots;
}

Messages::HubServer::TerminateProcessResponse ConnectionFromUI::terminate_process(u64 child_id)
{
    return WebView::end_process(Application::process_manager(), child_id);
}

Messages::HubServer::ViewNeedsBeforeunloadCheckResponse ConnectionFromUI::view_needs_beforeunload_check(u64 view_id)
{
    auto* view = find_view(view_id);
    return view && view->needs_beforeunload_check();
}

Messages::HubServer::ViewSessionHistoryTraversalItemsResponse ConnectionFromUI::view_session_history_traversal_items(u64 view_id, i32 direction)
{
    if (auto* view = find_view(view_id))
        return view->session_history_traversal_items(direction);
    return Vector<WebView::ViewImplementation::SessionHistoryTraversalItem> {};
}

Messages::HubServer::ViewSessionHistorySnapshotResponse ConnectionFromUI::view_session_history_snapshot(u64 view_id)
{
    if (auto* view = find_view(view_id))
        return Optional<WebView::SessionHistorySnapshot> { view->session_history_snapshot() };
    return Optional<WebView::SessionHistorySnapshot> {};
}

Messages::HubServer::ViewRestoreSessionHistoryFromSnapshotResponse ConnectionFromUI::view_restore_session_history_from_snapshot(u64 view_id, WebView::SessionHistorySnapshot snapshot)
{
    auto* view = find_view(view_id);
    return view && !view->restore_session_history_from_snapshot(move(snapshot)).is_error();
}

Messages::HubServer::ViewKeepStateForDiscardingResponse ConnectionFromUI::view_keep_state_for_discarding(u64 view_id)
{
    auto* view = find_view(view_id);
    if (!view)
        return Optional<u64> {};
    return view->keep_state_for_discarding();
}

void ConnectionFromUI::view_restore_state_of_discarded_tab(u64 view_id, u64 discarded_tab_state_id)
{
    auto* view = find_view(view_id);
    if (!view) {
        WebView::ViewImplementation::forget_state_of_discarded_tab(discarded_tab_state_id);
        return;
    }
    view->restore_state_of_discarded_tab(discarded_tab_state_id);
    view->push_state_to_ui();
}

void ConnectionFromUI::view_decline_discard(u64 view_id)
{
    if (auto* view = find_view(view_id))
        view->did_decline_discard();
}

Messages::HubServer::ViewUnloadByUserCheckResponse ConnectionFromUI::view_unload_by_user_check(u64 view_id)
{
    auto* view = find_view(view_id);
    if (!view)
        return Optional<Vector<u64>> {};
    return view->other_tabs_to_unload_by_user(MonotonicTime::now());
}

void ConnectionFromUI::view_unload_by_user(u64 view_id)
{
    if (auto* view = find_view(view_id))
        view->unload_by_user();
}

void ConnectionFromUI::forget_state_of_discarded_tab(u64 discarded_tab_state_id)
{
    WebView::ViewImplementation::forget_state_of_discarded_tab(discarded_tab_state_id);
}

void ConnectionFromUI::release_held_source_of_navigation(Utf16String navigation_id)
{
    WebView::WebContentPage::release_held_source_of_navigation(navigation_id);
}

Messages::HubServer::ViewHistoryStepAtDeltaResponse ConnectionFromUI::view_history_step_at_delta(u64 view_id, i32 delta)
{
    auto* view = find_view(view_id);
    if (!view)
        return Optional<i32> {};
    auto const& traversable = view->traversable();
    auto used_steps = traversable.session_history().used_steps();
    auto step_index = traversable.effective_current_session_history_step_index() + delta;
    if (step_index >= used_steps.size())
        return Optional<i32> {};
    return Optional<i32> { used_steps[step_index] };
}

Messages::HubServer::ViewLookUpSelectedTextAtResponse ConnectionFromUI::view_look_up_selected_text_at(u64 view_id, Gfx::IntPoint position)
{
    auto* view = find_view_accepting_input(view_id);
    return view && view->look_up_selected_text_at(position);
}

Messages::HubServer::ViewPageDescriptionResponse ConnectionFromUI::view_page_description(u64 view_id)
{
    auto* view = find_view(view_id);
    if (!view)
        return { URL::about_blank(), String {}, Gfx::IntSize {}, 1.0, 1.0 };
    auto page = WebView::WebCompatReport::describe_page(*view);
    return { move(page.url), move(page.user_agent), page.viewport_size, page.device_pixel_ratio, page.zoom_level };
}

void ConnectionFromUI::set_private_force_dark_for_host(String host, Optional<bool> enabled)
{
    if (enabled.has_value())
        Application::settings().set_force_dark_for_host(host, *enabled, WebView::IsPrivate::Yes);
    else
        Application::settings().reset_private_force_dark_for_host(host);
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

void ConnectionFromUI::destroy_view(u64 view_id)
{
    Application::the().destroy_view(view_id);
}

void ConnectionFromUI::view_set_viewport(u64 view_id, Web::DevicePixelSize size, double device_pixel_ratio)
{
    if (auto* view = find_view(view_id))
        view->set_viewport(size, device_pixel_ratio);
}

void ConnectionFromUI::view_set_system_theme(u64 view_id, Core::AnonymousBuffer theme)
{
    if (auto* view = find_view(view_id))
        view->set_system_theme(move(theme));
}

void ConnectionFromUI::view_set_screen_rects(u64 view_id, WebView::ViewImplementation::ScreenRects screen_rects)
{
    if (auto* view = find_view(view_id))
        view->set_screen_rects(move(screen_rects));
}

void ConnectionFromUI::view_set_page_background_color_to_system_canvas(u64 view_id, bool dark)
{
    if (auto* view = find_view(view_id)) {
        view->set_page_background_color_to_system_canvas(dark);
        view->push_state_to_ui();
    }
}

View* ConnectionFromUI::find_view(u64 view_id)
{
    auto view = WebView::ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return nullptr;
    return static_cast<View*>(&view.value());
}

View* ConnectionFromUI::find_view_accepting_input(u64 view_id)
{
    auto* view = find_view(view_id);
    if (!view || !view->accepts_input())
        return nullptr;
    return view;
}

void ConnectionFromUI::view_load(u64 view_id, Optional<URL::URL> url, Web::Bindings::NavigationHistoryBehavior history_behavior)
{
    if (auto* view = find_view(view_id)) {
        if (!url.has_value())
            url = Application::extension_registry().new_tab_page_url(view->is_private(), Application::settings().new_tab_page_url());
        view->load_from_browser_ui(*url, history_behavior);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_load_html(u64 view_id, ByteString html)
{
    if (auto* view = find_view(view_id)) {
        view->load_html(html);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_find_in_page(u64 view_id, Utf16String query, AK::CaseSensitivity case_sensitivity)
{
    if (auto* view = find_view(view_id)) {
        view->find_in_page(query, case_sensitivity);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_set_window_position(u64 view_id, Gfx::IntPoint position)
{
    if (auto* view = find_view(view_id)) {
        view->set_window_position(position);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_set_window_size(u64 view_id, Gfx::IntSize size)
{
    if (auto* view = find_view(view_id)) {
        view->set_window_size(size);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_set_system_visibility_state(u64 view_id, Web::HTML::VisibilityState visibility_state)
{
    if (auto* view = find_view(view_id)) {
        view->set_system_visibility_state(visibility_state);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::page_host_create(u64 page_host_id)
{
    WebView::PageHost::create(page_host_id,
        {
            .on_remote_layer_change = [page_host_id](Compositing::RemoteLayerHostHandle host_handle) {
                if (auto* ui = ConnectionFromUI::the())
                    ui->async_page_host_set_remote_layer(page_host_id, host_handle); },
            .on_synchronized_resize_frame_held = [page_host_id](u64 token) {
                if (auto* ui = ConnectionFromUI::the())
                    ui->async_page_host_did_hold_synchronized_resize_frame(page_host_id, token); },
            .on_synchronized_resize_committed = [page_host_id](u64 token) {
                if (auto* ui = ConnectionFromUI::the())
                    ui->async_page_host_did_commit_synchronized_resize(page_host_id, token); },
        });
}

void ConnectionFromUI::page_host_destroy(u64 page_host_id)
{
    WebView::PageHost::destroy(page_host_id);
}

void ConnectionFromUI::page_host_show_view(u64 page_host_id, Optional<u64> view_id)
{
    auto* page_host = WebView::PageHost::find(page_host_id);
    if (!page_host)
        return;
    page_host->show_view(view_id.has_value() ? find_view(*view_id) : nullptr);
}

void ConnectionFromUI::page_host_begin_synchronized_resize(u64 page_host_id, u64 token)
{
    if (auto* page_host = WebView::PageHost::find(page_host_id))
        page_host->begin_synchronized_resize(token);
}

// The UI waits for the answer on its main thread, so a page host that is gone answers as well.
void ConnectionFromUI::page_host_await_synchronized_resize_frame(u64 page_host_id, u64 token, Gfx::IntSize size)
{
    if (auto* page_host = WebView::PageHost::find(page_host_id))
        page_host->await_synchronized_resize_frame(token, size);
    else
        async_page_host_did_hold_synchronized_resize_frame(page_host_id, token);
}

void ConnectionFromUI::page_host_commit_synchronized_resize(u64 page_host_id, u64 token)
{
    if (auto* page_host = WebView::PageHost::find(page_host_id))
        page_host->commit_synchronized_resize(token);
    else
        async_page_host_did_commit_synchronized_resize(page_host_id, token);
}

void ConnectionFromUI::view_set_page_host(u64 view_id, Optional<u64> page_host_id)
{
    auto* view = find_view(view_id);
    if (!view)
        return;
    auto* page_host = page_host_id.has_value() ? WebView::PageHost::find(*page_host_id) : nullptr;
    if (page_host)
        page_host->add_view(*view);
    else if (auto* current_page_host = view->page_host())
        current_page_host->remove_view(*view);
}

void ConnectionFromUI::view_set_wants_frame_notifications(u64 view_id, bool wants_frame_notifications)
{
    if (auto* view = find_view(view_id))
        view->set_wants_frame_notifications(wants_frame_notifications);
}

void ConnectionFromUI::view_take_frame_snapshot(u64 view_id, u64 request_id)
{
    auto* view = find_view(view_id);
    if (!view) {
        async_view_did_take_frame_snapshot(view_id, request_id, {});
        return;
    }
    view->take_frame_snapshot([view_id, request_id](Optional<Gfx::ShareableBitmap> snapshot) {
        if (auto* ui = ConnectionFromUI::the())
            ui->async_view_did_take_frame_snapshot(view_id, request_id, move(snapshot));
    });
}

void ConnectionFromUI::view_set_pinned(u64 view_id, bool pinned)
{
    if (auto* view = find_view(view_id))
        view->set_pinned(pinned);
}

void ConnectionFromUI::view_set_current_tab_of_window(u64 view_id, bool current_tab_of_window)
{
    if (auto* view = find_view(view_id))
        view->set_current_tab_of_window(current_tab_of_window);
}

void ConnectionFromUI::view_set_presents_from_cpu_memory(u64 view_id, bool presents_from_cpu_memory)
{
    if (auto* view = find_view(view_id)) {
        view->set_presents_from_cpu_memory(presents_from_cpu_memory);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_set_has_system_focus(u64 view_id, bool has_system_focus)
{
    if (auto* view = find_view(view_id)) {
        view->set_has_system_focus(has_system_focus);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_open_url_in_new_tab(u64 view_id, URL::URL url, Web::HTML::ActivateTab activate_tab)
{
    if (auto* view = find_view(view_id)) {
        view->open_url_in_new_tab(url, activate_tab);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_open_url_in_new_window(u64 view_id, URL::URL url, WebView::IsPrivate is_private)
{
    if (auto* view = find_view(view_id)) {
        view->open_url_in_new_window(url, is_private);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_set_next_history_visit_transition(u64 view_id, WebView::HistoryVisitTransition transition)
{
    if (auto* view = find_view(view_id)) {
        view->set_next_history_visit_transition(transition);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_reload(u64 view_id, WebView::BypassCache bypass_cache)
{
    if (auto* view = find_view(view_id)) {
        view->reload(bypass_cache);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_undo(u64 view_id)
{
    if (auto* view = find_view_accepting_input(view_id))
        view->undo();
}

void ConnectionFromUI::view_redo(u64 view_id)
{
    if (auto* view = find_view_accepting_input(view_id))
        view->redo();
}

void ConnectionFromUI::view_copy_selection(u64 view_id)
{
    if (auto* view = find_view_accepting_input(view_id))
        view->copy_selection();
}

void ConnectionFromUI::view_cut_selection(u64 view_id)
{
    if (auto* view = find_view_accepting_input(view_id))
        view->cut_selection();
}

void ConnectionFromUI::view_paste(u64 view_id, Web::Clipboard::PasteMode paste_mode)
{
    if (auto* view = find_view_accepting_input(view_id))
        view->paste_from_clipboard(paste_mode);
}

void ConnectionFromUI::view_select_all(u64 view_id)
{
    if (auto* view = find_view_accepting_input(view_id))
        view->select_all();
}

void ConnectionFromUI::view_get_source(u64 view_id)
{
    if (auto* view = find_view(view_id))
        view->get_source();
}

void ConnectionFromUI::view_traverse_the_history_by_delta(u64 view_id, i32 delta)
{
    if (auto* view = find_view(view_id))
        view->traverse_the_history_by_delta(delta);
}

void ConnectionFromUI::view_translate_to(u64 view_id, String target_language)
{
    if (auto* view = find_view(view_id); view && view->has_traversable())
        view->page_translation().translate_to(target_language);
}

void ConnectionFromUI::view_show_original(u64 view_id)
{
    if (auto* view = find_view(view_id); view && view->has_traversable())
        view->page_translation().show_original();
}

void ConnectionFromUI::view_download_translation_languages(u64 view_id, String target_language)
{
    if (auto* view = find_view(view_id); view && view->has_traversable())
        view->page_translation().download_languages_for(target_language);
}

void ConnectionFromUI::view_prefer_higher_quality_translation(u64 view_id, bool prefers_higher_quality)
{
    if (auto* view = find_view(view_id); view && view->has_traversable())
        view->page_translation().prefer_higher_quality_models(prefers_higher_quality);
}

void ConnectionFromUI::view_download_url(u64 view_id, URL::URL url, bool prompt_for_path, Optional<String> image_mime_type)
{
    if (auto* view = find_view(view_id))
        view->download_url(url, prompt_for_path ? WebView::ViewImplementation::PromptForPath::Yes : WebView::ViewImplementation::PromptForPath::No, image_mime_type);
}

void ConnectionFromUI::view_inspect_context_menu_element(u64 view_id)
{
    if (auto* view = find_view(view_id))
        view->inspect_context_menu_element();
}

void ConnectionFromUI::view_replace_context_menu_misspelling(u64 view_id, Utf16String replacement)
{
    if (auto* view = find_view_accepting_input(view_id))
        view->replace_context_menu_misspelling(replacement);
}

void ConnectionFromUI::view_ignore_misspelling(u64 view_id, Utf16String word)
{
    if (auto* view = find_view(view_id))
        view->ignore_misspelling(word);
}

void ConnectionFromUI::view_learn_misspelling(u64 view_id, Utf16String word)
{
    if (auto* view = find_view(view_id))
        view->learn_misspelling(word);
}

void ConnectionFromUI::view_do_context_menu_media_action(u64 view_id, WebView::ContextMenuMediaAction action)
{
    if (auto* view = find_view_accepting_input(view_id))
        view->do_context_menu_media_action(action);
}

void ConnectionFromUI::view_copy_context_menu_image(u64 view_id)
{
    if (auto* view = find_view_accepting_input(view_id))
        view->copy_context_menu_image();
}

void ConnectionFromUI::view_click_extension_menu_item(u64 view_id, u64 item_id, u32 modifiers)
{
    if (auto* view = find_view_accepting_input(view_id))
        WebView::ExtensionMenus::click(*view, item_id, modifiers);
}

void ConnectionFromUI::view_set_context_menu_media_playback_rate(u64 view_id, double playback_rate)
{
    if (auto* view = find_view_accepting_input(view_id))
        view->set_context_menu_media_playback_rate(playback_rate);
}

void ConnectionFromUI::view_debug_request(u64 view_id, ByteString request, ByteString argument)
{
    if (auto* view = find_view(view_id))
        view->debug_request(request, argument);
}

void ConnectionFromUI::view_dump_gc_graph(u64 view_id)
{
    auto* view = find_view(view_id);
    if (!view)
        return;

    auto gc_graph_path = view->dump_gc_graph();
    if (gc_graph_path.is_error()) {
        warnln("\033[31;1mFailed to dump GC graph: {}\033[0m", gc_graph_path.error());
        return;
    }
    warnln("\033[33;1mDumped GC graph into {}\033[0m", gc_graph_path.value());
    if (auto source_dir = Core::Environment::get("LADYBIRD_SOURCE_DIR"sv); source_dir.has_value())
        warnln("\033[33;1mGC graph explorer: file://{}/Meta/gc-heap-explorer.html?script=file://{}\033[0m", *source_dir, gc_graph_path.value());
}

void ConnectionFromUI::view_stop_loading(u64 view_id)
{
    if (auto* view = find_view(view_id)) {
        view->stop_loading();
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_zoom_in(u64 view_id)
{
    if (auto* view = find_view(view_id)) {
        view->zoom_in();
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_zoom_out(u64 view_id)
{
    if (auto* view = find_view(view_id)) {
        view->zoom_out();
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_reset_zoom(u64 view_id)
{
    if (auto* view = find_view(view_id)) {
        view->reset_zoom();
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_set_display_metadata(u64 view_id, Optional<u64> display_id, double maximum_frames_per_second, Optional<float> high_dynamic_range_headroom)
{
    if (auto* view = find_view(view_id)) {
        view->set_display_metadata(display_id, maximum_frames_per_second, high_dynamic_range_headroom);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_set_scales_frames_to_fit(u64 view_id, bool scales_frames_to_fit)
{
    if (auto* view = find_view(view_id)) {
        view->set_scales_frames_to_fit(scales_frames_to_fit);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_enable_picture_in_picture_controls(u64 view_id)
{
    if (auto* view = find_view(view_id)) {
        view->enable_picture_in_picture_controls();
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_update_interface_color_scheme(u64 view_id)
{
    if (auto* view = find_view(view_id)) {
        view->update_interface_color_scheme();
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_find_in_page_next_match(u64 view_id)
{
    if (auto* view = find_view(view_id)) {
        view->find_in_page_next_match();
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_find_in_page_previous_match(u64 view_id)
{
    if (auto* view = find_view(view_id)) {
        view->find_in_page_previous_match();
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_find_in_page_end(u64 view_id)
{
    if (auto* view = find_view(view_id)) {
        view->find_in_page_end();
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_report_website_issue(u64 view_id)
{
    if (auto* view = find_view(view_id)) {
        view->report_website_issue();
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_request_accessibility_tree(u64 view_id)
{
    if (auto* view = find_view(view_id)) {
        view->request_accessibility_tree();
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_perform_accessibility_action(u64 view_id, i64 node_id, String action, WebView::AccessibilityActionValue value)
{
    if (auto* view = find_view_accepting_input(view_id)) {
        view->perform_accessibility_action(node_id, move(action), move(value));
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_clear_node_picker(u64 view_id)
{
    if (auto* view = find_view(view_id)) {
        view->clear_node_picker();
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_node_picker_hover(u64 view_id, Web::DevicePixelPoint position)
{
    if (auto* view = find_view(view_id)) {
        view->node_picker_hover(position);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_node_picker_pick(u64 view_id, Web::DevicePixelPoint position)
{
    if (auto* view = find_view(view_id)) {
        view->node_picker_pick(position);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_node_picker_preview(u64 view_id, Web::DevicePixelPoint position)
{
    if (auto* view = find_view(view_id)) {
        view->node_picker_preview(position);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_node_picker_cancel(u64 view_id)
{
    if (auto* view = find_view(view_id)) {
        view->node_picker_cancel();
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_alert_closed(u64 view_id)
{
    if (auto* view = find_view(view_id)) {
        view->alert_closed();
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_confirm_closed(u64 view_id, bool accepted)
{
    if (auto* view = find_view(view_id)) {
        view->confirm_closed(accepted);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_prompt_closed(u64 view_id, Optional<Utf16String> response)
{
    if (auto* view = find_view(view_id)) {
        view->prompt_closed(response);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_authentication_closed(u64 view_id, u64 request_id, Optional<Utf16String> username, Utf16String password)
{
    auto* view = find_view(view_id);
    if (!view)
        return;
    if (username.has_value())
        view->authentication_closed(request_id, WebView::AuthenticationStore::Credentials { username->to_byte_string(), password.to_byte_string() });
    else
        view->authentication_closed(request_id, {});
    view->push_state_to_ui();
}

void ConnectionFromUI::view_color_picker_update(u64 view_id, Optional<Color> picked_color, Web::HTML::ColorPickerUpdateState state)
{
    if (auto* view = find_view(view_id)) {
        view->color_picker_update(picked_color, state);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_date_picker_closed(u64 view_id, Optional<Utf16String> picked_value)
{
    if (auto* view = find_view(view_id)) {
        view->date_picker_closed(picked_value);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_select_dropdown_closed(u64 view_id, u64 request_id, Optional<u32> selected_item_id)
{
    if (auto* view = find_view(view_id)) {
        view->select_dropdown_closed(request_id, selected_item_id);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_set_marked_text_from_input_method(u64 view_id, Utf16String text)
{
    if (auto* view = find_view_accepting_input(view_id)) {
        view->set_marked_text_from_input_method(text);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_commit_text_from_input_method(u64 view_id, Utf16String text, i32 replacement_start, i32 replacement_length)
{
    if (auto* view = find_view_accepting_input(view_id)) {
        view->commit_text_from_input_method(text, replacement_start, replacement_length);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_toggle_page_mute_state(u64 view_id)
{
    if (auto* view = find_view(view_id)) {
        view->toggle_page_mute_state();
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_take_and_save_screenshot(u64 view_id, WebView::ViewImplementation::ScreenshotType screenshot_type)
{
    if (auto* view = find_view(view_id)) {
        view->take_and_save_screenshot(screenshot_type);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_request_close(u64 view_id)
{
    if (auto* view = find_view(view_id)) {
        view->request_close();
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_deny_fullscreen_window(u64 view_id)
{
    if (auto* view = find_view(view_id))
        view->deny_fullscreen_window();
}

void ConnectionFromUI::view_exit_pointer_lock(u64 view_id)
{
    if (auto* view = find_view(view_id))
        view->exit_pointer_lock();
}

void ConnectionFromUI::view_did_capture_pointer(u64 view_id)
{
    if (auto* view = find_view(view_id))
        view->did_capture_pointer();
}

void ConnectionFromUI::view_exit_fullscreen(u64 view_id)
{
    if (auto* view = find_view(view_id)) {
        view->exit_fullscreen();
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_set_is_fullscreen(u64 view_id, Web::ViewportIsFullscreen is_fullscreen)
{
    if (auto* view = find_view(view_id)) {
        view->set_is_fullscreen(is_fullscreen);
        view->push_state_to_ui();
    }
}

void ConnectionFromUI::view_reset_site_permissions(u64 view_id, URL::Origin origin)
{
    if (auto* view = find_view(view_id)) {
        view->reset_site_permissions(origin);
        view->push_state_to_ui();
    }
}

}
