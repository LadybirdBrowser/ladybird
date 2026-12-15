/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/Array.h>
#include <Hub/Application.h>
#include <Hub/ConnectionFromUI.h>
#include <Hub/HubRustFFI.h>
#include <Hub/HubServerEndpoint.h>
#include <Hub/Proxies.h>
#include <LibCore/Environment.h>
#include <LibCore/EventLoop.h>
#include <LibHTTP/HeaderList.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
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
            ui->send<Messages::HubClient::ViewReleaseInput>(view_id, input_id);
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
}

namespace FFI {

void hub_quit()
{
    Core::EventLoop::current().quit(0);
}

static View* find_view(u64 view_id)
{
    auto view = WebView::ViewImplementation::find_view_by_id(view_id);
    if (!view.has_value())
        return nullptr;
    return static_cast<View*>(&view.value());
}

void* hub_find_view(u64 id)
{
    return find_view(id);
}

bool hub_view_accepts_input(void const* view)
{
    return static_cast<View const*>(view)->accepts_input();
}

bool hub_view_has_traversable(void const* view)
{
    return static_cast<View const*>(view)->has_traversable();
}

void hub_push_view_state(void* view)
{
    static_cast<View*>(view)->push_state_to_ui();
}

PreparedClose hub_prepare_close(void* view)
{
    using Close = Function<void()>;
    return {
        .context = new Close(static_cast<View*>(view)->prepare_for_close_without_prompting()),
        .finish = [](void* close) { (*static_cast<Close*>(close))(); },
        .destroy = [](void* close) { delete static_cast<Close*>(close); },
    };
}

void hub_close_immediately(void* view)
{
    static_cast<View*>(view)->prepare_for_immediate_close();
}

static void append_fields(void* output, IPC::MessageBuffer& buffer)
{
    auto attachments = IPC::release_raw_attachments(buffer.take_attachments());
    hub_append_fields(output, buffer.data().span(), attachments);
}

template<typename... Fields>
static void respond(void* output, Fields const&... fields)
{
    IPC::MessageBuffer buffer;
    IPC::Encoder encoder { buffer };
    auto encode = [&](auto const& field) { MUST(encoder.encode(field)); };
    (encode(fields), ...);
    append_fields(output, buffer);
}

// The Rust endpoint has read the leading scalar arguments. Only the remaining fields and attachments cross
// this boundary. Their owner travels with the message and destroys them even if its view has gone away.
template<typename Arguments>
static bool decode_arguments(ReadonlyBytes bytes, ReadonlySpan<IPC::RawAttachment> raw_attachments, NativeArguments* result)
{
    Queue<IPC::Attachment> attachments;
    for (auto& attachment : IPC::adopt_raw_attachments(raw_attachments))
        attachments.enqueue(move(attachment));
    FixedMemoryStream stream { bytes };
    IPC::Decoder decoder { stream, attachments };
    auto arguments = Arguments::decode(decoder);
    if (arguments.is_error())
        return false;
    *result = {
        .object = new Arguments(arguments.release_value()),
        .destroy = [](void* object) { delete static_cast<Arguments*>(object); },
        .encode = [](void const* object, void* output) {
            IPC::MessageBuffer buffer;
            IPC::Encoder encoder { buffer };
            if (static_cast<Arguments const*>(object)->encode(encoder).is_error())
                return false;
            append_fields(output, buffer);
            return true; },
    };
    return true;
}

#define DEFINE_ARGUMENTS(Type, function)                                                                                 \
    extern "C" bool function(ReadonlyBytes, ReadonlySpan<IPC::RawAttachment>, NativeArguments*);                         \
    extern "C" bool function(ReadonlyBytes bytes, ReadonlySpan<IPC::RawAttachment> attachments, NativeArguments* result) \
    {                                                                                                                    \
        return decode_arguments<Type>(bytes, attachments, result);                                                       \
    }
#include <Hub/HubArguments.h>
#undef DEFINE_ARGUMENTS

void hub_initialize(void* reply)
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
    state.downloads = ConnectionFromUI::downloads();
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
    return respond(reply, state);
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

void hub_create_view(Arguments::CreateView& arguments, void* reply)
{
    auto& request = arguments.request;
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
        return respond(reply, static_cast<u64>(0), state);
    }
    return respond(reply, view->view_id(), view->current_state());
}

void hub_view_description(View* view, void* reply)
{
    // NB: The UI can ask about a view that the Hub has let go of already, and must not take the Hub down by that.
    if (!view)
        return respond(reply, empty_view_state());
    return respond(reply, view->current_state());
}

void hub_ui_did_start()
{
    Application::the().ui_did_start();
}

