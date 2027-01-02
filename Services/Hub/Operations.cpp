/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Hub/Application.h>
#include <Hub/ConnectionFromUI.h>
#include <Hub/HubCalls.h>
#include <Hub/HubRustFFI.h>
#include <Hub/HubServerEndpoint.h>
#include <Hub/Proxies.h>
#include <LibCore/Environment.h>
#include <LibCore/EventLoop.h>
#include <LibHTTP/HeaderList.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestClient.h>
#include <LibWebCommon/Loader/UserAgent.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CrashReportStore.h>
#include <LibWebView/DefaultBrowser.h>
#include <LibWebView/ExtensionActions.h>
#include <LibWebView/ExtensionMenus.h>
#include <LibWebView/ExtensionOmnibox.h>
#include <LibWebView/ExtensionPlaces.h>
#include <LibWebView/ExtensionPopup.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/GamepadManager.h>
#include <LibWebView/PageHost.h>
#include <LibWebView/PageSnapshotList.h>
#include <LibWebView/PageTranslation.h>
#include <LibWebView/ProcessSnapshot.h>
#include <LibWebView/ReportSubmission.h>
#include <LibWebView/Settings.h>
#include <LibWebView/TabPerformanceMonitor.h>
#include <LibWebView/UIRequestSession.h>
#include <LibWebView/URL.h>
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

bool hub_view_accepts_input(View const* view)
{
    return view->accepts_input();
}

bool hub_view_has_traversable(View const* view)
{
    return view->has_traversable();
}

void hub_push_view_state(View* view)
{
    view->push_state_to_ui();
}

PreparedClose hub_prepare_close(View* view)
{
    using Close = Function<void()>;
    return {
        .context = new Close(view->prepare_for_close_without_prompting()),
        .finish = [](void* close) { (*static_cast<Close*>(close))(); },
        .destroy = [](void* close) { delete static_cast<Close*>(close); },
    };
}

void hub_close_immediately(View* view)
{
    view->prepare_for_immediate_close();
}

void hub_keep_extension_session_values(u64 source, bool is_window, View const* tab)
{
    WebView::ExtensionPlaces::keep_session_values(source, is_window, tab);
}

template<typename... Fields>
static void respond(void* output, Fields const&... fields)
{
    IPC::MessageBuffer buffer;
    IPC::Encoder encoder { buffer };
    auto encode = [&](auto const& field) { MUST(encoder.encode(field)); };
    (encode(fields), ...);
    if (buffer.is_too_big_to_send())
        return hub_set_reply_fields(output, true, {}, {});
    auto attachments = IPC::release_raw_attachments(buffer.take_attachments());
    hub_set_reply_fields(output, false, buffer.data().span(), attachments);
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
            if (static_cast<Arguments const*>(object)->encode(encoder).is_error() || buffer.is_too_big_to_send())
                return false;
            auto attachments = IPC::release_raw_attachments(buffer.take_attachments());
            hub_append_fields(output, buffer.data().span(), attachments);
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
    state.new_tab_page_override = Application::extension_registry().new_tab_page_override();
    state.settings_json = Application::settings().serialized();
    state.user_agent = Application::the().user_agent_string();
    state.navigator_compatibility_mode = Application::the().navigator_compatibility_mode();
    state.scripting_enabled = Application::the().scripting_enabled();
    state.blocks_pop_ups = Application::the().blocks_pop_ups();
    state.devtools_enabled = Application::the().devtools_enabled();
    state.sandbox_is_disabled = options.disable_sandbox == WebView::DisableSandbox::Yes;
    state.gpu_painting_enabled = Application::the().compositor_gpu_painting_enabled();
    state.has_detached_downloads = Application::the().file_downloader().has_detached_downloads();
    state.downloads = ConnectionFromUI::downloads();
    state.urls = options.urls;
    state.raw_urls = options.raw_urls;
    state.new_window = options.new_window;
    state.crash_report_directory = WebView::CrashReportStore::the().directory();
    state.devtools_port = Application::the().devtools_enabled() ? Application::the().bound_devtools_port() : options.devtools_port;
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
        .web_ui_host = move(request.web_ui_host),
        .is_tab = request.is_tab,
    });
    if (!view) {
        auto state = empty_view_state();
        state.crash_overlay_active = true;
        return respond(reply, static_cast<u64>(0), state);
    }
    if (request.wait_for_window_report)
        WebView::ExtensionTabs::wait_for_window_report(view->view_id());
    // The Hub can announce the tab to extensions before the UI reports its window. Finish
    // restoring or duplicating it here so tabs.onCreated sees the values and can edit them.
    if (request.restore_extension_values_from.has_value())
        WebView::ExtensionPlaces::release_session_values(*request.restore_extension_values_from, false, view->view_id());
    else if (request.duplicate.has_value())
        view->copy_tab_state_from(request.duplicate->view_id, request.duplicate->discarded);
    return respond(reply, view->view_id(), view->current_state());
}