void hub_add_web_ui_page(Arguments::AddWebUiPage& arguments)
{
    auto& [host, title] = arguments;
    WebView::WebUI::add_application_page(move(host), move(title));
}

void hub_send_web_ui_message(u64 web_ui_id, Arguments::SendWebUiMessage& arguments)
{
    auto& [name, data] = arguments;
    if (auto* web_ui = WebView::ApplicationWebUI::find(web_ui_id))
        web_ui->send_to_page(name, data);
}

bool hub_web_ui_consume_user_activation(u64 web_ui_id)
{
    auto* web_ui = WebView::ApplicationWebUI::find(web_ui_id);
    return web_ui && web_ui->consume_user_activation();
}

void hub_fetch_search_suggestions(u64 request_id, Arguments::FetchSearchSuggestions& arguments)
{
    auto& [engine_name, query, is_private] = arguments;
    Optional<URL::URL> url;
    if (auto engine = Application::settings().find_search_engine_by_name(engine_name); engine.has_value())
        url = engine->suggestions_url_for_query(query);
    if (!url.has_value()) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::RequestFinished>(request_id, true, Optional<u32> {}, ReadonlySpan<HTTP::Header> {}, StringView {});
        return;
    }

    auto request_headers = HTTP::HeaderList::create();
    request_headers->set({ "User-Agent"sv, Web::default_user_agent });

    static constexpr Array response_header_names { "Content-Type"sv };
    ConnectionFromUI::the()->start_request(request_id, "GET"sv, *url, request_headers, {}, HTTP::CacheMode::Default, HTTP::Cookie::IncludeCredentials::Yes, is_private, response_header_names);
}

void hub_post_report(u64 request_id, Arguments::PostReport& arguments)
{
    auto& [url, headers, body] = arguments;
    if (!WebView::ReportSubmission::is_report_server_url(url)) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::RequestFinished>(request_id, true, Optional<u32> {}, ReadonlySpan<HTTP::Header> {}, StringView {});
        return;
    }
    static constexpr Array report_header_names { "Content-Type"sv, "X-Ladybird-Challenge"sv, "X-Ladybird-Nonce"sv };
    auto request_headers = HTTP::HeaderList::create();
    for (auto& header : headers) {
        if (any_of(report_header_names, [&](auto name) { return header.name.equals_ignoring_ascii_case(name); }))
            request_headers->append(move(header));
    }
    static constexpr Array response_header_names { "Retry-After"sv };
    ConnectionFromUI::the()->start_request(request_id, "POST"sv, url, *request_headers, body, HTTP::CacheMode::NoStore, HTTP::Cookie::IncludeCredentials::No, WebView::IsPrivate::No, response_header_names);
}

void hub_stop_request(u64 request_id)
{
    ConnectionFromUI::the()->stop_request(request_id);
}

void hub_toggle_devtools_enabled()
{
    if (auto result = Application::the().toggle_devtools_enabled(); result.is_error())
        static_cast<WebView::Application&>(Application::the()).display_error_dialog(MUST(String::formatted("Unable to start DevTools: {}", result.error())));
}

void hub_check_for_updates(Arguments::CheckForUpdates& arguments)
{
    [[maybe_unused]] auto& trigger = arguments.trigger;
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    if (auto* update_checker = Application::the().update_checker())
        update_checker->check(trigger);
#endif
}

void hub_skip_update_version(Arguments::SkipUpdateVersion& arguments)
{
    [[maybe_unused]] auto& version = arguments.version;
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    if (auto* update_checker = Application::the().update_checker())
        update_checker->skip_version(version);
#endif
}

void hub_set_preferred_contrast(Arguments::SetPreferredContrast& arguments)
{
    auto& contrast = arguments.contrast;
    Application::the().set_preferred_contrast(contrast);
}

void hub_set_preferred_motion(Arguments::SetPreferredMotion& arguments)
{
    auto& motion = arguments.motion;
    Application::the().set_preferred_motion(motion);
}

void hub_set_user_agent_string(Arguments::SetUserAgentString& arguments)
{
    auto& user_agent = arguments.user_agent;
    Application::the().set_user_agent_string(move(user_agent));
}

void hub_set_navigator_compatibility_mode(Arguments::SetNavigatorCompatibilityMode& arguments)
{
    auto& mode = arguments.mode;
    Application::the().set_navigator_compatibility_mode(mode);
}

void hub_set_scripting_enabled(bool enabled)
{
    Application::the().set_scripting_enabled(enabled);
}

void hub_set_blocks_pop_ups(bool blocks)
{
    Application::the().set_blocks_pop_ups(blocks);
}

void hub_set_shows_line_box_borders(bool shows)
{
    Application::the().set_shows_line_box_borders(shows);
}

void hub_set_shows_caret_hit_test_debug_overlay(bool shows)
{
    Application::the().set_shows_caret_hit_test_debug_overlay(shows);
}

void hub_set_shows_compositor_layers(bool shows)
{
    Application::the().set_shows_compositor_layers(shows);
}

void hub_dump_cookies()
{
    Application::the().dump_cookies();
}

void hub_crash_compositor_process()
{
    Application::the().crash_compositor_process();
}

void hub_launch_devtools_client()
{
    if (auto result = Application::the().launch_devtools_client(); result.is_error())
        WebView::Application::the().display_error_dialog(MUST(String::formatted("Unable to launch the DevTools client: {}", result.error())));
}

void hub_reset_private_browsing_session()
{
    Application::the().reset_private_browsing_session();
}

void hub_ui_info_changed(Arguments::UiInfoChanged& arguments)
{
    auto& info = arguments.info;
    Application::the().set_ui_info(move(info));
}

void hub_process_snapshots(void* reply)
{
    auto snapshots = WebView::process_snapshots(Application::process_manager());
    for (auto& snapshot : snapshots) {
        if (snapshot.type == WebView::ProcessType::Browser)
            snapshot.type = WebView::ProcessType::Hub;
    }
    return respond(reply, snapshots);
}

bool hub_terminate_process(u64 child_id)
{
    return WebView::end_process(Application::process_manager(), child_id);
}

bool hub_view_needs_beforeunload_check(View* view)
{
    return view && view->needs_beforeunload_check();
}

void hub_view_session_history_traversal_items(View* view, i32 direction, void* reply)
{
    if (view)
        return respond(reply, view->session_history_traversal_items(direction));
    return respond(reply, Vector<WebView::ViewImplementation::SessionHistoryTraversalItem> {});
}

void hub_view_session_history_snapshot(View* view, void* reply)
{
    if (view)
        return respond(reply, Optional<WebView::SessionHistorySnapshot> { view->session_history_snapshot() });
    return respond(reply, Optional<WebView::SessionHistorySnapshot> {});
}

bool hub_view_restore_session_history_from_snapshot(View* view, Arguments::ViewRestoreSessionHistoryFromSnapshot& arguments)
{
    auto& snapshot = arguments.snapshot;
    return view && !view->restore_session_history_from_snapshot(move(snapshot)).is_error();
}

void hub_view_keep_state_for_discarding(View* view, void* reply)
{
    if (!view)
        return respond(reply, Optional<u64> {});
    return respond(reply, view->keep_state_for_discarding());
}

void hub_view_decline_discard(View* view)
{
    view->did_decline_discard();
}

void hub_view_unload_by_user_check(View* view, void* reply)
{
    if (!view)
        return respond(reply, Optional<Vector<u64>> {});
    return respond(reply, view->other_tabs_to_unload_by_user(MonotonicTime::now()));
}

void hub_forget_state_of_discarded_tab(u64 discarded_tab_state_id)
{
    WebView::ViewImplementation::forget_state_of_discarded_tab(discarded_tab_state_id);
}

void hub_release_held_source_of_navigation(Arguments::ReleaseHeldSourceOfNavigation& arguments)
{
    auto& navigation_id = arguments.navigation_id;
    WebView::WebContentPage::release_held_source_of_navigation(navigation_id);
}

void hub_view_history_step_at_delta(View* view, i32 delta, void* reply)
{
    if (!view)
        return respond(reply, Optional<i32> {});
    auto const& traversable = view->traversable();
    auto used_steps = traversable.session_history().used_steps();
    auto step_index = traversable.effective_current_session_history_step_index() + delta;
    if (step_index >= used_steps.size())
        return respond(reply, Optional<i32> {});
    return respond(reply, Optional<i32> { used_steps[step_index] });
}

bool hub_view_look_up_selected_text_at(View* view, Arguments::ViewLookUpSelectedTextAt& arguments)
{
    auto& position = arguments.position;
    return view && view->look_up_selected_text_at(position);
}

void hub_view_page_description(View* view, void* reply)
{
    if (!view)
        return respond(reply, URL::about_blank(), String {}, Gfx::IntSize {}, 1.0, 1.0);
    auto page = WebView::WebCompatReport::describe_page(*view);
    return respond(reply, page.url, page.user_agent, page.viewport_size, page.device_pixel_ratio, page.zoom_level);
}

void hub_view_load_navigation(View* view, Arguments::ViewLoadNavigation& arguments)
{
    auto& navigation = arguments.navigation;
    if (view)
        view->load(move(navigation));
    else
        WebView::WebContentPage::release_held_source_of_navigation(navigation.navigation_id);
}

void hub_view_translate_to(View* view, Arguments::ViewTranslateTo& arguments)
{
    auto& target_language = arguments.target_language;
    view->page_translation().translate_to(target_language);
}