void hub_view_description(View* view, void* reply)
{
    // NB: The UI can ask about a view that the Hub has let go of already, and must not take the Hub down by that.
    if (!view)
        return respond(reply, empty_view_state());
    return respond(reply, view->current_state());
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

void hub_attach_devtools(u64 web_ui_id, Arguments::AttachDevtools& arguments)
{
    if (auto* web_ui = WebView::ApplicationWebUI::find(web_ui_id))
        (void)web_ui->attach_devtools(arguments.take_over);
}

bool hub_web_ui_consume_user_activation(u64 web_ui_id)
{
    auto* web_ui = WebView::ApplicationWebUI::find(web_ui_id);
    return web_ui && web_ui->consume_user_activation();
}

static Requests::Request* start_request(RequestOptions options, URL::URL url, HTTP::HeaderList const& headers, ReadonlyBytes body, WebView::IsPrivate is_private)
{
    WebView::UIRequestSession session(is_private);
    auto cache_mode = options.no_store ? HTTP::CacheMode::NoStore : HTTP::CacheMode::Default;
    auto credentials = options.include_credentials ? HTTP::Cookie::IncludeCredentials::Yes : HTTP::Cookie::IncludeCredentials::No;
    auto request = session.start_request(ByteString(options.method), url, headers, body, cache_mode, credentials);
    if (!request)
        return nullptr;
    request->set_buffered_request_finished_callback(
        [session = move(session), request = request.ptr(), header = StringView(options.response_header)](u64, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError> const& network_error,
            HTTP::HeaderList const& headers, Optional<u32> code, Optional<String> const&, Requests::CacheState, Core::ImmutableBytes payload) {
            if (auto* ui = ConnectionFromUI::the()) {
                auto value = headers.get(header);
                hub_request_finished(&ui->service(), request, {
                                                                  .had_network_error = network_error.has_value(),
                                                                  .has_code = code.has_value(),
                                                                  .code = code.value_or(0),
                                                                  .has_header = value.has_value(),
                                                                  .header = value.has_value() ? value->bytes() : ReadonlyBytes {},
                                                                  .body = payload.bytes(),
                                                              });
            }
        });
    return request.leak_ref();
}

Requests::Request* hub_fetch_search_suggestions(Arguments::FetchSearchSuggestions& arguments, RequestOptions options)
{
    auto& [engine_name, query, is_private] = arguments;
    auto engine = Application::settings().find_search_engine_by_name(engine_name);
    if (!engine.has_value())
        return nullptr;
    auto url = engine->suggestions_url_for_query(query);
    if (!url.has_value())
        return nullptr;

    auto headers = HTTP::HeaderList::create();
    headers->set({ "User-Agent"sv, Web::default_user_agent });
    return start_request(options, *url, headers, {}, is_private);
}

Requests::Request* hub_post_report(Arguments::PostReport& arguments, RequestOptions options)
{
    auto& [url, headers, body] = arguments;
    if (!WebView::ReportSubmission::is_report_server_url(url))
        return nullptr;
    auto request_headers = HTTP::HeaderList::create();
    for (auto& header : headers) {
        if (hub_is_report_header(header.name.bytes()))
            request_headers->append(move(header));
    }
    return start_request(options, url, request_headers, body.bytes(), WebView::IsPrivate::No);
}

void hub_stop_request(Requests::Request* request)
{
    request->stop();
}

void hub_release_request(Requests::Request* request)
{
    request->unref();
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

void hub_download_update(Arguments::DownloadUpdate& arguments)
{
    [[maybe_unused]] auto& version = arguments.version;
#if defined(LADYBIRD_HAS_UPDATE_CHECK)
    if (auto* update_checker = Application::the().update_checker())
        update_checker->download_update(version);
#endif
}

void hub_launch_devtools_client()
{
    if (auto result = Application::the().launch_devtools_client(); result.is_error())
        WebView::Application::the().display_error_dialog(MUST(String::formatted("Unable to launch the DevTools client: {}", result.error())));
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
        if (snapshot.site_url.has_value())
            snapshot.extension = Application::the().extension_snapshot_for_url(*snapshot.site_url);
    }
    return respond(reply, snapshots);
}

bool hub_terminate_process(u64 child_id)
{
    return WebView::end_process(Application::process_manager(), child_id);
}

bool hub_view_needs_beforeunload_check(View const* view)
{
    return view->needs_beforeunload_check();
}

void hub_view_close_preflight_state(View* view, void* reply)
{
    if (!view)
        return respond(reply, false, Vector<Web::HTML::CrossProcessId> {});
    return respond(reply, view->needs_beforeunload_check(), view->traversable().active_document_ids());
}

bool hub_view_confirm_extension_close(View* view)
{
    return view && WebView::ExtensionTabs::confirm_tab_close(*view);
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

bool hub_view_keep_state_for_discarding(View* view, u64 generation, u64* id)
{
    auto state = view->keep_state_for_discarding(generation);
    if (!state.has_value())
        return false;
    *id = *state;
    return true;
}

void hub_view_decline_discard(View* view, u64 generation)
{
    view->did_decline_discard(generation);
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

void hub_release_held_navigation(Arguments::ReleaseHeldNavigation& arguments)
{
    auto& navigation_id = arguments.navigation_id;
    (void)WebView::WebContentPage::take_held_navigation(navigation_id);
}

size_t hub_current_history_step_index(View const* view)
{
    return view->traversable().effective_current_session_history_step_index();
}

bool hub_history_step(View const* view, size_t index, i32* step)
{
    auto steps = view->traversable().session_history().used_steps();
    if (index >= steps.size())
        return false;
    *step = steps[index];
    return true;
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

void hub_view_load_held_navigation(View* view, Arguments::ViewLoadHeldNavigation& arguments)
{
    auto& navigation_id = arguments.navigation_id;
    auto navigation = WebView::WebContentPage::take_held_navigation(navigation_id);
    if (view && navigation.has_value())
        view->load(navigation.release_value());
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

void hub_view_click_extension_menu_item(View* view, u64 item_id, u32 modifiers)
{
    WebView::ExtensionMenus::click(*view, item_id, modifiers);
}

void hub_view_hide_extension_menu(View* view, u64 request_id)
{
    WebView::ExtensionMenus::hide(*view, request_id);
}

void hub_view_save_screenshot(View* view, Arguments::ViewSaveScreenshot& arguments)
{
    auto& bitmap = arguments.bitmap;
    if (bitmap.is_valid())
        view->save_screenshot(*bitmap.bitmap());
}

class Answer {
    AK_MAKE_NONCOPYABLE(Answer);

public:
    explicit Answer(PendingReply* reply)
        : m_reply(reply)
    {
    }

    Answer(Answer&& other)
        : m_reply(exchange(other.m_reply, nullptr))
    {
    }

    ~Answer()
    {
        if (m_reply)
            hub_finish_reply(m_reply, false, {}, {});
    }

    void operator()(IPC::ReplyOr<void> result)
    {
        if (!result.is_error())
            hub_finish_reply(exchange(m_reply, nullptr), true, {}, {});
    }

    void operator()(auto const& value)
    {
        IPC::MessageBuffer buffer;
        IPC::Encoder encoder { buffer };
        MUST(encoder.encode(value));
        if (buffer.is_too_big_to_send())
            return hub_finish_reply(exchange(m_reply, nullptr), false, {}, {});
        auto attachments = IPC::release_raw_attachments(buffer.take_attachments());
        hub_finish_reply(exchange(m_reply, nullptr), true, buffer.data().span(), attachments);
    }

private:
    PendingReply* m_reply;
};

void hub_view_request_selected_text(View* view, PendingReply* reply)
{
    view->selected_text()->when_resolved([reply = Answer { reply }](ByteString& text) mutable { reply(text); });
}

void hub_view_request_close_preflight(View* view, PendingReply* reply)
{
    view->request_close_preflight(Answer { reply });
}

void hub_view_request_page_dumps(View* view, PendingReply* reply)
{
    WebView::WebCompatReport::request_page_dumps(*view)->when_resolved([reply = Answer { reply }](String& dumps) mutable { reply(dumps); });
}

void hub_view_add_page_to_snapshot_list(View* view, PendingReply* reply)
{
    view->add_page_to_snapshot_list([reply = Answer { reply }](bool was_added) mutable { reply(was_added); });
}

void hub_list_page_snapshots(PendingReply* reply)
{
    Answer { reply }(WebView::PageSnapshotList::to_json());
}

void hub_remove_all_page_snapshots()
{
    WebView::PageSnapshotList::remove_all();
}

void hub_request_platform_features_description(PendingReply* reply)
{
    Answer { reply }(Application::the().describe_platform_features_for_report({}));
}

void hub_extension_command_activated(View* view, Arguments::ExtensionCommandActivated& arguments)
{
    WebView::ExtensionActions::dispatch_command(*view, arguments.shortcut);
}

void hub_view_extension_omnibox_query(View* view, u64 load_serial, u64 query_id, Arguments::ViewExtensionOmniboxQuery& arguments)
{
    WebView::ExtensionOmnibox::change(*view, load_serial, query_id, arguments.query);
}

void hub_view_delete_extension_suggestion(View* view, u64 load_serial, u64 suggestion_id)
{
    WebView::ExtensionOmnibox::delete_suggestion(*view, load_serial, suggestion_id);
}

void hub_view_extension_omnibox_entered(View* view, u64 load_serial, u64 suggestion_id, Arguments::ViewExtensionOmniboxEntered& arguments)
{
    WebView::ExtensionOmnibox::enter(*view, load_serial, arguments.query, arguments.disposition, suggestion_id);
}

void hub_extension_action_clicked(View* view, Arguments::ExtensionActionClicked& arguments)
{
    auto& [extension_id, kind, button, modifiers] = arguments;
    if (auto result = WebView::ExtensionActions::click(*view, extension_id, button, modifiers, kind); result.is_error())
        dbgln("Hub: Unable to run the toolbar button of the extension {}: {}", extension_id, result.error());
}

void hub_view_bookmark_menu_items(View* view, u64 request_id, Arguments::ViewBookmarkMenuItems& arguments, void* reply)
{
    if (!view)
        return respond(reply, Vector<WebView::ExtensionMenu> {});
    return respond(reply, WebView::ExtensionMenus::bookmark_menu_for(*view, request_id, arguments.bookmark_id));
}

void hub_view_tab_menu_items(View* view, u64 request_id, void* reply)
{
    if (!view)
        return respond(reply, Vector<WebView::ExtensionMenu> {});
    return respond(reply, WebView::ExtensionMenus::tab_menu_for(*view, request_id));
}

void hub_view_tools_menu_items(View* view, u64 request_id, void* reply)
{
    if (!view)
        return respond(reply, Vector<WebView::ExtensionMenu> {});
    return respond(reply, WebView::ExtensionMenus::tools_menu_for(*view, request_id));
}

void hub_extension_button_menu_items(View* view, u64 request_id, Arguments::ExtensionButtonMenuItems& arguments, void* reply)
{
    if (!view)
        return respond(reply, Vector<WebView::ExtensionMenu> {});
    return respond(reply, WebView::ExtensionMenus::button_menu_for(*view, request_id, arguments.extension_id, arguments.button));
}

void hub_open_extension_options_page(View* view, Arguments::OpenExtensionOptionsPage& arguments)
{
    auto& extension_id = arguments.extension_id;
    if (auto result = WebView::ExtensionActions::open_options_page(*view, extension_id); result.is_error())
        dbgln("Hub: Unable to open the options page of the extension {}: {}", extension_id, result.error());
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

void hub_geolocation_position(GeolocationProviderInUI::Callbacks* callbacks, Arguments::GeolocationPosition& arguments)
{
    callbacks->on_success(move(arguments.coordinates));
}

void hub_geolocation_error(GeolocationProviderInUI::Callbacks* callbacks, Arguments::GeolocationError& arguments)
{
    callbacks->on_error(move(arguments.error));
}

void hub_geolocation_authorization_changed(Arguments::GeolocationAuthorizationChanged& arguments)
{
    auto& authorization = arguments.authorization;
    if (auto* provider = GeolocationProviderInUI::the())
        provider->did_change_authorization(authorization);
}

void hub_default_browser_status_changed(Arguments::DefaultBrowserStatusChanged& arguments)
{
    auto& status = arguments.status;
    Application::the().default_browser().did_read_status(status);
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
    WebView::Application::the().system_time_zone_did_change();
}

void hub_translator_languages_changed()
{
    if (auto* translator = TranslatorInUI::the(); translator && translator->on_languages_changed)
        translator->on_languages_changed();
}

void hub_window_did_report(Arguments::WindowDidReport& arguments)
{
    auto& report = arguments.report;
    (void)WebView::ExtensionTabs::window_did_report(report);
}

void hub_update_settings(u64 change_id, Arguments::UpdateSettings& arguments)
{
    // NB: This process owns the settings, so what the UI did not change stays as it is here, however old its copy is.
    hub_applying_settings(&ConnectionFromUI::the()->service(), change_id);
    Application::settings().apply_changes(arguments.changes_json);
}

void hub_set_private_force_dark_for_host(Arguments::SetPrivateForceDarkForHost& arguments)
{
    auto& [host, enabled] = arguments;
    if (enabled.has_value())
        Application::settings().set_force_dark_for_host(host, *enabled, WebView::IsPrivate::Yes);
    else
        Application::settings().reset_force_dark_for_host(host, WebView::IsPrivate::Yes);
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

    // WebDriver starts the UI with about:blank. The new tab already has its initial blank document,
    // and a second navigation can still be committing when WebDriver navigates the tab.
    if (Application::browser_options().webdriver_browser_endpoint.has_value() && url == URL::about_blank()) {
        if (auto* ui = ConnectionFromUI::the(); ui && !hub_ui_ready(&ui->service()))
            return;
    }

    view->load_from_browser_ui(url, history_behavior);
}

void hub_view_check_single_word_search(View* view, Arguments::ViewCheckSingleWordSearch& arguments, PendingReply* reply)
{
    WebView::check_single_word_search(arguments.input, view->session(), Answer { reply });
}

void hub_page_host_create(u64 page_host_id)
{
    WebView::PageHost::create(page_host_id, [page_host_id](Compositing::RemoteLayerHostHandle host_handle) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::PageHostSetRemoteLayer>(page_host_id, host_handle);
    });
}

void hub_page_host_destroy(u64 page_host_id)
{
    WebView::PageHost::destroy(page_host_id);
}

void hub_page_host_show_view(u64 page_host_id, View* view)
{
    if (auto* page_host = WebView::PageHost::find(page_host_id))
        page_host->show_view(view);
}

void hub_page_host_begin_synchronized_resize(u64 page_host_id, u64 token)
{
    if (auto* page_host = WebView::PageHost::find(page_host_id))
        page_host->begin_synchronized_resize(token);
}

void hub_page_host_await_synchronized_resize_frame(u64 page_host_id, u64 token, Arguments::PageHostAwaitSynchronizedResizeFrame& arguments, PendingReply* reply)
{
    if (auto* page_host = WebView::PageHost::find(page_host_id))
        page_host->await_synchronized_resize_frame(token, arguments.size, Answer { reply });
    else
        Answer { reply }({});
}

void hub_page_host_commit_synchronized_resize(u64 page_host_id, u64 token, PendingReply* reply)
{
    if (auto* page_host = WebView::PageHost::find(page_host_id))
        page_host->commit_synchronized_resize(token, Answer { reply });
    else
        Answer { reply }({});
}

void hub_view_set_page_host(View* view, u64 const* page_host_id)
{
    auto* page_host = page_host_id ? WebView::PageHost::find(*page_host_id) : nullptr;
    if (page_host)
        page_host->add_view(*view);
    else if (auto* current_page_host = view->page_host())
        current_page_host->remove_view(*view);
}

void hub_view_take_frame_snapshot(View* view, PendingReply* reply)
{
    view->take_frame_snapshot(Answer { reply });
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