void hub_view_show_original(View* view)
{
    view->page_translation().show_original();
}

void hub_view_download_translation_languages(View* view, Arguments::ViewDownloadTranslationLanguages& arguments)
{
    auto& target_language = arguments.target_language;
    view->page_translation().download_languages_for(target_language);
}

void hub_view_prefer_higher_quality_translation(View* view, bool prefers_higher_quality)
{
    view->page_translation().prefer_higher_quality_models(prefers_higher_quality);
}

void hub_view_download_url(View* view, Arguments::ViewDownloadUrl& arguments)
{
    auto& [url, prompt_for_path, image_mime_type] = arguments;
    view->download_url(url, prompt_for_path ? WebView::ViewImplementation::PromptForPath::Yes : WebView::ViewImplementation::PromptForPath::No, image_mime_type);
}

void hub_view_click_extension_menu_item(View* view, u64 item_id, u32 modifiers)
{
    WebView::ExtensionMenus::click(*view, item_id, modifiers);
}

void hub_view_authentication_closed(View* view, u64 request_id, Arguments::ViewAuthenticationClosed& arguments)
{
    if (arguments.username.has_value())
        view->authentication_closed(request_id, WebView::AuthenticationStore::Credentials { arguments.username->to_byte_string(), arguments.password.to_byte_string() });
    else
        view->authentication_closed(request_id, {});
}

void hub_view_save_screenshot(View* view, Arguments::ViewSaveScreenshot& arguments)
{
    auto& bitmap = arguments.bitmap;
    if (bitmap.is_valid())
        view->save_screenshot(*bitmap.bitmap());
}

void hub_view_request_selected_text(View* view, u64 request_id)
{
    auto view_id = view->view_id();
    auto promise = view->selected_text();
    promise->when_resolved([view_id, request_id](ByteString& text) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewSelectedText>(view_id, request_id, text);
    });
    promise->when_rejected([view_id, request_id](Error const&) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewSelectedText>(view_id, request_id, Optional<ByteString> {});
    });
}

void hub_view_request_close_preflight(View* view, u64 request_id)
{
    auto view_id = view->view_id();
    view->request_close_preflight([view_id, request_id](bool may_close) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewClosePreflightFinished>(view_id, request_id, may_close);
    });
}

void hub_view_request_page_dumps(View* view, u64 request_id)
{
    auto view_id = view->view_id();
    auto promise = WebView::WebCompatReport::request_page_dumps(*view);
    promise->when_resolved([view_id, request_id](String& dumps) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewPageDumps>(view_id, request_id, dumps);
    });
    promise->when_rejected([view_id, request_id](Error const&) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewPageDumps>(view_id, request_id, Optional<String> {});
    });
}

void hub_request_platform_features_description(u64 request_id)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::PlatformFeaturesDescription>(request_id, Application::the().describe_platform_features_for_report({}));
}

void hub_pip_did_resize(u64 view_id, Arguments::PipDidResize& arguments)
{
    auto& size = arguments.size;
    if (auto* window = PictureInPictureWindowInUI::find(view_id))
        window->did_resize(size);
}

void hub_pip_did_close(u64 view_id, bool video_keeps_playing)
{
    if (auto* window = PictureInPictureWindowInUI::find(view_id))
        window->did_close(video_keeps_playing);
}

void hub_extension_sidebar_opened(u64 view_id)
{
    Application::the().extension_sidebar_opened(view_id);
}

void hub_extension_command_activated(u64 view_id, Arguments::ExtensionCommandActivated& arguments)
{
    auto* view = find_view(view_id);
    if (view && view->is_tab())
        WebView::ExtensionActions::dispatch_command(*view, arguments.shortcut);
}

void hub_extension_action_clicked(u64 owner_view_id, Arguments::ExtensionActionClicked& arguments)
{
    auto& [extension_id, sidebar] = arguments;
    // NB: The UI shows the toolbar buttons of extensions in the windows of tabs.
    auto* view = find_view(owner_view_id);
    if (!view || !view->is_tab()) {
        dbgln("Hub: The popup of an extension can only open for a tab, which the view {} is not", owner_view_id);
        return;
    }
    if (auto result = sidebar ? WebView::ExtensionActions::toggle_sidebar(*view, extension_id) : WebView::ExtensionActions::click(*view, extension_id); result.is_error())
        dbgln("Hub: Unable to run the toolbar button of the extension {}: {}", extension_id, result.error());
}

void hub_extension_button_menu_items(u64 owner_view_id, Arguments::ExtensionButtonMenuItems& arguments, void* reply)
{
    auto& extension_id = arguments.extension_id;
    auto* view = find_view(owner_view_id);
    if (!view || !view->is_tab())
        return respond(reply, Vector<WebView::ExtensionMenu> {});
    return respond(reply, WebView::ExtensionMenus::button_menu_for(*view, extension_id));
}

void hub_open_extension_options_page(u64 owner_view_id, Arguments::OpenExtensionOptionsPage& arguments)
{
    auto& extension_id = arguments.extension_id;
    auto* view = find_view(owner_view_id);
    if (!view || !view->is_tab())
        return;
    if (auto result = WebView::ExtensionActions::open_options_page(*view, extension_id); result.is_error())
        dbgln("Hub: Unable to open the options page of the extension {}: {}", extension_id, result.error());
}

void hub_set_extension_pinned(Arguments::SetExtensionPinned& arguments)
{
    auto& [extension_id, pinned] = arguments;
    Application::the().set_extension_pinned(extension_id, pinned);
}

void hub_extension_popup_did_show(u64 view_id)
{
    if (auto* popup = Application::the().extension_popup_with_view(view_id))
        popup->view().set_accepts_input(true);
}

void hub_extension_popup_dismissed(u64 view_id)
{
    if (auto* popup = Application::the().extension_popup_with_view(view_id))
        Application::the().close_extension_popup(popup->owner_view_id());
}

void hub_install_extension_from_file(Arguments::InstallExtensionFromFile& arguments)
{
    auto& path = arguments.path;
    Application::the().begin_extension_install(path);
}

void hub_answer_extension_install(u64 request_id, bool accepted)
{
    Application::the().answer_extension_install(request_id, accepted);
}

void hub_answer_extension_permission_prompt(u64 request_id, bool accepted)
{
    Application::the().answer_extension_permission_prompt(request_id, accepted);
}

void hub_notification_shown(u64 id)
{
    if (auto* backend = NotificationBackendInUI::the(); backend && backend->on_shown)
        backend->on_shown(id);
}

void hub_notification_failed(u64 id)
{
    if (auto* backend = NotificationBackendInUI::the(); backend && backend->on_failed)
        backend->on_failed(id);
}

void hub_notification_clicked(u64 id)
{
    if (auto* backend = NotificationBackendInUI::the(); backend && backend->on_clicked)
        backend->on_clicked(id);
}

void hub_notification_closed(u64 id, bool by_user)
{
    if (auto* backend = NotificationBackendInUI::the(); backend && backend->on_closed)
        backend->on_closed(id, by_user ? WebView::NotificationBackend::ByUser::Yes : WebView::NotificationBackend::ByUser::No);
}

void hub_media_session_action(Arguments::MediaSessionAction& arguments)
{
    auto& [action, seek_offset, seek_time, fast_seek] = arguments;
    Application::the().media_session_coordinator().handle_action(action, seek_offset, seek_time, fast_seek);
}

void hub_geolocation_position(u64 id, Arguments::GeolocationPosition& arguments)
{
    auto& coordinates = arguments.coordinates;
    if (auto* provider = GeolocationProviderInUI::the())
        provider->did_receive_position(id, move(coordinates));
}

void hub_geolocation_error(u64 id, Arguments::GeolocationError& arguments)
{
    auto& error = arguments.error;
    if (auto* provider = GeolocationProviderInUI::the())
        provider->did_receive_error(id, move(error));
}

void hub_geolocation_authorization_changed(Arguments::GeolocationAuthorizationChanged& arguments)
{
    auto& authorization = arguments.authorization;
    if (auto* provider = GeolocationProviderInUI::the())
        provider->did_change_authorization(authorization);
}

void hub_capture_authorization_changed(Arguments::CaptureAuthorizationChanged& arguments)
{
    auto& [device, authorization] = arguments;
    // The authorizer starts from what the UI reported when it connected, so it has to exist to take a change.
    Application::the().capture_authorizer();
    if (auto* authorizer = CaptureAuthorizerInUI::the())
        authorizer->did_change_authorization(device, authorization);
}

void hub_default_browser_status_changed(Arguments::DefaultBrowserStatusChanged& arguments)
{
    auto& status = arguments.status;
    Application::the().default_browser().did_read_status(status);
}

void hub_default_browser_make_default_finished(bool failed, Arguments::DefaultBrowserMakeDefaultFinished& arguments)
{
    auto& system_message = arguments.system_message;
    if (auto* default_browser = DefaultBrowserInUI::the())
        default_browser->did_make_default({ .failed = failed, .system_message = move(system_message) });
}

void hub_gamepad_connected(Arguments::GamepadConnected& arguments)
{
    auto& [description, state] = arguments;
    if (auto* source = GamepadSourceInUI::the(); source && source->on_gamepad_connected)
        source->on_gamepad_connected(move(description), move(state));
}

void hub_gamepad_disconnected(u32 handle)
{
    if (auto* source = GamepadSourceInUI::the(); source && source->on_gamepad_disconnected)
        source->on_gamepad_disconnected(handle);
}

void hub_gamepad_states_changed(Arguments::GamepadStatesChanged& arguments)
{
    auto& states = arguments.states;
    if (auto* source = GamepadSourceInUI::the(); source && source->on_gamepad_states_changed)
        source->on_gamepad_states_changed(move(states));
}

void hub_system_time_zone_changed()
{
    WebView::WebContentClient::for_each_client([](WebView::WebContentClient& client) {
        client.async_system_time_zone_changed();
        return IterationDecision::Continue;
    });
}

void hub_translator_language_detected(u64 request_id, Arguments::TranslatorLanguageDetected& arguments)
{
    auto& language = arguments.language;
    if (auto* translator = TranslatorInUI::the())
        translator->did_detect_language(request_id, move(language));
}

void hub_translator_target_languages_ready(u64 request_id, Arguments::TranslatorTargetLanguagesReady& arguments)
{
    auto& target_languages = arguments.target_languages;
    if (auto* translator = TranslatorInUI::the())
        translator->did_get_target_languages(request_id, move(target_languages));
}

void hub_translator_translation_finished(u64 request_id, Arguments::TranslatorTranslationFinished& arguments)
{
    auto& runs = arguments.runs;
    if (auto* translator = TranslatorInUI::the())
        translator->did_translate(request_id, move(runs));
}

void hub_translator_languages_changed()
{
    if (auto* translator = TranslatorInUI::the(); translator && translator->on_languages_changed)
        translator->on_languages_changed();
}

void hub_spell_checker_checked(u64 request_id, Arguments::SpellCheckerChecked& arguments)
{
    auto& errors = arguments.errors;
    if (auto* spell_checker = SpellCheckerInUI::the())
        spell_checker->did_check(request_id, move(errors));
}

void hub_spell_checker_guessed(u64 request_id, Arguments::SpellCheckerGuessed& arguments)
{
    auto& guesses = arguments.guesses;
    if (auto* spell_checker = SpellCheckerInUI::the())
        spell_checker->did_guess(request_id, move(guesses));
}

void hub_spell_checker_suggested(u64 request_id, Arguments::SpellCheckerSuggested& arguments)
{
    auto& suggestion = arguments.suggestion;
    if (auto* spell_checker = SpellCheckerInUI::the())
        spell_checker->did_suggest(request_id, move(suggestion));
}

void hub_spell_checker_found_text_replacement(u64 request_id, Arguments::SpellCheckerFoundTextReplacement& arguments)
{
    auto& replacement = arguments.replacement;
    if (auto* spell_checker = SpellCheckerInUI::the())
        spell_checker->did_find_text_replacement(request_id, move(replacement));
}

void hub_external_url_handler_resolved(u64 request_id, Arguments::ExternalUrlHandlerResolved& arguments)
{
    auto& [handler_id, application_name, is_ladybird] = arguments;
    Application::the().did_resolve_external_url_handler(request_id, handler_id, move(application_name), is_ladybird);
}

void hub_external_url_launched(u64 request_id, bool launched)
{
    Application::the().did_launch_external_url(request_id, launched);
}

void hub_cancel_download(u64 id)
{
    Application::the().file_downloader().cancel_download(id);
}

void hub_pause_download(u64 id)
{
    Application::the().file_downloader().pause_download(id);
}

void hub_resume_download(u64 id)
{
    Application::the().file_downloader().resume_download(id);
}

void hub_retry_download(u64 id)
{
    Application::the().file_downloader().retry_download(id);
}

void hub_remove_inactive_download(u64 id)
{
    Application::the().file_downloader().remove_inactive_download(id);
}

void hub_prune_inactive_downloads(Arguments::PruneInactiveDownloads& arguments)
{
    auto& is_private = arguments.is_private;
    Application::the().file_downloader().prune_inactive_downloads(is_private);
}

void hub_pause_active_downloads()
{
    Application::the().file_downloader().pause_active_downloads();
}

void hub_cancel_unresumable_downloads()
{
    Application::the().file_downloader().cancel_unresumable_downloads();
}

void hub_active_view_changed(Arguments::ActiveViewChanged& arguments)
{
    auto& view_id = arguments.view_id;
    Application::the().set_active_view(view_id);
}

void hub_window_did_report(Arguments::WindowDidReport& arguments)
{
    auto& report = arguments.report;
    (void)WebView::ExtensionTabs::window_did_report(report);
}

void hub_window_request_done(u64 request_id, Arguments::WindowRequestDone& arguments)
{
    auto& [error, window_key] = arguments;
    WebView::ExtensionTabs::window_request_done(request_id, move(error), window_key);
}

void hub_extension_history_search_done(u64 search_id, Arguments::ExtensionHistorySearchDone& arguments)
{
    WebView::ExtensionPlaces::history_search_done(search_id, arguments.pages);
}

void hub_history_page_visited(Arguments::HistoryPageVisited& arguments)
{
    WebView::ExtensionPlaces::history_page_visited(arguments.page);
}

void hub_history_pages_removed(bool all_history, Arguments::HistoryPagesRemoved& arguments)
{
    WebView::ExtensionPlaces::history_pages_removed(all_history, arguments.urls);
}

void hub_extension_bookmarks_read(u64 request_id, Arguments::ExtensionBookmarksRead& arguments)
{
    WebView::ExtensionPlaces::bookmarks_read(request_id, arguments.items_json);
}

void hub_extension_closed_tabs_read(u64 request_id, Arguments::ExtensionClosedTabsRead& arguments)
{
    WebView::ExtensionPlaces::closed_tabs_read(request_id, arguments.closed_tabs_json);
}

void hub_extension_closed_tab_restored(u64 request_id, Arguments::ExtensionClosedTabRestored& arguments)
{
    WebView::ExtensionPlaces::closed_tab_restored(request_id, arguments.error, arguments.tab_id);
}

void hub_closed_tabs_changed()
{
    WebView::ExtensionPlaces::closed_tabs_changed();
}

void hub_answer_clipboard_text(u64 request_id, Arguments::AnswerClipboardText& arguments)
{
    auto& text = arguments.text;
    Application::the().did_read_clipboard_text(request_id, move(text));
}

void hub_answer_clipboard_item(u64 request_id, Arguments::AnswerClipboardItem& arguments)
{
    auto& item = arguments.item;
    Application::the().did_read_clipboard_item(request_id, move(item));
}

void hub_answer_download_path(u64 request_id, Arguments::AnswerDownloadPath& arguments)
{
    auto& path = arguments.path;
    Application::the().did_get_download_path(request_id, move(path));
}

void hub_update_settings(u64 change_id, Arguments::UpdateSettings& arguments)
{
    auto& changes_json = arguments.changes_json;
    ConnectionFromUI::the()->update_settings(change_id, move(changes_json));
}

void hub_set_private_force_dark_for_host(Arguments::SetPrivateForceDarkForHost& arguments)
{
    auto& [host, enabled] = arguments;
    if (enabled.has_value())
        Application::settings().set_force_dark_for_host(host, *enabled, WebView::IsPrivate::Yes);
    else
        Application::settings().reset_private_force_dark_for_host(host);
}

void hub_view_answer(View* view, u64 answer_id, bool answer)
{
    view->did_get_answer(answer_id, answer);
}

void hub_view_answer_permission_request(View* view, u64 answer_id, Arguments::ViewAnswerPermissionRequest& arguments)
{
    auto& outcome = arguments.outcome;
    view->did_get_permission_answer(answer_id, outcome);
}

void hub_view_answer_passkey_choice(View* view, u64 answer_id, Arguments::ViewAnswerPasskeyChoice& arguments)
{
    auto& index = arguments.index;
    view->did_get_passkey_choice(answer_id, index);
}

void hub_view_answer_pin(View* view, u64 answer_id, Arguments::ViewAnswerPin& arguments)
{
    auto& pin = arguments.pin;
    view->did_get_pin(answer_id, move(pin));
}

void hub_destroy_view(u64 view_id)
{
    Application::the().destroy_view(view_id);
}

void hub_release_backing_store(u64 page_id, i32 bitmap_id)
{
    // NB: A page can outlive its view, and a view can stop showing a page, so this goes by the page.
    Web::PageId id { page_id };
    auto client = WebView::WebContentClient::client_for_compositor_context_id(Web::compositor_context_id_for_page(id));
    if (!client.has_value())
        return;
    if (auto* page = client->page(id))
        page->release_presented_bitmap(bitmap_id);
}

void hub_did_refresh_display(u64 display_id, Arguments::DidRefreshDisplay& arguments)
{
    WebView::Application::the().notify_compositor_display_refreshed(display_id, arguments.refresh_time, arguments.refresh_interval);
}

void hub_view_enqueue_key_event(View* view, u64 input_id, Arguments::ViewEnqueueKeyEvent& arguments)
{
    auto& event = arguments.event;
    enqueue_input_from_ui(*view, input_id, move(event));
}

void hub_view_enqueue_mouse_event(View* view, u64 input_id, Arguments::ViewEnqueueMouseEvent& arguments)
{
    auto& event = arguments.event;
    enqueue_input_from_ui(*view, input_id, move(event));
}

void hub_view_enqueue_drag_event(View* view, u64 input_id, Arguments::ViewEnqueueDragEvent& arguments)
{
    auto& event = arguments.event;
    enqueue_input_from_ui(*view, input_id, move(event));
}

void hub_view_enqueue_pinch_event(View* view, Arguments::ViewEnqueuePinchEvent& arguments)
{
    auto& event = arguments.event;
    view->enqueue_input_event(move(event));
}

void hub_view_load(View* view, Arguments::ViewLoad& arguments)
{
    auto& [url, history_behavior] = arguments;
    if (!url.has_value())
        url = Application::extension_registry().new_tab_page_url(view->is_private(), Application::settings().new_tab_page_url());
    view->load_from_browser_ui(*url, history_behavior);
}

void hub_page_host_create(u64 page_host_id)
{
    WebView::PageHost::create(page_host_id,
        {
            .on_remote_layer_change = [page_host_id](Compositing::RemoteLayerHostHandle host_handle) {
                if (auto* ui = ConnectionFromUI::the())
                    ui->send<Messages::HubClient::PageHostSetRemoteLayer>(page_host_id, host_handle); },
            .on_synchronized_resize_frame_held = [page_host_id](u64 token) {
                if (auto* ui = ConnectionFromUI::the())
                    ui->send<Messages::HubClient::PageHostDidHoldSynchronizedResizeFrame>(page_host_id, token); },
            .on_synchronized_resize_committed = [page_host_id](u64 token) {
                if (auto* ui = ConnectionFromUI::the())
                    ui->send<Messages::HubClient::PageHostDidCommitSynchronizedResize>(page_host_id, token); },
        });
}

void hub_page_host_destroy(u64 page_host_id)
{
    WebView::PageHost::destroy(page_host_id);
}

void hub_page_host_show_view(u64 page_host_id, Arguments::PageHostShowView& arguments)
{
    auto& view_id = arguments.view_id;
    auto* page_host = WebView::PageHost::find(page_host_id);
    if (!page_host)
        return;
    page_host->show_view(view_id.has_value() ? find_view(*view_id) : nullptr);
}

void hub_page_host_begin_synchronized_resize(u64 page_host_id, u64 token)
{
    if (auto* page_host = WebView::PageHost::find(page_host_id))
        page_host->begin_synchronized_resize(token);
}

void hub_page_host_await_synchronized_resize_frame(u64 page_host_id, u64 token, Arguments::PageHostAwaitSynchronizedResizeFrame& arguments)
{
    auto& size = arguments.size;
    if (auto* page_host = WebView::PageHost::find(page_host_id))
        page_host->await_synchronized_resize_frame(token, size);
    else if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::PageHostDidHoldSynchronizedResizeFrame>(page_host_id, token);
}

void hub_page_host_commit_synchronized_resize(u64 page_host_id, u64 token)
{
    if (auto* page_host = WebView::PageHost::find(page_host_id))
        page_host->commit_synchronized_resize(token);
    else if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::PageHostDidCommitSynchronizedResize>(page_host_id, token);
}

void hub_view_set_page_host(View* view, Arguments::ViewSetPageHost& arguments)
{
    auto& page_host_id = arguments.page_host_id;
    auto* page_host = page_host_id.has_value() ? WebView::PageHost::find(*page_host_id) : nullptr;
    if (page_host)
        page_host->add_view(*view);
    else if (auto* current_page_host = view->page_host())
        current_page_host->remove_view(*view);
}

void hub_view_take_frame_snapshot(View* view, u64 request_id)
{
    auto view_id = view->view_id();
    view->take_frame_snapshot([view_id, request_id](Optional<Gfx::ShareableBitmap> snapshot) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewDidTakeFrameSnapshot>(view_id, request_id, move(snapshot));
    });
}

void hub_view_paste(View* view, Arguments::ViewPaste& arguments)
{
    auto& paste_mode = arguments.paste_mode;
    view->paste_from_clipboard(paste_mode);
}

void hub_view_dump_gc_graph(View* view)
{
    auto gc_graph_path = view->dump_gc_graph();
    if (gc_graph_path.is_error()) {
        warnln("\033[31;1mFailed to dump GC graph: {}\033[0m", gc_graph_path.error());
        return;
    }
    warnln("\033[33;1mDumped GC graph into {}\033[0m", gc_graph_path.value());
    if (auto source_dir = Core::Environment::get("LADYBIRD_SOURCE_DIR"sv); source_dir.has_value())
        warnln("\033[33;1mGC graph explorer: file://{}/Meta/gc-heap-explorer.html?script=file://{}\033[0m", *source_dir, gc_graph_path.value());
}

}

}
