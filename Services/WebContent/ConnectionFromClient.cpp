/*
 * Copyright (c) 2020-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2021-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2022, Tobias Christiansen <tobyase@serenityos.org>
 * Copyright (c) 2022, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2023-2024, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllocationTrace.h>
#include <AK/Debug.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/Math.h>
#include <AK/OwnPtr.h>
#include <AK/QuickSort.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <AK/Utf16StringBuilder.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Process.h>
#include <LibCore/StatsLog.h>
#include <LibDevTools/IndexedDBSerialization.h>
#include <LibFetch/Loader/ContentBlocker.h>
#include <LibFetch/Loader/LoaderConfig.h>
#include <LibGC/Heap.h>
#include <LibGC/Internals.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/Color.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibGfx/Palette.h>
#include <LibIPC/Transport.h>
#include <LibUnicode/TimeZone.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/CSS/CustomPropertyData.h>
#include <LibWeb/CSS/Parser/ErrorReporter.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleScope.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/Compositor/CompositorConnection.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/CookieStore/CookieStore.h>
#include <LibWeb/DOM/AbstractElement.h>
#include <LibWeb/DOM/Attr.h>
#include <LibWeb/DOM/CharacterData.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/Dump.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/FileAPI/BlobURLStore.h>
#include <LibWeb/Gamepad/GamepadRegistry.h>
#include <LibWeb/HTML/AutoplaySettings.h>
#include <LibWeb/HTML/BroadcastChannel.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/FormAssociatedElement.h>
#include <LibWeb/HTML/HTMLIFrameElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLOptionElement.h>
#include <LibWeb/HTML/HTMLTextAreaElement.h>
#include <LibWeb/HTML/HistoryExecutor.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/RemoteNavigable.h>
#include <LibWeb/HTML/Scripting/DevToolsConsole.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/SessionHistoryEntry.h>
#include <LibWeb/HTML/Storage.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WorkerAgentParent.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/Loader/SourceHighlighter.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/EventHandler.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/DocumentPaintState.h>
#include <LibWeb/Painting/FlexboxInspectorOverlay.h>
#include <LibWeb/Painting/PaintingRustBridge.h>
#include <LibWeb/PermissionsAPI/PermissionStore.h>
#include <LibWeb/PictureInPicture/PictureInPictureController.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/Platform/FontPlugin.h>
#include <LibWeb/Platform/RemoteImageCodecPlugin.h>
#include <LibWeb/PointerLock/PointerLock.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/ServiceWorker/CacheStorage.h>
#include <LibWeb/ServiceWorker/HandleFetch.h>
#include <LibWeb/ServiceWorker/ServiceWorkerContainer.h>
#include <LibWeb/UIEvents/InputTypes.h>
#include <LibWeb/WebDriver/BiDi/Network.h>
#include <LibWeb/WebExtensions/ContentScripts.h>
#include <LibWeb/WebExtensions/ExtensionAPI.h>
#include <LibWebCommon/HTML/SelectedFile.h>
#include <LibWebCommon/Infra/Strings.h>
#include <LibWebCommon/Loader/UserAgent.h>
#include <LibWebCommon/WebDriver/Error.h>
#include <LibWebCommon/WebExtensions/MatchPatternSet.h>
#include <LibWebCommon/WebView/AccessibilityNodeData.h>
#include <LibWebCommon/WebView/Attribute.h>
#include <LibWebCommon/WebView/DictionaryLookup.h>
#include <WebContent/ConnectionFromClient.h>
#include <WebContent/DevToolsDebugger.h>
#include <WebContent/DevToolsIndexedDB.h>
#include <WebContent/PageClient.h>
#include <WebContent/PageHost.h>
#include <WebContent/TestConnection.h>
#include <WebContent/WebContentClientEndpoint.h>
#include <WebContent/WebContentCompositorHost.h>
#include <WebContent/WebDriverBiDi.h>
#include <WebContent/Worker/WorkerThread.h>

namespace WebContent {

ConnectionFromClient::ConnectionFromClient(NonnullOwnPtr<IPC::Transport> transport, bool enable_test_mode)
    : IPC::ConnectionFromClient<WebContentClientEndpoint, WebContentServerEndpoint>(*this, move(transport), 1)
    , m_page_host(PageHost::create(*this))
    , m_enable_test_mode(enable_test_mode)
{
    // The UI process started this process, and die() ends it. So, once the UI process has closed the connection, shut
    // down right away, rather than handle startup messages and make sync requests on a closed connection.
    set_peer_owns_this_process(true);

    Web::StorageAPI::set_storage_area_mirror_client(this);
    Web::IndexedDB::set_indexed_db_client(this);
}

ConnectionFromClient::~ConnectionFromClient()
{
    Web::StorageAPI::set_storage_area_mirror_client(nullptr);
    Web::IndexedDB::set_indexed_db_client(nullptr);
}

Web::Compositor::CompositorConnection* ConnectionFromClient::compositor_process_connection() const
{
    if (!m_compositor_connection || !m_compositor_connection->is_open())
        return nullptr;
    return m_compositor_connection.ptr();
}

// How long a canvas waits for the first Compositor process, which the Browser can hold back until the system probe
// reports — or gives up, after 4 seconds.
static constexpr auto first_compositor_connection_timeout = AK::Duration::from_seconds(5);

Web::Compositor::CompositorConnection* ConnectionFromClient::wait_for_first_compositor_process_connection()
{
    if (m_compositor_connection || m_gave_up_waiting_for_first_compositor_connection)
        return compositor_process_connection();

    auto message = wait_for_specific_endpoint_message_until<Messages::WebContentServer::ConnectToCompositorProcess>(MonotonicTime::now() + first_compositor_connection_timeout);
    if (!message) {
        m_gave_up_waiting_for_first_compositor_connection = true;
        return nullptr;
    }
    connect_to_compositor_process(message->take_handle(), message->take_render_clock_handle(), message->last_keyboard_dispatch_id());
    return compositor_process_connection();
}

void ConnectionFromClient::did_destroy_compositor_context(Web::CompositorContextId context_id)
{
    async_did_destroy_compositor_context(context_id);
}

void ConnectionFromClient::die()
{
    // Immediate termination skips atexit handlers.
    AK::AllocationTrace::finish();
    Core::Process::terminate_immediately(0);
}

// What the main thread and each worker thread give up when the process is short of memory.
static void release_memory_of_this_thread()
{
    Web::Fetch::Fetching::clear_http_memory_cache();
    // NB: This comes last, so that what the steps before it let go of goes back to the system as well.
    GC::Heap::the().collect_garbage_and_return_memory_to_system();
}

// The browser asks for this when the process is near its memory limit, or when its tabs were hidden for a while. The
// process gives up everything it can work without. What it gives up may cost time to make again.
void ConnectionFromClient::release_memory()
{
    // NB: The browser asks for more than one reason, and one release serves all requests that wait for it.
    static bool is_pending = false;
    if (is_pending)
        return;
    is_pending = true;

    Web::CSS::StyleScope::release_kept_data();
    Web::CSS::StyleScope::release_shaped_texts();
    // NB: The JIT hints are shared by every thread of the process, so they go here, once, with the HTTP memory caches.
    Web::Bindings::clear_javascript_jit_hints();

    WebWorker::post_to_worker_threads(release_memory_of_this_thread);
    // NB: This is deferred so that garbage collection runs with as little on the stack as possible.
    Core::deferred_invoke([] {
        is_pending = false;
        release_memory_of_this_thread();
    });
}

void ConnectionFromClient::set_font_service(IPC::TransportHandle handle, IPC::File catalog, u64 catalog_size, u64 generation)
{
    MUST(Gfx::FontDatabase::install_font_service(move(handle), move(catalog), catalog_size, generation));
    Web::Platform::FontPlugin::install(m_enable_test_mode);
}

void ConnectionFromClient::initialize(Web::PageId initial_page_id, Vector<Web::HTML::RemoteNavigableDescriptor> remote_navigables, Web::HTML::CrossProcessId root_navigable_id, Web::HTML::CrossProcessIdAllocator cross_process_id_allocator, Web::HTML::RendererSeed renderer_seed, Web::HTML::SessionHistoryEntryDescriptor initial_history_entry, Web::HTML::CrossProcessId initial_document_id, Web::HTML::EnvironmentId initial_environment_id, Web::HTML::VisibilityState system_visibility_state)
{
    m_page_host->initialize(initial_page_id, move(remote_navigables), root_navigable_id, cross_process_id_allocator, renderer_seed, move(initial_history_entry), initial_document_id, move(initial_environment_id), system_visibility_state);
}

void ConnectionFromClient::create_top_level_page(Web::PageId page_id, Web::HTML::CrossProcessId root_navigable_id, Web::HTML::SessionHistoryEntryDescriptor initial_history_entry, Web::HTML::CrossProcessId initial_document_id, Web::HTML::EnvironmentId initial_environment_id, Web::HTML::VisibilityState system_visibility_state)
{
    m_page_host->create_top_level_page(page_id, root_navigable_id, move(initial_history_entry), initial_document_id, move(initial_environment_id), system_visibility_state);
}

void ConnectionFromClient::create_representing_page(Web::PageId page_id, Vector<Web::HTML::RemoteNavigableDescriptor> remote_navigables)
{
    auto& page = m_page_host->create_page(page_id);
    page.page().create_remote_navigable_graph(move(remote_navigables));
}

void ConnectionFromClient::create_embedded_page(Web::PageId page_id, Vector<Web::HTML::RemoteNavigableDescriptor> remote_navigables, Web::HTML::CrossProcessId root_navigable_id, Web::HTML::SessionHistoryEntryDescriptor initial_history_entry, Web::HTML::VisibilityState system_visibility_state)
{
    auto& page = m_page_host->create_page(page_id);
    page.page().set_system_visibility_state(system_visibility_state);
    page.page().create_remote_navigable_graph(move(remote_navigables));
    page.page().begin_hosting(root_navigable_id, initial_history_entry);
}

void ConnectionFromClient::media_session_action(Web::PageId page_id, Web::Bindings::MediaSessionAction action, Optional<double> seek_offset, Optional<double> seek_time, Optional<bool> fast_seek)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().handle_media_session_action(action, seek_offset, seek_time, fast_seek);
}

void ConnectionFromClient::insert_remote_navigable(Web::PageId page_id, Web::HTML::RemoteNavigableDescriptor navigable)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().insert_remote_navigable(move(navigable));
}

void ConnectionFromClient::remove_remote_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().remove_remote_navigable(navigable_id);
}

void ConnectionFromClient::update_remote_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::ReplicatedNavigableState state)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().update_remote_navigable(navigable_id, move(state));
}

void ConnectionFromClient::content_navigable_completely_finished_loading(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().content_navigable_completely_finished_loading(navigable_id);
}

void ConnectionFromClient::update_local_root_container_state(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::ReplicatedContainerState state)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;
    auto* navigable = as_if<Web::HTML::LocalNavigable>(page->page().navigable_with_id(navigable_id).ptr());
    if (!navigable || !navigable->is_local_root())
        return;
    navigable->set_root_container_state(move(state));
}

void ConnectionFromClient::begin_hosting_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::SessionHistoryEntryDescriptor current_history_entry, Web::HTML::VisibilityState system_visibility_state)
{
    if (auto page = this->page(page_id); page.has_value()) {
        page->page().set_system_visibility_state(system_visibility_state);
        // The container can have destroyed the navigable before the request arrived.
        if (auto navigable = Web::HTML::remote_navigable_with_id(page->page(), navigable_id); navigable && !navigable->has_been_destroyed())
            page->page().begin_hosting(navigable_id, current_history_entry);
    }
}

void ConnectionFromClient::discard_provisional_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().discard_provisional_navigable(navigable_id);
}

void ConnectionFromClient::stop_hosting_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::ReplicatedNavigableState replicated_state)
{
    if (auto page = this->page(page_id); page.has_value()) {
        page->page().stop_hosting(navigable_id, move(replicated_state));
        page->page().client().request_frame();
    }
}

void ConnectionFromClient::set_rendering_stats_displayed(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, bool displayed)
{
    if (!Core::StatsLog::the())
        return;
    if (auto page = this->page(page_id); page.has_value()) {
        auto* navigable = as_if<Web::HTML::LocalNavigable>(page->page().navigable_with_id(navigable_id).ptr());
        if (navigable && navigable->is_local_root())
            Web::set_rendering_pending_ancestors_displayed(*navigable, displayed);
    }
}

void ConnectionFromClient::set_hosted_root_viewport(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::DevicePixelSize size, Web::DevicePixelRect viewport_intersection, double device_pixel_ratio)
{
    if (auto page = this->page(page_id); page.has_value())
        page->set_hosted_root_viewport(navigable_id, size, viewport_intersection, device_pixel_ratio);
}

void ConnectionFromClient::set_viewport_is_fullscreen(Web::PageId page_id, Web::ViewportIsFullscreen is_fullscreen)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().set_viewport_is_fullscreen(is_fullscreen);
}

void ConnectionFromClient::deny_fullscreen_window(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().did_deny_fullscreen_window();
}

void ConnectionFromClient::answer_pointer_lock_request(Web::PageId page_id, Web::PointerLockResponse response)
{
    if (auto page = this->page(page_id); page.has_value())
        Web::PointerLock::handle_lock_request_response(page->page(), response);
}

void ConnectionFromClient::end_middle_button_scroll_for_press(Web::PageId page_id, u64 input_event_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().end_middle_button_scroll_for_press(input_event_id);
}

void ConnectionFromClient::take_pointer_lock(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value())
        Web::PointerLock::lose_pointer_lock(page->page());
}

void ConnectionFromClient::set_ongoing_navigation(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Utf16String navigation_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->set_ongoing_navigation(navigable_id, move(navigation_id));
}

void ConnectionFromClient::adopt_held_navigation(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Utf16String navigation_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->adopt_held_navigation(navigable_id, move(navigation_id));
}

void ConnectionFromClient::navigate_to_a_fragment(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, URL::URL url, Web::HTML::HistoryHandlingBehavior history_handling, Web::HTML::UserNavigationInvolvement user_involvement, Utf16String navigation_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->navigate_to_a_fragment(navigable_id, url, history_handling, user_involvement, move(navigation_id));
}

void ConnectionFromClient::navigate_to_a_javascript_url(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, URL::URL url, Web::HTML::HistoryHandlingBehavior history_handling, URL::Origin initiator_origin, Web::HTML::NavigationSourceSnapshot source_snapshot_params, Web::HTML::UserNavigationInvolvement user_involvement, Web::ContentSecurityPolicy::Directives::Directive::NavigationType csp_navigation_type, Utf16String navigation_id)
{
    if (auto page = this->page(page_id); page.has_value()) {
        page->navigate_to_a_javascript_url(navigable_id, url, history_handling, initiator_origin, source_snapshot_params, user_involvement, csp_navigation_type, move(navigation_id));
        return;
    }
    async_did_fail_navigation_population(page_id, navigable_id, move(navigation_id), Web::HTML::ResponseBodyAdopted::No);
}

void ConnectionFromClient::navigation_ended(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Utf16String navigation_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->navigation_ended(navigable_id, navigation_id);
}

void ConnectionFromClient::navigation_params_creation_started(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Utf16String navigation_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->navigation_params_creation_started(navigable_id, navigation_id);
}

void ConnectionFromClient::clear_pending_resource_timing_start_time_of_container(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Utf16String navigation_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->clear_pending_resource_timing_start_time_of_container(navigable_id, navigation_id);
}

void ConnectionFromClient::deliver_posted_message(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::MessageDescriptor message)
{
    if (auto page = this->page(page_id); page.has_value())
        page->deliver_posted_message(navigable_id, move(message));
}

void ConnectionFromClient::report_violation_of_environment(Web::PageId page_id, Web::HTML::EnvironmentId environment_id, u64 policy_index, Web::ContentSecurityPolicy::RemoteViolationDirective directive, URL::URL resource)
{
    if (auto page = this->page(page_id); page.has_value())
        page->report_violation_of_environment(environment_id, policy_index, directive, move(resource));
}

void ConnectionFromClient::take_text_directive_user_activation(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, u64 request_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->take_text_directive_user_activation(navigable_id, request_id);
}

void ConnectionFromClient::report_navigation_response_violation(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::ContentSecurityPolicy::SerializedPolicy policy, Utf16String directive, URL::URL resource)
{
    if (auto page = this->page(page_id); page.has_value())
        page->report_navigation_response_violation(navigable_id, policy, Utf16FlyString { directive }, move(resource));
}

void ConnectionFromClient::close_traversable_from_script(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;
    if (auto* traversable = as_if<Web::HTML::LocalTraversableNavigable>(page->page().navigable_with_id(navigable_id).ptr()))
        traversable->close_top_level_traversable_from_script();
}

void ConnectionFromClient::run_focusing_steps_for_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::FocusTrigger focus_trigger)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;
    if (auto* navigable = as_if<Web::HTML::LocalNavigable>(page->page().navigable_with_id(navigable_id).ptr())) {
        if (auto document = navigable->active_document())
            document->run_focusing_steps(*document, focus_trigger);
    }
}

void ConnectionFromClient::navigate_focus_sequentially_into_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, bool forward)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;
    if (auto* navigable = as_if<Web::HTML::LocalNavigable>(page->page().navigable_with_id(navigable_id).ptr())) {
        if (auto document = navigable->active_document(); document && document->is_fully_active())
            document->navigate_focus_sequentially_into(forward);
    }
}

void ConnectionFromClient::navigate_focus_sequentially_from_container_of(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, bool forward)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;
    auto navigable = page->page().navigable_with_id(navigable_id);
    if (!navigable)
        return;
    auto container = navigable->container();
    if (!container || !container->document().is_fully_active())
        return;
    container->document().navigate_focus_sequentially_from_container(*container, forward);
}

void ConnectionFromClient::focus_window_of_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;
    auto* navigable = as_if<Web::HTML::LocalNavigable>(page->page().navigable_with_id(navigable_id).ptr());
    if (!navigable)
        return;
    if (auto window = navigable->active_window())
        window->focus();
}

void ConnectionFromClient::set_opener_of_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId opener_navigable_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;
    auto* navigable = as_if<Web::HTML::LocalNavigable>(page->page().navigable_with_id(navigable_id).ptr());
    auto opener = Web::HTML::navigable_with_id_in_any_page(page->page(), opener_navigable_id);
    if (!navigable || !navigable->active_browsing_context() || !opener)
        return;
    navigable->active_browsing_context()->set_opener_browsing_context(*opener);
    navigable->report_opener_browsing_context();
}

Optional<PageClient&> ConnectionFromClient::page(Web::PageId index, SourceLocation location)
{
    if (auto page = m_page_host->page(index); page.has_value())
        return *page;

    dbgln("ConnectionFromClient::{}: Did not find a page with ID {}", location.function_name(), index);
    return {};
}

Optional<PageClient const&> ConnectionFromClient::page(Web::PageId index, SourceLocation location) const
{
    if (auto page = m_page_host->page(index); page.has_value())
        return *page;

    dbgln("ConnectionFromClient::{}: Did not find a page with ID {}", location.function_name(), index);
    return {};
}

void ConnectionFromClient::close_server()
{
    shutdown();
}

void ConnectionFromClient::start_worker_thread(IPC::TransportHandle worker_transport, Web::HTML::AgentType agent_type)
{
    // NB: The UI process notices a transport that nobody takes up, and tells the owners that their worker is gone.
    if (auto result = WebWorker::start_worker_thread(move(worker_transport), agent_type); result.is_error())
        dbgln("Unable to start a thread for a worker: {}", result.error());
}

Messages::WebContentServer::GetWindowHandleResponse ConnectionFromClient::get_window_handle(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value())
        return as<Web::HTML::LocalTraversableNavigable>(*page->page().top_level_traversable()).window_handle().to_utf8();
    return String {};
}

void ConnectionFromClient::set_window_handle(Web::PageId page_id, String handle)
{
    if (auto page = this->page(page_id); page.has_value()) {
        page->set_window_handle(Utf16String::from_utf8(handle));
        page->send_current_needs_beforeunload_check();
    }
}

// A WebDriver command sees what the commands before it did, such as the viewport they set. The sizes that the windows
// took while a rendering update was in flight become their sizes before the command runs.
static void take_viewport_sizes_held_for_webdriver_command(PageHost& page_host)
{
    page_host.for_each_page([](PageClient& page_client) {
        if (page_client.page().has_local_traversable())
            page_client.page().local_traversable()->take_viewport_size_held_for_rendering_update_in_flight();
    });
}

void ConnectionFromClient::run_webdriver_command(Web::PageId page_id, u64 command_id, Optional<Web::HTML::CrossProcessId> navigable_id, String name, JsonValue payload, Vector<String> arguments, Optional<Compositing::ScreenshotRequestId> screenshot_request_id)
{
    auto page = this->page(page_id);
    if (!page.has_value()) {
        // NB: A command the driver is waiting on must be answered even when its page is gone here.
        async_webdriver_command_complete(page_id, command_id, Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::NoSuchWindow, "Window not found"sv));
        return;
    }

    take_viewport_sizes_held_for_webdriver_command(*m_page_host);
    page->run_webdriver_command(command_id, navigable_id, name, move(payload), move(arguments), screenshot_request_id);
}

void ConnectionFromClient::run_webdriver_bidi_command(Web::PageId page_id, u64 command_id, Web::HTML::CrossProcessId navigable_id, String method, JsonValue params, Optional<Compositing::ScreenshotRequestId> screenshot_request_id)
{
    auto page = this->page(page_id);
    if (!page.has_value()) {
        // NB: A command the driver is waiting on must be answered even when its page is gone here.
        async_webdriver_command_complete(page_id, command_id, Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::NoSuchFrame, "Browsing context not found"sv));
        return;
    }

    take_viewport_sizes_held_for_webdriver_command(*m_page_host);
    WebContent::run_webdriver_bidi_command(*page, command_id, navigable_id, method, move(params), screenshot_request_id);
}

void ConnectionFromClient::set_webdriver_bidi_session_state(Web::WebDriver::BiDiSessionState state)
{
    WebContent::set_webdriver_bidi_session_state(*this, move(state));
}

void ConnectionFromClient::resolve_webdriver_bidi_network_interception(Web::Fetch::Infrastructure::FetchControllerToken controller, Web::Fetch::Engine::ContinuationId continuation, Web::Fetch::Engine::NetworkDecision decision, Optional<u64> answer_id)
{
    auto was_taken = Web::WebDriver::BiDi::resolve_network_interception(controller, continuation, move(decision));
    if (answer_id.has_value())
        async_did_answer_webdriver_bidi_network_interception(*answer_id, was_taken);
}

void ConnectionFromClient::set_webdriver_session_config(Web::PageId page_id, Web::WebDriver::UserPromptHandler user_prompt_handler, Web::WebDriver::PageLoadStrategy page_load_strategy, bool strict_file_interactability, JsonValue timeouts)
{
    if (auto page = this->page(page_id); page.has_value())
        page->set_webdriver_session_config(move(user_prompt_handler), page_load_strategy, strict_file_interactability, timeouts);
}

void ConnectionFromClient::did_handle_webdriver_mouse_event(Web::PageId page_id, u64 request_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->did_handle_webdriver_mouse_event(request_id);
}

void ConnectionFromClient::run_webdriver_user_prompt_handling(Web::PageId page_id, u64 request_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->run_webdriver_user_prompt_handling(request_id);
}

void ConnectionFromClient::connect_to_web_ui(Web::PageId page_id, IPC::TransportHandle handle)
{
    if (auto page = this->page(page_id); page.has_value()) {
        // FIXME: Propagate this error back to the browser.
        if (auto result = page->connect_to_web_ui(move(handle)); result.is_error())
            dbgln("Unable to connect to the WebUI host: {}", result.error());
    }
}

void ConnectionFromClient::disconnect_from_image_decoder()
{
    auto disconnect = [] {
        static_cast<Web::Platform::RemoteImageCodecPlugin&>(Web::Platform::ImageCodecPlugin::the()).disconnect_client();
    };
    disconnect();
    WebWorker::post_to_worker_threads(disconnect);
}

void ConnectionFromClient::connect_to_compositor_process(IPC::TransportHandle handle, IPC::TransportHandle render_clock_handle, u64 last_keyboard_dispatch_id)
{
    auto transport = MUST(handle.create_transport());
    m_compositor_connection_replaced_another = !m_compositor_connection.is_null();
    if (m_compositor_connection) {
        m_compositor_connection->on_compositor_lost = nullptr;
        m_compositor_connection->on_keyboard_scroll_finished = nullptr;
        m_compositor_connection->on_mouse_event = nullptr;
        m_compositor_connection->on_pinch_event = nullptr;
    }
    // A nested event loop can leave keys in an older Hub batch. The new connection cannot
    // answer those keys, and its pointer events must still follow them.
    m_last_key_before_compositor_connection = max(m_last_key_before_compositor_connection, last_keyboard_dispatch_id);
    m_last_keyboard_scroll_result_id = m_last_key_before_compositor_connection;
    m_compositor_connection = adopt_ref(*new Web::Compositor::CompositorConnection(move(transport)));
    m_compositor_connection->on_mouse_event = [this](Web::PageId page_id, Web::MouseEvent event) {
        mouse_event(page_id, {}, move(event), m_last_keyboard_scroll_result_id);
    };
    m_compositor_connection->on_keyboard_scroll_finished = [this](u64 dispatch_id, bool performed_default_action, Optional<u64> scroll_count) {
        finish_keyboard_scroll(dispatch_id, { performed_default_action, scroll_count });
    };
    m_compositor_connection->on_pinch_event = [this](Web::PageId page_id, Web::PinchEvent event) {
        pinch_event(page_id, {}, event, m_last_keyboard_scroll_result_id);
    };
    m_compositor_connection->on_compositor_lost = [this] {
        m_page_host->compositor_process_lost();
        dispatch_ready_input();
    };
    m_compositor_connection->on_request_video_presentation_channel = [this] {
        async_request_video_presentation_channel();
    };

    m_compositor_connection->attach_render_clock(move(render_clock_handle));
    m_compositor_connection->hand_poster_to_paint_thread();
    dispatch_ready_input();
}

void ConnectionFromClient::compositor_process_reconnected()
{
    m_page_host->compositor_process_reconnected(m_compositor_connection_replaced_another);
}

void ConnectionFromClient::connect_to_request_server(IPC::TransportHandle handle, int client_id, Optional<Utf16String> top_level_site)
{
    if (on_request_server_connection)
        on_request_server_connection(handle, client_id, top_level_site);
}

ErrorOr<IPC::TransportHandle> ConnectionFromClient::request_media_server_transport_handle()
{
    async_request_media_server_connection();
    auto answer = wait_for_specific_endpoint_message<Messages::WebContentServer::MediaServerConnectionReady>(MayCancel::Yes);
    if (!answer || !answer->handle().has_value())
        return Error::from_string_literal("The Browser did not connect a media server");
    return answer->take_handle().release_value();
}

void ConnectionFromClient::media_server_connection_ready(Optional<IPC::TransportHandle>)
{
    dbgln("The Browser connected a media server that nothing is waiting for");
}

ErrorOr<NonnullOwnPtr<IPC::Transport>> ConnectionFromClient::request_audio_server_transport()
{
    return TRY(request_audio_server_transport_handle()).create_transport();
}

ErrorOr<IPC::TransportHandle> ConnectionFromClient::request_audio_server_transport_handle()
{
    auto response = send_sync_but_allow_failure<Messages::WebContentClient::RequestAudioServerConnection>();
    if (!response || !response->handle().has_value())
        return Error::from_string_literal("The Browser did not connect an audio server");
    return response->take_handle().release_value();
}

ErrorOr<NonnullOwnPtr<IPC::Transport>> ConnectionFromClient::request_camera_server_transport()
{
    auto response = send_sync_but_allow_failure<Messages::WebContentClient::RequestCameraServerConnection>();
    if (!response || !response->handle().has_value())
        return Error::from_string_literal("The Browser did not connect a camera server");
    return response->take_handle()->create_transport();
}

ErrorOr<IPC::TransportHandle> ConnectionFromClient::request_screen_capture_server_transport_handle()
{
    auto response = send_sync_but_allow_failure<Messages::WebContentClient::RequestScreenCaptureServerConnection>();
    if (!response || !response->handle().has_value())
        return Error::from_string_literal("The Browser did not connect a screen capture server");
    return response->take_handle().release_value();
}

ErrorOr<NonnullOwnPtr<IPC::Transport>> ConnectionFromClient::request_webrtc_client_transport()
{
    auto response = send_sync_but_allow_failure<Messages::WebContentClient::RequestWebrtcClientConnection>();
    if (!response || !response->handle().has_value())
        return Error::from_string_literal("The Browser did not launch a WebRTCClient");
    return response->take_handle()->create_transport();
}

ErrorOr<NonnullOwnPtr<IPC::Transport>> ConnectionFromClient::request_image_decoder_transport()
{
    auto response = send_sync_but_allow_failure<Messages::WebContentClient::RequestImageDecoderConnection>();
    if (!response || !response->handle().has_value())
        return Error::from_string_literal("The Browser did not connect an image decoder");
    return response->take_handle()->create_transport();
}

TestConnection* ConnectionFromClient::test_connection()
{
    if (m_test_connection)
        m_test_connection->prepare_to_send();
    return m_test_connection;
}

void ConnectionFromClient::connect_to_test_endpoint(IPC::TransportHandle handle)
{
    auto transport = MUST(handle.create_transport());
    m_test_connection = TestConnection::construct(move(transport), *this);
}

void ConnectionFromClient::update_system_theme(Web::PageId page_id, Core::AnonymousBuffer theme_buffer)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    auto impl = Gfx::PaletteImpl::create_with_anonymous_buffer(theme_buffer);
    page->set_palette_impl(*impl);
}

void ConnectionFromClient::set_site_compatibility_data(JsonValue data)
{
    auto parsed_data = Web::SiteCompatibilityData::from_json(data);
    if (parsed_data.is_error()) {
        warnln("Ignoring invalid site compatibility data: {}", parsed_data.error());
        return;
    }
    Web::set_site_compatibility_data(parsed_data.release_value());
    m_page_host->invalidate_user_style();
}

void ConnectionFromClient::set_permission_snapshot(Web::Permissions::PermissionSnapshot snapshot)
{
    Web::PermissionsAPI::PermissionStore::the().apply_snapshot(move(snapshot));
}

void ConnectionFromClient::update_screen_rects(Web::PageId page_id, Vector<Web::DevicePixelRect> rects, Vector<Web::DevicePixelRect> available_rects, u32 main_screen)
{
    if (auto page = this->page(page_id); page.has_value())
        page->set_screen_rects(rects, available_rects, main_screen);
}

void ConnectionFromClient::populate_navigation(Web::PageId page_id, Web::HTML::NavigationPopulation population)
{
    auto page = this->page(page_id);
    if (!page.has_value()) {
        async_did_fail_navigation_population(page_id, population.navigable_id, population.navigation_id.release_value(), Web::HTML::ResponseBodyAdopted::No);
        return;
    }

    page->populate_navigation(move(population));
}

void ConnectionFromClient::stop_loading(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value() && page->page().has_local_traversable())
        page->page().local_traversable()->stop_loading();
}

void ConnectionFromClient::run_beforeunload_check(Web::PageId page_id, Web::HTML::CrossProcessId check_id, Vector<Web::HTML::CrossProcessId> document_ids, Optional<Utf16String> navigation_id, Optional<Web::HTML::SessionHistoryEntryDescriptor> target_entry, Optional<Web::HTML::UserNavigationInvolvement> user_involvement_for_navigate_event, Web::HTML::UnloadPromptShown unload_prompt_shown)
{
    auto page = this->page(page_id);
    if (!page.has_value()) {
        async_beforeunload_check_result(page_id, check_id, navigation_id.has_value() ? Web::HTML::CheckIfUnloadingIsCanceledResult::CanceledByNavigate : Web::HTML::CheckIfUnloadingIsCanceledResult::Continue, unload_prompt_shown);
        return;
    }

    page->page().history_executor().run_ui_beforeunload_check(check_id, move(document_ids), move(navigation_id), move(target_entry), user_involvement_for_navigate_event, unload_prompt_shown, GC::create_function(Web::HTML::main_thread_event_loop().heap(), GC::captures(make_weak_ptr<ConnectionFromClient>(), page_id, check_id), [](auto& connection, auto& page_id, auto& check_id, Web::HTML::CheckIfUnloadingIsCanceledResult result, Web::HTML::UnloadPromptShown unload_prompt_shown) {
        if (!connection)
            return;
        connection->async_beforeunload_check_result(page_id, check_id, result, unload_prompt_shown);
    }));
}

void ConnectionFromClient::discard_embedded_page(Web::PageId page_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    // Input events are only taken by a page hosting a document, so drop the ones still queued for this page. The view
    // waits for every event it sent to finish, so they are reported as dropped.
    Queue<Web::QueuedInputEvent> events_for_other_pages;
    while (!m_input_event_queue.is_empty()) {
        auto event = m_input_event_queue.dequeue();
        if (event.page_id != page_id) {
            events_for_other_pages.enqueue(move(event));
            continue;
        }
        for (auto coalesced_event_id : event.coalesced_event_ids)
            async_did_finish_handling_input_event(page_id, coalesced_event_id, Web::EventResult::Dropped, {});
        async_did_finish_handling_input_event(page_id, Web::input_event_id(event.event), Web::EventResult::Dropped, {});
    }
    while (!events_for_other_pages.is_empty())
        m_input_event_queue.enqueue(events_for_other_pages.dequeue());

    page->page().discard();
}

void ConnectionFromClient::queue_navigation_api_state_clear_task(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id)
{
    auto page = this->page(page_id);
    auto* navigable = page.has_value() ? as_if<Web::HTML::LocalNavigable>(page->page().navigable_with_id(navigable_id).ptr()) : nullptr;
    if (!navigable)
        return;

    navigable->queue_navigation_api_state_clear_task();
}

void ConnectionFromClient::continue_history_navigation_population(Web::PageId page_id, Web::HTML::CrossProcessId operation_id, Web::HTML::NavigationPopulation population)
{
    auto navigable_id = population.navigable_id;
    if (auto page = this->page(page_id); page.has_value() && page->page().history_executor().resume_history_navigation_population(operation_id, move(population)))
        return;
    async_changing_navigable_history_job_ready(page_id, operation_id, navigable_id, Web::HTML::ChangingNavigableHistoryStepJobDisposition::Skipped, false);
}

void ConnectionFromClient::populate_history_entry_document(Web::PageId page_id, Web::HTML::CrossProcessId operation_id, Web::HTML::SessionHistoryEntryDescriptor target_entry, Optional<Web::Bindings::NavigationType> navigation_type, bool ongoing_navigation_is_traversal, Web::HTML::NavigationPopulation population)
{
    auto navigable_id = population.navigable_id;
    auto page = this->page(page_id);
    if (!page.has_value()) {
        async_changing_navigable_history_job_ready(page_id, operation_id, navigable_id, Web::HTML::ChangingNavigableHistoryStepJobDisposition::Skipped, false);
        return;
    }
    page->page().history_executor().populate_ui_history_entry_document(operation_id, move(target_entry), navigation_type, ongoing_navigation_is_traversal, move(population),
        GC::create_function(Web::HTML::main_thread_event_loop().heap(), GC::captures(make_weak_ptr<ConnectionFromClient>(), page_id, operation_id, navigable_id), [](auto& connection, auto& page_id, auto& operation_id, auto& navigable_id, Web::HTML::ChangingNavigableHistoryStepJobDisposition disposition, bool update_only) {
            if (!connection)
                return;
            connection->async_changing_navigable_history_job_ready(page_id, operation_id, navigable_id, disposition, update_only);
        }));
}

void ConnectionFromClient::run_changing_navigable_history_job(Web::PageId page_id, Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::SessionHistoryEntryDescriptor target_entry, Web::HTML::UserNavigationInvolvement user_involvement, Optional<Web::Bindings::NavigationType> navigation_type, Optional<Utf16String> finalized_navigation_id, bool ongoing_navigation_is_traversal, Web::HTML::HistoryStepPopulation population)
{
    auto page = this->page(page_id);
    if (!page.has_value()) {
        async_changing_navigable_history_job_ready(page_id, operation_id, navigable_id, Web::HTML::ChangingNavigableHistoryStepJobDisposition::Skipped, false);
        return;
    }

    page->page().history_executor().run_ui_changing_navigable_history_job(operation_id, navigable_id, move(target_entry), user_involvement, navigation_type, move(finalized_navigation_id), ongoing_navigation_is_traversal, population, GC::create_function(Web::HTML::main_thread_event_loop().heap(), GC::captures(make_weak_ptr<ConnectionFromClient>(), page_id, operation_id, navigable_id), [](auto& connection, auto& page_id, auto& operation_id, auto& navigable_id, Web::HTML::ChangingNavigableHistoryStepJobDisposition disposition, bool update_only) {
        if (!connection)
            return;
        connection->async_changing_navigable_history_job_ready(page_id, operation_id, navigable_id, disposition, update_only);
    }));
}

void ConnectionFromClient::clear_ongoing_history_traversal(Web::PageId page_id, Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().history_executor().clear_ui_changing_navigable_ongoing_traversal(operation_id, navigable_id);
}

void ConnectionFromClient::apply_changing_navigable_continuation(Web::PageId page_id, Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::SessionHistoryEntryIdentity target_entry, u64 script_history_length, u64 script_history_index, Vector<Web::HTML::SessionHistoryEntryDescriptor> entries_for_navigation_api, Web::HTML::HistoryEntryUpdates updates, bool hold_parser_start)
{
    auto page = this->page(page_id);
    if (!page.has_value()) {
        async_changing_navigable_continuation_applied(page_id, operation_id, navigable_id, {}, {});
        return;
    }

    page->page().history_executor().apply_ui_changing_navigable_continuation(operation_id, navigable_id, target_entry, { script_history_length, script_history_index }, move(entries_for_navigation_api), move(updates), hold_parser_start, GC::create_function(Web::HTML::main_thread_event_loop().heap(), GC::captures(make_weak_ptr<ConnectionFromClient>(), page_id, operation_id, navigable_id), [](auto& connection, auto& page_id, auto& operation_id, auto& navigable_id, Optional<Web::HTML::HostedNavigableState> activated_navigable_state, Optional<Web::HTML::SessionHistoryEntryPersistedState> previous_entry_persisted_state) {
        if (!connection)
            return;
        connection->async_changing_navigable_continuation_applied(page_id, operation_id, navigable_id, move(activated_navigable_state), move(previous_entry_persisted_state));
    }));
}

void ConnectionFromClient::unload_displayed_document_and_apply_changing_navigable_continuation(Web::PageId page_id, Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::SessionHistoryEntryIdentity target_entry, u64 script_history_length, u64 script_history_index, Vector<Web::HTML::SessionHistoryEntryDescriptor> entries_for_navigation_api, Web::HTML::HistoryEntryUpdates updates, bool hold_parser_start)
{
    auto page = this->page(page_id);
    if (!page.has_value()) {
        async_changing_navigable_continuation_applied(page_id, operation_id, navigable_id, {}, {});
        return;
    }

    page->page().history_executor().unload_displayed_document_and_apply_ui_changing_navigable_continuation(operation_id, navigable_id, target_entry, { script_history_length, script_history_index }, move(entries_for_navigation_api), move(updates), hold_parser_start, GC::create_function(Web::HTML::main_thread_event_loop().heap(), GC::captures(make_weak_ptr<ConnectionFromClient>(), page_id, operation_id, navigable_id), [](auto& connection, auto& page_id, auto& operation_id, auto& navigable_id, Optional<Web::HTML::HostedNavigableState> activated_navigable_state, Optional<Web::HTML::SessionHistoryEntryPersistedState> previous_entry_persisted_state) {
        if (!connection)
            return;
        connection->async_changing_navigable_continuation_applied(page_id, operation_id, navigable_id, move(activated_navigable_state), move(previous_entry_persisted_state));
    }));
}

// NB: A document that went away, or that is not the one the navigable shows any more, has no parser to start.
void ConnectionFromClient::release_held_parser_start(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId document_id)
{
    auto page = this->page(page_id);
    auto* navigable = page.has_value() ? as_if<Web::HTML::LocalNavigable>(page->page().navigable_with_id(navigable_id).ptr()) : nullptr;
    auto document = navigable ? navigable->active_document() : nullptr;
    if (document && document->id() == document_id) {
        document->release_held_parser_start();
        return;
    }
    // NB: A release that comes before the document became active cancels the hold.
    Web::HTML::HistoryExecutor::cancel_held_parser_start(navigable_id, document_id);
}

void ConnectionFromClient::run_descendant_unload_task(Web::PageId page_id, Web::HTML::CrossProcessId unload_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::ChildNavigableDestruction child_navigable_destruction, Web::HTML::StopHostingAfterUnload stop_hosting_after_unload)
{
    auto page = this->page(page_id);
    auto navigable = Web::HTML::local_navigable_with_id(navigable_id);
    if (!page.has_value() || !navigable) {
        async_descendant_unload_task_complete(page_id, unload_id, navigable_id);
        return;
    }
    VERIFY(&navigable->page() == &page->page());

    navigable->run_ui_descendant_unload_task(child_navigable_destruction, stop_hosting_after_unload, GC::create_function(navigable->heap(), GC::captures(make_weak_ptr<ConnectionFromClient>(), page_id, unload_id, navigable_id), [](auto& connection, auto& page_id, auto& unload_id, auto& navigable_id) {
        if (!connection)
            return;
        connection->async_descendant_unload_task_complete(page_id, unload_id, navigable_id);
    }));
}

void ConnectionFromClient::continue_child_navigable_destruction(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    // The child has already been marked as destroyed, so a lookup through the page no longer finds it.
    GC::Ptr<Web::HTML::Navigable> navigable = Web::HTML::local_navigable_with_id(navigable_id);
    if (!navigable || &navigable->page() != &page->page())
        navigable = Web::HTML::remote_navigable_with_id(page->page(), navigable_id);
    if (!navigable)
        return;
    Web::HTML::NavigableContainer::continue_destroying_the_child_navigable(*navigable);
}

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#abort-a-document-and-its-descendants
void ConnectionFromClient::abort_navigable_document(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;
    auto* navigable = as_if<Web::HTML::LocalNavigable>(page->page().navigable_with_id(navigable_id).ptr());
    if (!navigable || !navigable->active_window())
        return;

    // 3. For each descendantNavigable of descendantNavigables, queue a global task on the navigation and traversal task source given descendantNavigable's active window to perform the following steps:
    Web::HTML::queue_global_task(Web::HTML::Task::Source::NavigationAndTraversal, navigable->active_window()->relevant_settings_object(), GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *navigable }), [](auto& navigable) {
        auto document = navigable->active_document();
        if (!document)
            return;
        // NOTE: This is not in the spec but we need to abort ongoing navigations in all descendant navigables.
        //       See https://github.com/whatwg/html/issues/9711
        navigable->stop_ongoing_navigation();

        // 1. Abort descendantNavigable's active document.
        // NB: With its own descendants, hosted here or elsewhere, which the requesting process could not reach.
        document->abort_a_document_and_its_descendants();
    }));
}

// https://fullscreen.spec.whatwg.org/#exit-fullscreen
void ConnectionFromClient::unfullscreen_navigable_document(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;
    auto* navigable = as_if<Web::HTML::LocalNavigable>(page->page().navigable_with_id(navigable_id).ptr());
    if (!navigable)
        return;

    // 15. For each descendantDoc in descendantDocs:
    // NB: doc is hosted by another process, which asks this process to run these steps for navigable's document and
    //     the documents of navigable's descendants.
    Vector<GC::Root<Web::HTML::Navigable>> inclusive_descendants;
    inclusive_descendants.append(*navigable);
    if (auto document = navigable->active_document())
        inclusive_descendants.extend(document->descendant_navigables());
    page->page().unfullscreen_descendant_documents(inclusive_descendants);
}

// https://fullscreen.spec.whatwg.org/#dom-element-requestfullscreen
void ConnectionFromClient::fullscreen_navigable_container(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId requesting_navigable_id, Web::Fullscreen::RequestType request_type)
{
    auto page = this->page(page_id);
    GC::Ptr<Web::HTML::NavigableContainer> container;
    if (page.has_value()) {
        if (auto navigable = page->page().navigable_with_id(navigable_id))
            container = navigable->container();
    }
    if (container) {
        // 11 to 13, for the part of the chain of containers this process holds.
        if (auto hosted_root = page->page().fullscreen_element_and_its_containers(*container, request_type, Web::Page::ElementIsRequestedElement::No)) {
            page->page().client().page_did_request_container_fullscreen(hosted_root->id(), requesting_navigable_id, request_type);
            return;
        }
    }

    // The request waits in the process holding the requesting document until the whole chain is fullscreen.
    async_navigable_container_fullscreen_complete(page_id, requesting_navigable_id);
}

void ConnectionFromClient::container_fullscreen_complete(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().container_fullscreen_complete(navigable_id);
}

// https://fullscreen.spec.whatwg.org/#exit-fullscreen
void ConnectionFromClient::unfullscreen_navigable_container(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id)
{
    auto page = this->page(page_id);
    GC::Ptr<Web::HTML::NavigableContainer> container;
    if (page.has_value()) {
        if (auto navigable = page->page().navigable_with_id(navigable_id))
            container = navigable->container();
    }

    // 12.6. If container's iframe fullscreen flag is set, break.
    auto* iframe = container ? as_if<Web::HTML::HTMLIFrameElement>(*container) : nullptr;
    if (!container || (iframe && Web::HTML::iframe_fullscreen_flag(*iframe)) || !container->document().is_fully_active() || !container->document().fullscreen_element()) {
        // The collection ends here, and the requesting process finishes its exit with the documents it holds.
        async_navigable_container_unfullscreen_complete(page_id, navigable_id);
        return;
    }

    // The collection carries on from the container's document, in the process that holds it: with it the documents
    // above, and the resize the process holding the top-level traversable decides on. The requesting process waits
    // for that exit to complete.
    Web::HTML::TemporaryExecutionContext context { container->document().relevant_settings_object(), Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
    container->document().exit_fullscreen(nullptr, navigable_id);
}

void ConnectionFromClient::container_unfullscreen_complete(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().container_unfullscreen_complete(navigable_id);
}

void ConnectionFromClient::run_traversable_close_unload_task(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value())
        as<Web::HTML::LocalTraversableNavigable>(*page->page().local_traversable()).run_ui_traversable_close_unload_task();
}

void ConnectionFromClient::update_nonchanging_navigable_history_state(Web::PageId page_id, Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, u64 script_history_length, u64 script_history_index)
{
    auto page = this->page(page_id);
    auto* navigable = page.has_value() ? as_if<Web::HTML::LocalNavigable>(page->page().navigable_with_id(navigable_id).ptr()) : nullptr;
    if (!navigable) {
        async_nonchanging_navigable_history_state_updated(page_id, operation_id, navigable_id);
        return;
    }

    navigable->update_nonchanging_navigable_history_step_state({ script_history_length, script_history_index }, GC::create_function(navigable->heap(), GC::captures(make_weak_ptr<ConnectionFromClient>(), page_id, operation_id, navigable_id), [](auto& connection, auto& page_id, auto& operation_id, auto& navigable_id) {
        if (!connection)
            return;
        connection->async_nonchanging_navigable_history_state_updated(page_id, operation_id, navigable_id);
    }));
}

void ConnectionFromClient::complete_history_operation(Web::PageId page_id, Web::HTML::CrossProcessId operation_id, Web::HistoryOperationOutcome outcome, Optional<i32> target_entry_step, u64 session_history_entry_count)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    if (auto* traversable = as_if<Web::HTML::LocalTraversableNavigable>(*page->page().top_level_traversable()))
        traversable->set_session_history_entry_count(session_history_entry_count);
    page->page().history_executor().complete_ui_history_operation(operation_id, move(outcome), target_entry_step);
}

void ConnectionFromClient::set_viewport(Web::PageId page_id, Web::DevicePixelSize size, double device_pixel_ratio, Web::ViewportIsFullscreen is_fullscreen)
{
    if (auto page = this->page(page_id); page.has_value()) {
        page->set_viewport(size, device_pixel_ratio);
        page->page().set_viewport_is_fullscreen(is_fullscreen);
    }
}

void ConnectionFromClient::key_event(Web::PageId page_id, Web::KeyEvent event, u64 dispatch_id, bool wait_for_keyboard_scroll)
{
    auto& pending = m_pending_key_events.ensure(dispatch_id);
    pending.page_id = page_id;
    pending.event = move(event);
    // A nested event loop may already have closed the page before this batch resumes.
    if (!wait_for_keyboard_scroll || !m_page_host->page(page_id).has_value())
        pending.scroll_result = KeyboardScrollResult {};
    dispatch_ready_input();
}

void ConnectionFromClient::dispatch_key_event_without_scrolling(Web::PageId, u64 dispatch_id)
{
    finish_keyboard_scroll(dispatch_id, {});
}

void ConnectionFromClient::finish_key_events_for_closed_page(Web::PageId page_id)
{
    // Closing a page can unbind its compositor context before a key reaches it. Let the input
    // queue drop the key without holding up other pages sharing the connection.
    for (auto& [_, pending] : m_pending_key_events) {
        if (pending.event.has_value() && pending.page_id == page_id)
            pending.scroll_result = KeyboardScrollResult {};
    }
    dispatch_ready_input();
}

void ConnectionFromClient::finish_keyboard_scroll(u64 dispatch_id, KeyboardScrollResult result)
{
    if (dispatch_id < m_next_keyboard_dispatch_id)
        return;
    auto& pending = m_pending_key_events.ensure(dispatch_id);
    if (pending.scroll_result.has_value())
        return;
    pending.scroll_result = result;
    m_last_keyboard_scroll_result_id = max(m_last_keyboard_scroll_result_id, dispatch_id);
    dispatch_ready_input();
}

// Either half of a key can arrive first, and a nested event loop can dispatch a later Hub batch
// before the current one finishes. Always wait for the Hub, even after losing the compositor.
void ConnectionFromClient::dispatch_ready_input()
{
    for (;;) {
        auto pending = m_pending_key_events.find(m_next_keyboard_dispatch_id);
        if (pending == m_pending_key_events.end() || !pending->value.event.has_value())
            return;
        if (!pending->value.scroll_result.has_value()
            && m_next_keyboard_dispatch_id > m_last_key_before_compositor_connection
            && m_compositor_connection && m_compositor_connection->can_send_message_to_compositor())
            return;

        auto page_id = pending->value.page_id;
        auto event = pending->value.event.release_value();
        auto result = pending->value.scroll_result;
        auto following_input = move(pending->value.following_input);
        m_pending_key_events.remove(pending);
        ++m_next_keyboard_dispatch_id;

        if (!result.has_value()) {
            async_did_finish_handling_input_event(page_id, event.id, Web::EventResult::Dropped, {});
        } else {
            // A scroll result suppresses the key's default action, including text insertion. Only a
            // scroll key can have had its default action performed by the compositor.
            if (event.type == Web::KeyEvent::Type::KeyDown && !event.native_editing_binding_resolved && Web::is_keyboard_scroll_key(event.key, event.modifiers)) {
                event.async_scroll_performed_default_action = result->performed_default_action;
                event.user_input_scroll_count_with_nothing_to_scroll = result->user_input_scroll_count_with_nothing_to_scroll;
            }
            enqueue_input_event({ page_id, move(event), {}, {} });
        }
        for (auto& input : following_input)
            enqueue_ready_input(move(input));
    }
}

// Input through the compositor follows the last scroll result on that connection. For input
// sent directly, such as a locked pointer, the Hub names the preceding key itself.
void ConnectionFromClient::enqueue_input_after_key(u64 dispatch_id, Web::QueuedInputEvent input)
{
    if (dispatch_id >= m_next_keyboard_dispatch_id) {
        m_pending_key_events.ensure(dispatch_id).following_input.append(move(input));
        return;
    }
    enqueue_ready_input(move(input));
}

void ConnectionFromClient::enqueue_ready_input(Web::QueuedInputEvent input)
{
    if (auto* mouse = input.event.get_pointer<Web::MouseEvent>())
        enqueue_mouse_event(input.page_id, input.navigable_id, move(*mouse));
    else if (auto* pinch = input.event.get_pointer<Web::PinchEvent>())
        enqueue_pinch_event(input.page_id, input.navigable_id, move(*pinch));
    else
        enqueue_input_event(move(input));
}

void ConnectionFromClient::mouse_event(Web::PageId page_id, Optional<Web::HTML::CrossProcessId> navigable_id, Web::MouseEvent event, u64 after_keyboard_dispatch_id)
{
    enqueue_input_after_key(after_keyboard_dispatch_id, { page_id, move(event), {}, navigable_id });
}

void ConnectionFromClient::update_hover_in_hosted_root(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Optional<Web::CSSPixelPoint> position, Web::CSSPixelPoint screen_position, u32 buttons, u32 modifiers)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;
    auto* navigable = as_if<Web::HTML::LocalNavigable>(page->page().navigable_with_id(navigable_id).ptr());
    if (!navigable || !navigable->is_local_root() || navigable->is_top_level_traversable())
        return;
    navigable->event_handler().update_hover_from_embedder(position, screen_position, buttons, modifiers);
}

// The compositor numbers every wheel step, so the step number does not decide whether they may become one.
static bool wheel_steps_are_of_one_gesture(Optional<Web::WheelGestureMark> const& first, Optional<Web::WheelGestureMark> const& second)
{
    if (!first.has_value() || !second.has_value())
        return first.has_value() == second.has_value();
    return first->gesture_id == second->gesture_id
        && first->lasts_until_fingers_lift == second->lasts_until_fingers_lift
        && first->left_to_ui == second->left_to_ui;
}

void ConnectionFromClient::enqueue_mouse_event(Web::PageId page_id, Optional<Web::HTML::CrossProcessId> navigable_id, Web::MouseEvent event)
{
    auto page = m_page_host->page(page_id);
    if (!page.has_value()) {
        async_did_finish_handling_input_event(page_id, event.id, Web::EventResult::Dropped, {});
        return;
    }

    // OPTIMIZATION: Coalesce consecutive unprocessed mouse move and wheel events.
    auto event_to_coalesce = [&]() -> Web::MouseEvent const* {
        if (m_input_event_queue.is_empty())
            return nullptr;
        if (m_input_event_queue.tail().page_id != page_id || m_input_event_queue.tail().navigable_id != navigable_id)
            return nullptr;

        if (event.type != Web::MouseEvent::Type::MouseMove && event.type != Web::MouseEvent::Type::MouseWheel)
            return nullptr;

        if (auto const* mouse_event = m_input_event_queue.tail().event.get_pointer<Web::MouseEvent>()) {
            if (mouse_event->type != event.type)
                return nullptr;
            if (mouse_event->locked_pointer_movement.has_value() != event.locked_pointer_movement.has_value())
                return nullptr;
            auto* previous_pointer = mouse_event->pointer_data.ptr();
            auto* pointer = event.pointer_data.ptr();
            if (!!previous_pointer != !!pointer)
                return nullptr;
            if (pointer && (previous_pointer->pointer_id != pointer->pointer_id || previous_pointer->pointer_type != pointer->pointer_type))
                return nullptr;
            // Each step that zooms the browser needs the page's own answer, since the view zooms for every step the page
            // doesn't cancel.
            if (event.type == Web::MouseEvent::Type::MouseWheel
                && (Web::wheel_step_zooms_the_browser(event.modifiers, event.wheel_delta_precision)
                    || mouse_event->modifiers != event.modifiers
                    || mouse_event->async_scroll_performed_default_action != event.async_scroll_performed_default_action
                    || mouse_event->wheel_delta_precision != event.wheel_delta_precision
                    || mouse_event->scroll_gesture_phase != event.scroll_gesture_phase
                    || !wheel_steps_are_of_one_gesture(mouse_event->wheel_gesture_mark, event.wheel_gesture_mark)))
                return nullptr;
            return mouse_event;
        }

        return nullptr;
    };

    if (auto const* last_mouse_event = event_to_coalesce()) {
        event.wheel_delta_x += last_mouse_event->wheel_delta_x;
        event.wheel_delta_y += last_mouse_event->wheel_delta_y;
        event.wheel_tick_120ths_x += last_mouse_event->wheel_tick_120ths_x;
        event.wheel_tick_120ths_y += last_mouse_event->wheel_tick_120ths_y;
        if (event.locked_pointer_movement.has_value())
            event.locked_pointer_movement = *event.locked_pointer_movement + *last_mouse_event->locked_pointer_movement;

        auto coalesced_event_id = last_mouse_event->id;
        m_input_event_queue.tail().event = move(event);
        m_input_event_queue.tail().coalesced_event_ids.append(coalesced_event_id);

        page->page().client().request_frame();
        return;
    }

    enqueue_input_event({ page_id, move(event), {}, navigable_id });
}

void ConnectionFromClient::drag_event(Web::PageId page_id, Web::DragEvent event, u64 after_keyboard_dispatch_id)
{
    enqueue_input_after_key(after_keyboard_dispatch_id, { page_id, move(event), {}, {} });
}

void ConnectionFromClient::pinch_event(Web::PageId page_id, Optional<Web::HTML::CrossProcessId> navigable_id, Web::PinchEvent event, u64 after_keyboard_dispatch_id)
{
    enqueue_input_after_key(after_keyboard_dispatch_id, { page_id, move(event), {}, navigable_id });
}

void ConnectionFromClient::enqueue_pinch_event(Web::PageId page_id, Optional<Web::HTML::CrossProcessId> navigable_id, Web::PinchEvent event)
{
    auto page = m_page_host->page(page_id);
    if (!page.has_value()) {
        async_did_finish_handling_input_event(page_id, event.id, Web::EventResult::Dropped, {});
        return;
    }

    // OPTIMIZATION: Coalesce consecutive unprocessed pinch events. Pinch scale
    //               deltas are multiplicative, so preserve the combined scale change.
    //               Only coalesce events with the same focal point, as applying
    //               one combined zoom around a different point is not equivalent
    //               to applying each zoom in sequence. A frame another process hosts
    //               hands each pinch it lets through back for its own zoom, so the
    //               events to such a frame stay apart.
    if (!navigable_id.has_value() && !m_input_event_queue.is_empty() && m_input_event_queue.tail().page_id == page_id && !m_input_event_queue.tail().navigable_id.has_value()) {
        if (auto const* pinch_event = m_input_event_queue.tail().event.get_pointer<Web::PinchEvent>()) {
            if (pinch_event->position != event.position || pinch_event->modifiers != event.modifiers
                || pinch_event->async_zoom_performed_default_action != event.async_zoom_performed_default_action
                || pinch_event->wheel_event_was_dispatched != event.wheel_event_was_dispatched)
                return enqueue_input_event({ page_id, move(event), {}, navigable_id });

            event.scale_delta = (1.0 + pinch_event->scale_delta) * (1.0 + event.scale_delta) - 1.0;
            auto coalesced_event_id = pinch_event->id;
            m_input_event_queue.tail().event = move(event);
            m_input_event_queue.tail().coalesced_event_ids.append(coalesced_event_id);

            page->page().client().request_frame();
            return;
        }
    }

    enqueue_input_event({ page_id, move(event), {}, navigable_id });
}

static bool is_discrete_input_event(Web::InputEvent const& event)
{
    if (event.has<Web::KeyEvent>())
        return true;
    if (auto const* mouse_event = event.get_pointer<Web::MouseEvent>())
        return first_is_one_of(mouse_event->type, Web::MouseEvent::Type::MouseDown, Web::MouseEvent::Type::MouseUp);
    return false;
}

void ConnectionFromClient::enqueue_input_event(Web::QueuedInputEvent event)
{
    auto page_id = event.page_id;
    auto page = m_page_host->page(page_id);
    if (!page.has_value()) {
        async_did_finish_handling_input_event(page_id, Web::input_event_id(event.event), Web::EventResult::Dropped, {});
        return;
    }

    auto is_discrete = is_discrete_input_event(event.event);
    m_input_event_queue.enqueue(move(event));
    page->page().client().request_frame();
    if (is_discrete)
        Web::HTML::main_thread_event_loop().queue_task_to_process_input_events();
}

// Whether the destroyed document at the end of the path is reachable only because script holds objects of its realm, as
// of a removed iframe whose built-ins the page kept. That is when the first cell of the document's realm on the path is
// held for script: by a JS object, or by a callback that the platform keeps for script, such as an event listener,
// maybe through other cells of the JS runtime, such as the environment of a closure. Any other cell holding it keeps the
// document alive by itself.
// NB: Only the shortest path is looked at, so a document that a leak keeps alive too can be put down to script. Cells
//     of the Wasm runtime count as cells of the engine, as their heap blocks do not tell them apart.
static bool is_held_by_script(GC::Heap::RetainingPath const& path)
{
    auto& document = static_cast<Web::DOM::Document&>(*path.steps.last().cell);
    // NB: A window that another document reuses is that document's, as is its realm.
    auto window = document.window();
    if (window && &window->associated_document() != &document)
        window = nullptr;

    auto is_of_document_realm = [&](GC::Cell const& cell) {
        if (&cell == &document)
            return true;
        if (!window)
            return false;
        return &cell == window.ptr() || Web::Bindings::is_of_principal_realm_of_window(cell, *window);
    };

    auto entry = path.steps.find_first_index_if([&](auto const& step) { return is_of_document_realm(*step.cell); });
    VERIFY(entry.has_value());
    for (size_t i = *entry; i > 0; --i) {
        auto const& holder = *path.steps[i - 1].cell;
        // NB: As for documents, the class the heap block records tells a callback apart without a cast.
        if (holder.cell_kind() == GC::CellKind::Object || GC::class_name_of(holder) == "CallbackType"sv)
            return true;
        // NB: The heap block of a cell that is not a C++ object records the type its foreign implementation gave it.
        if (!GC::HeapBlockBase::from_cell(&holder)->foreign_type())
            return false;
        // NB: The wrapper of a platform object that is implemented in Rust holds the object as its host data.
        if (i >= 2 && Web::Bindings::is_wrapper_with_host_data(*path.steps[i - 2].cell, holder))
            return false;
    }
    return false;
}

namespace {

// Paths to destroyed documents, grouped by the root and the classes along them.
struct LeakedDocumentPaths {
    void add(GC::Heap::RetainingPath const& path)
    {
        StringBuilder builder;
        builder.append(GC::Heap::describe_root(path.root));
        for (size_t i = 0; i < path.steps.size(); ++i) {
            builder.append(i == 0 ? ": "sv : " -> "sv);
            builder.append(path.steps[i].class_name);
        }
        auto signature = builder.to_string_without_validation();
        auto& count = counts.ensure(signature, [&] -> size_t {
            order.append(signature);
            return 0;
        });
        ++count;
        ++documents;
    }

    JsonArray print_and_serialize()
    {
        quick_sort(order, [&](auto const& a, auto const& b) { return counts.get(a).value() > counts.get(b).value(); });
        JsonArray groups;
        for (auto const& signature : order) {
            auto count = counts.get(signature).value();
            dbgln("  {}x {}", count, signature);
            JsonObject group;
            group.set("count"sv, count);
            group.set("path"sv, signature);
            groups.must_append(move(group));
        }
        return groups;
    }

    size_t documents { 0 };
    HashMap<String, size_t> counts;
    Vector<String> order;
};

}

// Prints the shortest path from a root to each destroyed document that is still reachable, grouped by the classes along
// it. Whatever keeps such a document alive leaks it, unless script holds objects of its realm. Those are listed apart.
static void report_leaked_documents()
{
    static constexpr size_t max_documents = 1000;
    auto paths = GC::Heap::the().find_retaining_paths([](GC::Cell& cell) {
        // NB: Most cells are not C++ objects, so check the class their heap block records before casting.
        if (!GC::class_name_of(cell).is_one_of("Document"sv, "HTMLDocument"sv, "XMLDocument"sv))
            return false;
        return static_cast<Web::DOM::Document&>(cell).has_been_destroyed();
    },
        max_documents);

    LeakedDocumentPaths leaked;
    LeakedDocumentPaths held_by_script;
    for (auto const& path : paths) {
        if (is_held_by_script(path))
            held_by_script.add(path);
        else
            leaked.add(path);
    }

    auto or_more = paths.size() >= max_documents ? " (or more)"sv : ""sv;
    dbgln("Leaked documents: {} destroyed documents are reachable{}", leaked.documents, or_more);
    auto leaked_groups = leaked.print_and_serialize();
    if (held_by_script.documents > 0)
        dbgln("Held by script: {} destroyed documents are reachable through objects of their realms that script holds{}", held_by_script.documents, or_more);
    auto held_by_script_groups = held_by_script.print_and_serialize();

    if (auto* log = Core::StatsLog::the()) {
        JsonObject data;
        data.set("documents"sv, leaked.documents);
        // NB: The search stops at max_documents destroyed documents, held by script or not.
        data.set("truncated"sv, paths.size() >= max_documents);
        data.set("paths"sv, move(leaked_groups));
        data.set("documents_held_by_script"sv, held_by_script.documents);
        data.set("paths_held_by_script"sv, move(held_by_script_groups));
        log->event("leaked_documents"sv, move(data));
    }
}

void ConnectionFromClient::debug_request(Web::PageId page_id, ByteString request, ByteString argument)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    if (request == "dump-session-history") {
        Web::dump_tree(*page->page().local_traversable());
        return;
    }

    if (request == "dump-display-list") {
        if (auto doc = page->page().local_traversable()->active_document()) {
            auto display_list_dump = doc->dump_display_list({ .owners = true, .text = true, .fonts = true, .record_ids = true, .chunks = true, .jsonl = argument == "jsonl" });
            dbgln("{}", display_list_dump.to_utf8());
        }
        return;
    }

    if (request == "dump-dom-tree") {
        if (auto doc = page->page().local_traversable()->active_document())
            Web::dump_tree(*doc);
        return;
    }

    if (request == "dump-layout-tree") {
        if (auto doc = page->page().local_traversable()->active_document()) {
            page->page().local_traversable()->update_layout_of_hosted_inclusive_descendant_documents(Web::DOM::UpdateLayoutReason::Debugging);
            Web::Layout::ForcedReadScope read { *doc };
            if (auto* viewport = doc->layout_node(read))
                Web::dump_tree(*viewport);
        }
        return;
    }

    if (request == "dump-stacking-context-tree") {
        if (auto doc = page->page().local_traversable()->active_document()) {
            Web::Layout::ForcedReadScope read { *doc };
            if (doc->layout_node(read)) {
                VERIFY(doc->has_committed_viewport_box());
                StringBuilder builder;
                Web::Painting::dump_stacking_context_tree(read, builder, *doc);
                dbgln("{}", builder.string_view());
            }
        }
        return;
    }

    if (request == "dump-style-sheets") {
        if (auto doc = page->page().local_traversable()->active_document()) {
            dbgln("=== In document: ===");
            doc->style_scope().for_each_css_style_sheet([&](auto& sheet) {
                Web::dump_sheet(sheet);
            });

            doc->for_each_shadow_root([&](auto& shadow_root) {
                dbgln("=== In shadow root {}: ===", shadow_root.host()->debug_description());
                shadow_root.style_scope().for_each_css_and_adopted_style_sheet([&](auto& sheet) {
                    Web::dump_sheet(sheet);
                });
            });
        }
        return;
    }

    if (request == "dump-all-resolved-styles") {
        auto dump_style = [](String const& title, Web::CSS::ComputedValues const& style, RefPtr<Web::CSS::CustomPropertyData const> custom_property_data) {
            dbgln("+ {}", title);
            for (size_t i = to_underlying(Web::CSS::first_longhand_property_id); i <= to_underlying(Web::CSS::last_longhand_property_id); ++i) {
                auto property_id = static_cast<Web::CSS::PropertyID>(i);
                dbgln("|  {} = {}", Web::CSS::string_from_property_id(property_id), style.computed_style_value(property_id)->to_string(Web::CSS::SerializationMode::Normal));
            }
            if (custom_property_data) {
                custom_property_data->for_each_property([](Utf16FlyString const& name, Web::CSS::StyleProperty const& property) {
                    dbgln("|  {} = {}", name, property.value->to_string(Web::CSS::SerializationMode::Normal));
                });
            }
            dbgln("---");
        };

        if (auto doc = page->page().local_traversable()->active_document()) {
            GC::RootVector<Web::DOM::Node*> nodes_to_visit;
            nodes_to_visit.append(doc->document_element());
            for (size_t i = 0; i < nodes_to_visit.size(); ++i) {
                auto node = nodes_to_visit[i];
                for (auto& child : node->children_as_vector())
                    nodes_to_visit.append(child.ptr());
                if (auto* element = as_if<Web::DOM::Element>(node)) {
                    doc->update_style_for_element(Web::DOM::AbstractElement { *element });
                    if (auto styles = element->computed_style())
                        dump_style(MUST(String::formatted("Element {}", node->debug_description())), *styles, element->custom_property_data({}));

                    element->for_each_synthetic_pseudo_element([&](Web::CSS::PseudoElement pseudo_element_type, Web::DOM::PseudoElement const&) {
                        auto computed_values = element->computed_style(pseudo_element_type);
                        if (!computed_values)
                            return;

                        dump_style(MUST(String::formatted("PseudoElement {}::{}", node->debug_description(), Web::CSS::pseudo_element_name(pseudo_element_type))), *computed_values, element->custom_property_data(pseudo_element_type));
                    });
                }
            }
        }
        return;
    }

    if (request == "dump-all-css-errors") {
        Web::CSS::Parser::ErrorReporter::the().dump();
        return;
    }

    if (request == "report-leaked-documents") {
        // NOTE: We use deferred_invoke here so that as little as possible on the stack becomes a root.
        Core::deferred_invoke([] {
            report_leaked_documents();
        });
        return;
    }

    if (request == "collect-garbage") {
        // NOTE: We use deferred_invoke here to ensure that GC runs with as little on the stack as possible.
        Core::deferred_invoke([] {
            GC::Heap::the().collect_garbage(GC::Heap::CollectionType::CollectGarbage, true);
        });
        return;
    }

    if (request == "crash-current-page") {
        Core::deferred_invoke([] {
            VERIFY_NOT_REACHED();
        });
        return;
    }

    if (request == "set-force-dark") {
        // Force dark is the traversable's, which only the page displaying the tab has.
        if (!page->page().has_local_traversable())
            return;
        bool state = argument == "on";
        auto traversable = page->page().local_traversable();
        traversable->set_force_dark_enabled(state);
        // This request means the whole default force-dark state, thresholds included: only tests move them (through
        // internals), and one test's thresholds must not leak into the next test sharing the view.
        traversable->set_force_dark_thresholds(Web::HTML::default_force_dark_foreground_threshold, Web::HTML::default_force_dark_background_threshold);
        return;
    }

    // The debug overlays are drawn by the traversable, which only the page displaying the tab has; a page hosting a
    // child frame of the tab gets the same requests and has nothing to draw them on.
    if (request == "set-line-box-borders") {
        if (page->page().has_local_traversable())
            page->page().local_traversable()->set_should_show_line_box_borders(argument == "on");
        return;
    }

    if (request == "set-caret-hit-test-debug-overlay") {
        if (page->page().has_local_traversable())
            page->page().local_traversable()->set_should_show_caret_hit_test_debug_overlay(argument == "on");
        return;
    }

    if (request == "clear-cache") {
        Web::Fetch::Fetching::clear_http_memory_cache();
        WebWorker::post_to_worker_threads(Web::Fetch::Fetching::clear_http_memory_cache);
        Web::Bindings::clear_javascript_jit_hints();
        Web::CSS::StyleScope::release_kept_data();
        return;
    }

    if (request == "clear-user-style") {
        page->page().set_user_style({});
        return;
    }

    if (request == "spoof-user-agent") {
        Web::update_loader_config([&](auto& config) { config.user_agent = MUST(String::from_byte_string(argument)); });
        return;
    }

    if (request == "scripting") {
        page->page().set_is_scripting_enabled(argument == "on");
        page->page().invalidate_style_for_preference_change();
        return;
    }

    if (request == "block-pop-ups") {
        page->page().set_should_block_pop_ups(argument == "on");
        return;
    }

    if (request == "dump-local-storage") {
        if (auto document = page->page().local_traversable()->active_document()) {
            auto storage_or_error = document->window()->local_storage();
            if (storage_or_error.is_error())
                dbgln("Failed to retrieve local storage: {}", storage_or_error.release_error());
            else
                storage_or_error.release_value()->dump();
        }
        return;
    }

    if (request == "dump-session-storage") {
        if (auto document = page->page().local_traversable()->active_document()) {
            auto storage_or_error = document->window()->session_storage();
            if (storage_or_error.is_error())
                dbgln("Failed to retrieve session storage: {}", storage_or_error.release_error());
            else
                storage_or_error.release_value()->dump();
        }
        return;
    }

    if (request == "navigator-compatibility-mode") {
        Web::NavigatorCompatibilityMode compatibility_mode;
        if (argument == "chrome") {
            compatibility_mode = Web::NavigatorCompatibilityMode::Chrome;
        } else if (argument == "gecko") {
            compatibility_mode = Web::NavigatorCompatibilityMode::Gecko;
        } else if (argument == "webkit") {
            compatibility_mode = Web::NavigatorCompatibilityMode::WebKit;
        } else {
            dbgln("Unknown navigator compatibility mode '{}', defaulting to Chrome", argument);
            compatibility_mode = Web::NavigatorCompatibilityMode::Chrome;
        }

        Web::ResourceLoader::the().set_navigator_compatibility_mode(compatibility_mode);
        return;
    }
}

void ConnectionFromClient::get_source(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value()) {
        if (auto doc = page->page().local_traversable()->active_document()) {
            auto html = Web::highlight_source(doc->url(), doc->base_url(), doc->source().to_utf8(), Syntax::Language::HTML);
            async_did_get_highlighted_source(page_id, move(html));
        }
    }
}

void ConnectionFromClient::inspect_dom_tree(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value()) {
        if (auto doc = page->page().local_traversable()->active_document())
            async_did_inspect_dom_tree(page_id, doc->dump_dom_tree_as_json().to_utf8());
    }
}

void ConnectionFromClient::inspect_storage(Web::PageId page_id, Web::StorageAPI::StorageEndpointType storage_endpoint, u64 request_id)
{
    auto page = this->page(page_id);
    if (!page.has_value()) {
        async_did_inspect_storage(page_id, request_id, "[]"_string);
        return;
    }

    auto document = page->page().local_traversable()->active_document();
    if (!document || !document->window()) {
        async_did_inspect_storage(page_id, request_id, "[]"_string);
        return;
    }

    Web::WebIDL::ExceptionOr<GC::Ref<Web::HTML::Storage>> storage_or_error = [&]() -> Web::WebIDL::ExceptionOr<GC::Ref<Web::HTML::Storage>> {
        if (storage_endpoint == Web::StorageAPI::StorageEndpointType::LocalStorage)
            return document->window()->local_storage();
        VERIFY(storage_endpoint == Web::StorageAPI::StorageEndpointType::SessionStorage);
        return document->window()->session_storage();
    }();

    if (storage_or_error.is_error()) {
        async_did_inspect_storage(page_id, request_id, "[]"_string);
        return;
    }

    JsonArray storage_items;
    storage_or_error.value()->for_each_item([&](auto const& name, auto const& value) {
        JsonObject item;
        item.set("name"sv, name.to_utf8());
        item.set("value"sv, value.to_utf8());
        storage_items.must_append(move(item));
    });

    async_did_inspect_storage(page_id, request_id, storage_items.serialized());
}

Web::StorageAPI::StorageAreaConnection ConnectionFromClient::connect_to_storage_area(Web::PageId page_id, Web::StorageAPI::StorageEndpointType storage_endpoint, Web::HTML::EnvironmentId const& environment_id)
{
    auto response = send_sync_but_allow_failure<Messages::WebContentClient::ConnectToStorageArea>(page_id, storage_endpoint, environment_id);
    if (!response) {
        dbgln("WebContent client disconnected during ConnectToStorageArea. Exiting peacefully.");
        Core::Process::terminate_immediately(0);
    }
    return { response->area_id(), response->take_keys(), response->take_values(), response->usage() };
}

void ConnectionFromClient::disconnect_from_storage_area(Web::StorageAPI::StorageAreaId area_id)
{
    async_disconnect_from_storage_area(area_id);
}

void ConnectionFromClient::set_storage_item(Web::StorageAPI::StorageAreaId area_id, Utf16String const& key, Utf16String const& value, String const& document_url)
{
    async_set_storage_item(area_id, key, value, document_url);
}

void ConnectionFromClient::remove_storage_item(Web::StorageAPI::StorageAreaId area_id, Utf16String const& key, String const& document_url)
{
    async_remove_storage_item(area_id, key, document_url);
}

void ConnectionFromClient::clear_storage_area(Web::StorageAPI::StorageAreaId area_id, String const& document_url)
{
    async_clear_storage_area(area_id, document_url);
}

void ConnectionFromClient::storage_area_changed(Web::StorageAPI::StorageAreaId area_id, Optional<Utf16String> key, Optional<Utf16String> old_value, Optional<Utf16String> new_value, String url)
{
    Web::StorageAPI::storage_area_did_change(area_id, key, old_value, new_value, url);
}

void ConnectionFromClient::storage_area_write_acknowledged(Web::StorageAPI::StorageAreaId area_id)
{
    Web::StorageAPI::storage_area_did_acknowledge_write(area_id);
}

void ConnectionFromClient::storage_area_write_refused(Web::StorageAPI::StorageAreaId area_id, Vector<Utf16String> keys, Vector<Utf16String> values)
{
    Web::StorageAPI::storage_area_did_refuse_write(area_id, move(keys), move(values));
}

void ConnectionFromClient::storage_area_write_failed(Web::StorageAPI::StorageAreaId area_id)
{
    Web::StorageAPI::storage_area_did_fail_write(area_id);
}

void ConnectionFromClient::storage_area_reset(Web::StorageAPI::StorageAreaId area_id, Vector<Utf16String> keys, Vector<Utf16String> values)
{
    Web::StorageAPI::storage_area_did_reset(area_id, move(keys), move(values));
}

Optional<u64> ConnectionFromClient::connect_to_indexed_db(Web::PageId page_id, Web::HTML::EnvironmentId const& environment_id)
{
    auto response = send_sync_but_allow_failure<Messages::WebContentClient::ConnectToIndexedDb>(page_id, environment_id);
    if (!response) {
        dbgln("WebContent client disconnected during ConnectToIndexedDb. Exiting peacefully.");
        Core::Process::terminate_immediately(0);
    }
    return response->client_id();
}

void ConnectionFromClient::indexed_db_request(u64 client_id, ReadonlyBytes request)
{
    async_indexed_db_request(client_id, request);
}

void ConnectionFromClient::disconnect_from_indexed_db(u64 client_id)
{
    async_disconnect_from_indexed_db(client_id);
}

ByteBuffer ConnectionFromClient::inspect_indexed_db(u64 client_id, ReadonlyBytes inspection)
{
    auto response = send_sync_but_allow_failure<Messages::WebContentClient::IndexedDbInspect>(client_id, MUST(ByteBuffer::copy(inspection)));
    if (!response)
        return {};
    return response->take_result();
}

void ConnectionFromClient::indexed_db_events(u64 client_id, ByteBuffer events)
{
    Web::IndexedDB::indexed_db_did_receive_events(client_id, events);
}

void ConnectionFromClient::inspect_dom_node(Web::PageId page_id, WebView::DOMNodeProperties::Type property_type, Web::UniqueNodeID node_id, Optional<Web::CSS::PseudoElement> pseudo_element, JsonValue options_value)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    clear_inspected_dom_node(page_id);

    auto* node = Web::DOM::Node::from_unique_id(node_id);
    if (!node || !node->is_element()) {
        async_did_inspect_dom_node(page_id, { property_type, {} });
        return;
    }

    auto& element = as<Web::DOM::Element>(*node);
    node->document().set_inspected_node(node);

    Web::DOM::AbstractElement abstract_element { element, pseudo_element };
    node->document().update_style_for_element(abstract_element);

    auto computed_values = element.computed_style(pseudo_element);

    if (!computed_values) {
        async_did_inspect_dom_node(page_id, { property_type, {} });
        return;
    }

    Web::Layout::ForcedReadScope read { node->document() };
    node->document().update_layout(Web::DOM::UpdateLayoutReason::Debugging);

    // Nodes without layout (aka non-visible nodes) do not have box metrics, but DevTools can still ask for their style
    // rules and computed properties.
    if (property_type == WebView::DOMNodeProperties::Type::Layout && !node->layout_node(read)) {
        async_did_inspect_dom_node(page_id, { property_type, {} });
        return;
    }

    auto serialize_computed_style = [&]() {
        JsonObject serialized;

        for (auto i = to_underlying(Web::CSS::first_longhand_property_id); i <= to_underlying(Web::CSS::last_longhand_property_id); ++i) {
            auto property_id = static_cast<Web::CSS::PropertyID>(i);
            auto value = computed_values->computed_style_value(property_id);
            serialized.set(
                Web::CSS::string_from_property_id(property_id).to_utf16_string().to_utf8_but_should_be_ported_to_utf16(),
                value->to_string(Web::CSS::SerializationMode::Normal));
        }

        // FIXME: Custom properties are not included in ComputedValues, so add them manually.
        if (auto custom_property_data = element.custom_property_data(pseudo_element)) {
            custom_property_data->for_each_property([&](Utf16FlyString const& name, Web::CSS::StyleProperty const& value) {
                serialized.set(name.to_utf16_string().to_utf8_but_should_be_ported_to_utf16(), value.value->to_string(Web::CSS::SerializationMode::Normal));
            });
        }

        return serialized;
    };

    auto serialize_layout = [&](Web::Layout::Node const* layout_node) {
        if (!layout_node || !layout_node->is_box() || !Web::Painting::has_committed_box(*layout_node)) {
            return JsonObject {};
        }

        auto const box_model = Web::Painting::box_model(*layout_node);

        JsonObject serialized;

        serialized.set("width"sv, Web::Painting::content_width(*layout_node).to_double());
        serialized.set("height"sv, Web::Painting::content_height(*layout_node).to_double());

        serialized.set("padding-top"sv, box_model.padding.top.to_double());
        serialized.set("padding-right"sv, box_model.padding.right.to_double());
        serialized.set("padding-bottom"sv, box_model.padding.bottom.to_double());
        serialized.set("padding-left"sv, box_model.padding.left.to_double());

        serialized.set("margin-top"sv, box_model.margin.top.to_double());
        serialized.set("margin-right"sv, box_model.margin.right.to_double());
        serialized.set("margin-bottom"sv, box_model.margin.bottom.to_double());
        serialized.set("margin-left"sv, box_model.margin.left.to_double());

        serialized.set("border-top-width"sv, box_model.border.top.to_double());
        serialized.set("border-right-width"sv, box_model.border.right.to_double());
        serialized.set("border-bottom-width"sv, box_model.border.bottom.to_double());
        serialized.set("border-left-width"sv, box_model.border.left.to_double());

        auto serialize_property = [&](Web::CSS::PropertyID property_id) {
            return computed_values->computed_style_value(property_id)->to_string(Web::CSS::SerializationMode::Normal);
        };
        serialized.set("box-sizing"sv, serialize_property(Web::CSS::PropertyID::BoxSizing));
        serialized.set("display"sv, serialize_property(Web::CSS::PropertyID::Display));
        serialized.set("float"sv, serialize_property(Web::CSS::PropertyID::Float));
        serialized.set("line-height"sv, serialize_property(Web::CSS::PropertyID::LineHeight));
        serialized.set("position"sv, serialize_property(Web::CSS::PropertyID::Position));
        serialized.set("z-index"sv, serialize_property(Web::CSS::PropertyID::ZIndex));

        return serialized;
    };

    auto serialize_used_fonts = [&]() {
        JsonArray serialized;

        auto const& font_list = computed_values->font_list();
        for (size_t index = 0; auto const* font = font_list.font_at(index); ++index) {
            JsonObject font_object;
            font_object.set("name"sv, MUST(font->family().view().to_utf8()));
            font_object.set("size"sv, font->point_size());
            font_object.set("weight"sv, font->weight());
            serialized.must_append(move(font_object));
        }

        return serialized;
    };

    auto serialize_applied_style_rules = [&]() {
        JsonObject const empty_options;
        auto const& options = options_value.is_object() ? options_value.as_object() : empty_options;
        auto include_inherited = options.get_bool("inherited"sv).value_or(false);
        auto include_user_agent_styles = options.get_string("filter"sv).map([](auto const& filter) { return filter == "ua"sv; }).value_or(false);
        return node->document().style_computer().collect_devtools_applied_style_rules(read, abstract_element, include_inherited, include_user_agent_styles);
    };

    JsonValue serialized;

    switch (property_type) {
    case WebView::DOMNodeProperties::Type::AppliedStyleRules:
        serialized = serialize_applied_style_rules();
        break;
    case WebView::DOMNodeProperties::Type::ComputedStyle:
        serialized = serialize_computed_style();
        break;
    case WebView::DOMNodeProperties::Type::Layout:
        serialized = serialize_layout(element.layout_node(read));
        break;
    case WebView::DOMNodeProperties::Type::UsedFonts:
        serialized = serialize_used_fonts();
        break;
    }

    async_did_inspect_dom_node(page_id, { property_type, move(serialized) });
}

static Optional<JsonObject> flex_layout_for_node(Web::DOM::Node const& node)
{
    Web::Layout::ForcedReadScope read { node.document() };
    auto const* layout_node = node.layout_node(read);
    if (!layout_node || !Web::Painting::has_committed_box(*layout_node))
        return {};

    auto serialized_layout = Web::Painting::flex_layout_json(*layout_node, node.unique_id());
    if (!serialized_layout.has_value())
        return {};

    auto layout = MUST(JsonValue::from_string(*serialized_layout));
    VERIFY(layout.is_object());
    return move(layout.as_object());
}

static Optional<JsonObject> grid_layout_for_node(Web::DOM::Node const& node)
{
    Web::Layout::ForcedReadScope read { node.document() };
    auto const* layout_node = node.layout_node(read);
    if (!layout_node || !Web::Painting::has_committed_box(*layout_node))
        return {};

    auto serialized_layout = Web::Painting::grid_layout_json(*layout_node, node.unique_id());
    if (!serialized_layout.has_value())
        return {};

    auto layout = MUST(JsonValue::from_string(*serialized_layout));
    VERIFY(layout.is_object());
    return move(layout.as_object());
}

static void append_grid_layouts_for_node_and_frame_descendants(Web::DOM::Node& root_node, JsonArray& grid_layouts)
{
    root_node.for_each_in_inclusive_subtree([&](Web::DOM::Node& node) {
        if (auto grid_layout = grid_layout_for_node(node); grid_layout.has_value())
            grid_layouts.must_append(grid_layout.release_value());

        auto* navigable_container = as_if<Web::HTML::NavigableContainer>(node);
        if (!navigable_container)
            return Web::TraversalDecision::Continue;

        auto content_navigable = navigable_container->content_navigable();
        if (!content_navigable)
            return Web::TraversalDecision::Continue;

        // A cross-site frame's document lives in another process, so its grids can't be inspected from here.
        auto* local_content_navigable = as_if<Web::HTML::LocalNavigable>(*content_navigable);
        if (!local_content_navigable)
            return Web::TraversalDecision::Continue;

        auto content_document = local_content_navigable->active_document();
        if (!content_document)
            return Web::TraversalDecision::Continue;

        if (!content_document->origin().is_same_origin_domain(navigable_container->document().origin()))
            return Web::TraversalDecision::Continue;

        content_document->update_layout(Web::DOM::UpdateLayoutReason::Debugging);
        append_grid_layouts_for_node_and_frame_descendants(*content_document, grid_layouts);
        return Web::TraversalDecision::Continue;
    });
}

void ConnectionFromClient::inspect_grid_layouts(Web::PageId page_id, Web::UniqueNodeID root_node_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    auto* root_node = Web::DOM::Node::from_unique_id(root_node_id);
    if (!root_node) {
        async_did_inspect_grid_layouts(page_id, "[]"_string);
        return;
    }

    root_node->document().update_layout(Web::DOM::UpdateLayoutReason::Debugging);

    JsonArray grid_layouts;
    append_grid_layouts_for_node_and_frame_descendants(*root_node, grid_layouts);

    async_did_inspect_grid_layouts(page_id, grid_layouts.serialized());
}

void ConnectionFromClient::inspect_current_grid(Web::PageId page_id, Web::UniqueNodeID node_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    auto* node = Web::DOM::Node::from_unique_id(node_id);
    if (!node) {
        async_did_inspect_current_grid(page_id, "null"_string);
        return;
    }

    node->document().update_layout(Web::DOM::UpdateLayoutReason::Debugging);

    for (auto const* current = node; current; current = current->parent_or_shadow_host_node()) {
        if (auto grid_layout = grid_layout_for_node(*current); grid_layout.has_value()) {
            async_did_inspect_current_grid(page_id, grid_layout->serialized());
            return;
        }
    }

    async_did_inspect_current_grid(page_id, "null"_string);
}

void ConnectionFromClient::inspect_current_flexbox(Web::PageId page_id, Web::UniqueNodeID node_id, bool only_look_at_parents)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    auto* node = Web::DOM::Node::from_unique_id(node_id);
    if (!node) {
        async_did_inspect_current_flexbox(page_id, "null"_string);
        return;
    }

    node->document().update_layout(Web::DOM::UpdateLayoutReason::Debugging);

    for (auto const* current = only_look_at_parents ? node->parent_or_shadow_host_node() : node; current; current = current->parent_or_shadow_host_node()) {
        if (auto flex_layout = flex_layout_for_node(*current); flex_layout.has_value()) {
            async_did_inspect_current_flexbox(page_id, flex_layout->serialized());
            return;
        }
    }

    async_did_inspect_current_flexbox(page_id, "null"_string);
}

void ConnectionFromClient::inspect_indexed_database_storage(Web::PageId page_id, u64 request_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    auto document = page->page().local_traversable()->active_document();
    if (!document) {
        async_did_inspect_indexed_database(page_id, request_id, "{}"_string);
        return;
    }

    async_did_inspect_indexed_database(page_id, request_id, DevToolsIndexedDB::serialize_storage(*document).serialized());
}

void ConnectionFromClient::inspect_indexed_database_objects(Web::PageId page_id, u64 request_id, String host, JsonValue names, JsonValue options)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    auto document = page->page().local_traversable()->active_document();
    if (!document) {
        async_did_inspect_indexed_database(page_id, request_id, "{}"_string);
        return;
    }

    async_did_inspect_indexed_database(page_id, request_id, DevToolsIndexedDB::serialize_objects(*document, host, names, options).serialized());
}

static void send_indexed_database_operation_result(ConnectionFromClient& connection, Web::PageId page_id, u64 request_id, ErrorOr<JsonObject> result)
{
    if (result.is_error()) {
        JsonObject error;
        error.set("error"sv, result.error().string_literal());
        connection.async_did_inspect_indexed_database(page_id, request_id, error.serialized());
        return;
    }

    connection.async_did_inspect_indexed_database(page_id, request_id, result.release_value().serialized());
}

void ConnectionFromClient::delete_indexed_database(Web::PageId page_id, u64 request_id, String host, String name)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    auto document = page->page().local_traversable()->active_document();
    if (!document) {
        async_did_inspect_indexed_database(page_id, request_id, "{}"_string);
        return;
    }

    send_indexed_database_operation_result(*this, page_id, request_id, DevToolsIndexedDB::delete_database(*document, host, name));
}

void ConnectionFromClient::clear_indexed_database_object_store(Web::PageId page_id, u64 request_id, String host, String name)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    auto document = page->page().local_traversable()->active_document();
    if (!document) {
        async_did_inspect_indexed_database(page_id, request_id, "{}"_string);
        return;
    }

    send_indexed_database_operation_result(*this, page_id, request_id, DevToolsIndexedDB::clear_object_store(*document, host, name));
}

void ConnectionFromClient::delete_indexed_database_record(Web::PageId page_id, u64 request_id, String host, String name)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    auto document = page->page().local_traversable()->active_document();
    if (!document) {
        async_did_inspect_indexed_database(page_id, request_id, "{}"_string);
        return;
    }

    send_indexed_database_operation_result(*this, page_id, request_id, DevToolsIndexedDB::delete_record(*document, host, name));
}

void ConnectionFromClient::clear_inspected_dom_node(Web::PageId page_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    for (auto& navigable : Web::HTML::all_local_navigables()) {
        if (navigable.active_document() != nullptr) {
            navigable.active_document()->set_inspected_node(nullptr);
        }
    }
}

void ConnectionFromClient::highlight_dom_node(Web::PageId page_id, Web::UniqueNodeID node_id, Optional<Web::CSS::PseudoElement> pseudo_element)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    for (auto& navigable : Web::HTML::all_local_navigables()) {
        if (navigable.active_document() != nullptr) {
            navigable.active_document()->set_highlighted_node(nullptr, {});
        }
    }

    auto* node = Web::DOM::Node::from_unique_id(node_id);
    if (!node || !node->is_connected())
        return;

    auto& document = node->document();
    auto navigable = document.navigable();
    if (!navigable || navigable->active_document() != GC::Ref { document })
        return;

    Web::Layout::ForcedReadScope read { document };
    document.update_layout(Web::DOM::UpdateLayoutReason::Debugging);
    if (!node->layout_node(read))
        return;

    document.set_highlighted_node(node, pseudo_element);
}

static Web::Painting::FlexboxInspectorOverlayOptions flexbox_inspector_overlay_options_from_json(JsonValue const& options)
{
    Web::Painting::FlexboxInspectorOverlayOptions result;

    if (options.is_object()) {
        auto const& object = options.as_object();
        if (auto color = object.get_string("color"sv); color.has_value()) {
            if (auto parsed_color = Gfx::Color::from_string(*color); parsed_color.has_value())
                result.color = *parsed_color;
        }
    }

    return result;
}

static Web::Painting::GridInspectorOverlayOptions grid_inspector_overlay_options_from_json(JsonValue const& options)
{
    Web::Painting::GridInspectorOverlayOptions result;

    if (options.is_object()) {
        auto const& object = options.as_object();
        if (auto color = object.get_string("color"sv); color.has_value()) {
            if (auto parsed_color = Gfx::Color::from_string(*color); parsed_color.has_value())
                result.color = *parsed_color;
        }

        result.show_area_names = object.get_bool("showGridAreasOverlay"sv).value_or(result.show_area_names);
        result.show_line_numbers = object.get_bool("showGridLineNumbers"sv).value_or(result.show_line_numbers);
        result.show_infinite_lines = object.get_bool("showInfiniteLines"sv).value_or(result.show_infinite_lines);
        result.show_track_sizes = object.get_bool("showGridTrackSizes"sv)
                                      .value_or(object.get_bool("showGridTrackSizeLabels"sv)
                                              .value_or(object.get_bool("showTrackSizes"sv)
                                                      .value_or(result.show_track_sizes)));
    }

    return result;
}

void ConnectionFromClient::highlight_flexbox(Web::PageId page_id, Web::UniqueNodeID node_id, JsonValue options)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    auto* node = Web::DOM::Node::from_unique_id(node_id);
    if (!node)
        return;

    auto& document = node->document();
    Web::Layout::ForcedReadScope read { document };
    document.update_layout(Web::DOM::UpdateLayoutReason::Debugging);
    if (!node->layout_node(read))
        return;

    document.set_flexbox_highlighted_node(node, flexbox_inspector_overlay_options_from_json(options));
}

void ConnectionFromClient::clear_flexbox_highlight(Web::PageId page_id, Web::UniqueNodeID node_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    if (node_id != 0) {
        auto* node = Web::DOM::Node::from_unique_id(node_id);
        if (node)
            node->document().clear_flexbox_highlighted_node(node);
        return;
    }

    for (auto& navigable : Web::HTML::all_local_navigables()) {
        if (navigable.active_document())
            navigable.active_document()->clear_flexbox_highlighted_node(nullptr);
    }
}

void ConnectionFromClient::highlight_grid(Web::PageId page_id, Web::UniqueNodeID node_id, JsonValue options)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    auto* node = Web::DOM::Node::from_unique_id(node_id);
    if (!node)
        return;

    auto& document = node->document();
    Web::Layout::ForcedReadScope read { document };
    document.update_layout(Web::DOM::UpdateLayoutReason::Debugging);
    if (!node->layout_node(read))
        return;

    document.set_grid_highlighted_node(node, grid_inspector_overlay_options_from_json(options));
}

void ConnectionFromClient::clear_grid_highlight(Web::PageId page_id, Web::UniqueNodeID node_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    if (node_id != 0) {
        auto* node = Web::DOM::Node::from_unique_id(node_id);
        if (node)
            node->document().clear_grid_highlighted_node(node);
        return;
    }

    for (auto& navigable : Web::HTML::all_local_navigables()) {
        if (navigable.active_document())
            navigable.active_document()->clear_grid_highlighted_node(nullptr);
    }
}

void ConnectionFromClient::inspect_accessibility_tree(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value() && page->page().has_local_traversable()) {
        if (auto doc = page->page().local_traversable()->active_document())
            async_did_inspect_accessibility_tree(page_id, doc->dump_accessibility_tree_as_json().to_utf8());
    }
}

void ConnectionFromClient::request_accessibility_tree(Web::PageId page_id)
{
    // Only an assistive technology asks for the tree (the UIs ask on its behalf once one uses the platform
    // accessibility API), so from here on, focus changes and DOM changes reach it as well: see Document::
    // set_active_element() and the mutation_side_effects hook of LibWeb/DOM/Node.cpp. Users without an assistive
    // technology never reach this path, so they pay for neither.
    if (auto page = this->page(page_id); page.has_value()) {
        page->page().set_accessibility_interested(true);
        page->publish_accessibility_tree(true);
    }
}

void ConnectionFromClient::perform_accessibility_action(Web::PageId page_id, i64 node_id, String action, WebView::AccessibilityActionValue value)
{
    if (auto page = this->page(page_id); page.has_value()) {
        auto* node = Web::DOM::Node::from_unique_id(Web::UniqueNodeID(node_id));
        if (!node)
            return;

        // We need an (ancestor) element — not a text node or any other kind of non-element node.
        bool walked_up_from_text = false;
        if (!node->is_element()) {
            node = node->parent_element().ptr();
            if (!node)
                return;
            walked_up_from_text = true;
        }

        auto& element = static_cast<Web::DOM::Element&>(*node);

        // Browse-mode navigation shows a focus ring on an element without moving DOM focus. Scroll it into view, and
        // mark it as the page's AT focus target — which is painted as a browser overlay (see outline_data_for_paint).
        // Keyboard activation and form state stay wherever the user last explicitly focused.
        auto show_accessibility_focus_ring = [&element]() {
            Web::DOM::scroll_element_into_view(element, Web::Bindings::ScrollBehavior::Auto, Web::Bindings::ScrollLogicalPosition::Nearest, Web::Bindings::ScrollLogicalPosition::Nearest);
            element.document().set_accessibility_focus_target(&element);
        };

        if (action == "set_value"sv) {
            auto* input = as_if<Web::HTML::HTMLInputElement>(element);
            auto* number = value.get_pointer<double>();
            if (!input || walked_up_from_text || !number || &input->document().page() != &page->page() || !input->document().is_fully_active())
                return;
            input->set_slider_value_from_user(*number, Web::HTML::HTMLInputElement::CommitChange::Yes);
        } else if (action == "set_text_selection"sv || action == "set_text"sv || action == "replace_selected_text"sv) {
            auto* control = as_if<Web::HTML::FormAssociatedTextControlElement>(element);
            if (walked_up_from_text || !control)
                return;
            auto* range = value.get_pointer<WebView::AccessibilityTextRange>();
            auto* text = value.get_pointer<Utf16String>();
            if (action == "set_text_selection"sv ? !range : !text)
                return;

            auto can_perform_action = [&] {
                return range ? control->can_select_accessible_text(page->page()) : control->can_edit_accessible_text(page->page());
            };
            if (!can_perform_action())
                return;

            element.document().set_accessibility_focus_target(nullptr);
            element.document().run_focusing_steps(element, Web::HTML::FocusTrigger::Key);
            if (!element.is_focused() || !can_perform_action())
                return;

            if (range) {
                if (range->start > range->end || range->end > control->relevant_value().length_in_code_units())
                    return;
                control->set_the_selection_range(range->start, range->end, Web::HTML::SelectionDirection::None, Web::HTML::SelectionSource::UI);
            } else if (auto* navigable = as_if<Web::HTML::LocalNavigable>(element.document().navigable().ptr())) {
                if (action == "set_text"sv) {
                    auto start = control->selection_start();
                    auto end = control->selection_end();
                    auto direction = control->selection_direction_state();
                    auto original_value = control->relevant_value();
                    auto length = original_value.length_in_code_units();
                    control->set_the_selection_range(0, length);
                    (void)navigable->event_handler().insert_replacement_text(*text);
                    if (control->relevant_value() == original_value
                        && control->selection_start() == 0 && control->selection_end() == length
                        && control->selection_direction_state() == Web::HTML::SelectionDirection::None)
                        control->set_the_selection_range(start, end, direction);
                } else {
                    (void)navigable->event_handler().insert_replacement_text(*text);
                }
            }
            update_input_method_state(page_id);
        } else if (action == "press"sv || action == "click"sv) {
            if (auto* html_element = as_if<Web::HTML::HTMLElement>(element))
                html_element->click();
        } else if (action == "focus"sv) {
            // This early return on walked_up_from_text prevents VoiceOver from incorrectly identifying elements with
            // focused text nodes as "selectable groups", and then unexpectedly interrupting its reading to announce
            // them as such, and then stopping while it waits for user action.
            if (walked_up_from_text)
                return;
            if (element.is_focusable()) {
                // A focusable element takes real DOM focus (FocusTrigger::Key so :focus-visible matches and the ring
                // is drawn, same as tabbing). Drop any browse-mode accessibility focus ring so it does not linger.
                element.document().set_accessibility_focus_target(nullptr);
                element.document().run_focusing_steps(element, Web::HTML::FocusTrigger::Key);
            } else {
                // A non-focusable element (heading, paragraph, etc.) cannot take DOM focus. Show the accessibility
                // focus ring instead of forcing focusability by writing a tabindex attribute, which was a permanent,
                // web-observable mutation of the page.
                show_accessibility_focus_ring();
            }
        } else if (action == "scroll_into_view"sv) {
            show_accessibility_focus_ring();
        }

        // Push a fresh tree after the action — what it moved (the focus, a scroll position) isn't a DOM mutation, so no
        // other path would push it.
        page->schedule_accessibility_tree_update(PageClient::AccessibilityUpdateDelay::Minimum);
    }
}

void ConnectionFromClient::get_node_id_at_position(Web::PageId page_id, u64 request_id, Web::DevicePixelPoint position)
{
    auto page = this->page(page_id);
    if (!page.has_value()) {
        async_did_get_node_id_at_position(page_id, request_id, 0);
        return;
    }

    async_did_get_node_id_at_position(page_id, request_id, page->page().node_id_at_position(position));
}

void ConnectionFromClient::list_style_sheets(Web::PageId page_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    async_did_list_style_sheets(page_id, page->list_style_sheets());
}

void ConnectionFromClient::request_style_sheet_source(Web::PageId page_id, Web::CSS::StyleSheetIdentifier identifier)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    if (auto document = page->page().local_traversable()->active_document()) {
        if (auto stylesheet = document->get_style_sheet_source(identifier); stylesheet.has_value())
            async_did_get_style_sheet_source(page_id, identifier, document->base_url(), stylesheet.value());
    }
}

void ConnectionFromClient::list_devtools_sources(Web::PageId page_id, u64 request_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    async_did_list_devtools_sources(page_id, request_id, page->list_devtools_sources());
}

void ConnectionFromClient::request_devtools_source(Web::PageId page_id, Web::HTML::ScriptRegistry::Identifier source_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    async_did_get_devtools_source(page_id, source_id, page->devtools_source_content(source_id));
}

void ConnectionFromClient::attach_debugger(Web::PageId page_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    if (!m_devtools_debugger)
        m_devtools_debugger = make<DevToolsDebugger>(*this);
    m_devtools_debugger->attach(*page);
}

void ConnectionFromClient::configure_debugger(Web::PageId page_id, WebView::DebuggerConfiguration configuration)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    if (!m_devtools_debugger)
        m_devtools_debugger = make<DevToolsDebugger>(*this);
    m_devtools_debugger->configure(*page, configuration);
}

void ConnectionFromClient::detach_debugger(Web::PageId page_id)
{
    auto page = this->page(page_id);
    if (!page.has_value() || !m_devtools_debugger)
        return;
    m_devtools_debugger->detach(*page);
}

void ConnectionFromClient::interrupt_debugger(Web::PageId page_id)
{
    auto page = this->page(page_id);
    if (!page.has_value() || !m_devtools_debugger)
        return;
    m_devtools_debugger->interrupt(*page);
}

void ConnectionFromClient::resume_debugger(Web::PageId page_id, WebView::DebuggerResumeMode mode)
{
    auto page = this->page(page_id);
    if (!page.has_value() || !m_devtools_debugger)
        return;
    m_devtools_debugger->resume(*page, mode);
}

void ConnectionFromClient::update_debugger_blackboxing(Web::PageId page_id, Utf16String url, Vector<WebView::DebuggerBlackboxRange> ranges, WebView::DebuggerBlackboxingOperation operation)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    if (!m_devtools_debugger)
        m_devtools_debugger = make<DevToolsDebugger>(*this);
    m_devtools_debugger->update_blackboxing(*page, move(url), move(ranges), operation);
}

static Optional<String> debugger_breakpoint_operation_error(ErrorOr<void> result)
{
    if (!result.is_error())
        return {};
    return String::from_utf8_without_validation(result.error().string_literal().bytes());
}

void ConnectionFromClient::set_debugger_breakpoint(Web::PageId page_id, u64 request_id, WebView::DebuggerBreakpointLocation location, WebView::DebuggerBreakpointOptions options)
{
    auto page = this->page(page_id);
    if (!page.has_value()) {
        async_did_complete_debugger_breakpoint_operation(page_id, request_id, "Unable to locate page"_string);
        return;
    }

    if (!m_devtools_debugger)
        m_devtools_debugger = make<DevToolsDebugger>(*this);
    async_did_complete_debugger_breakpoint_operation(page_id, request_id, debugger_breakpoint_operation_error(m_devtools_debugger->set_breakpoint(*page, move(location), move(options))));
}

void ConnectionFromClient::remove_debugger_breakpoint(Web::PageId page_id, u64 request_id, WebView::DebuggerBreakpointLocation location)
{
    auto page = this->page(page_id);
    if (!page.has_value() || !m_devtools_debugger) {
        async_did_complete_debugger_breakpoint_operation(page_id, request_id, {});
        return;
    }

    async_did_complete_debugger_breakpoint_operation(page_id, request_id, debugger_breakpoint_operation_error(m_devtools_debugger->remove_breakpoint(*page, location)));
}

void ConnectionFromClient::get_debugger_source_positions(Web::PageId page_id, u64 request_id, Web::HTML::ScriptRegistry::Identifier source_id)
{
    auto page = this->page(page_id);
    if (!page.has_value()) {
        async_did_get_debugger_source_positions(page_id, request_id, {});
        return;
    }
    async_did_get_debugger_source_positions(page_id, request_id, page->devtools_source_breakpoint_positions(source_id));
}

void ConnectionFromClient::get_debugger_environments(Web::PageId page_id, u64 request_id, u64 frame_id)
{
    auto page = this->page(page_id);
    if (!page.has_value()) {
        async_did_get_debugger_environments(page_id, request_id, "Unable to locate page"_string, {});
        return;
    }
    if (!m_devtools_debugger) {
        async_did_get_debugger_environments(page_id, request_id, "No debugger client is attached"_string, {});
        return;
    }
    async_did_get_debugger_environments(page_id, request_id, {}, m_devtools_debugger->environments_for_frame(*page, frame_id));
}

void ConnectionFromClient::evaluate_javascript_in_debugger_frame(Web::PageId page_id, u64 request_id, u64 frame_id, Utf16String source_text)
{
    auto page = this->page(page_id);
    if (!page.has_value()) {
        async_did_evaluate_javascript_in_debugger_frame(page_id, request_id, "Unable to locate page"_string, {});
        return;
    }
    if (!m_devtools_debugger) {
        async_did_evaluate_javascript_in_debugger_frame(page_id, request_id, "No debugger client is attached"_string, {});
        return;
    }

    auto result = m_devtools_debugger->evaluate_in_frame(*page, frame_id, source_text);
    if (result.is_error()) {
        async_did_evaluate_javascript_in_debugger_frame(page_id, request_id, MUST(String::from_utf8(result.release_error().string_literal())), {});
        return;
    }
    async_did_evaluate_javascript_in_debugger_frame(page_id, request_id, {}, result.release_value());
}

void ConnectionFromClient::get_debugger_object_properties(Web::PageId page_id, u64 request_id, u64 object_id, WebView::DebuggerObjectScope scope)
{
    auto page = this->page(page_id);
    if (!page.has_value()) {
        async_did_get_debugger_object_properties(page_id, request_id, "Unable to locate page"_string, {});
        return;
    }
    if (scope == WebView::DebuggerObjectScope::Pause && !m_devtools_debugger) {
        async_did_get_debugger_object_properties(page_id, request_id, "No debugger client is attached"_string, {});
        return;
    }

    auto properties = scope == WebView::DebuggerObjectScope::Console
        ? page->console_object_properties(object_id)
        : m_devtools_debugger->properties_for_object(*page, object_id);
    if (properties.is_error()) {
        async_did_get_debugger_object_properties(page_id, request_id, MUST(String::from_utf8(properties.release_error().string_literal())), {});
        return;
    }
    async_did_get_debugger_object_properties(page_id, request_id, {}, properties.release_value());
}

void ConnectionFromClient::resolve_dom_node_url(Web::PageId page_id, u64 request_id, Optional<Web::UniqueNodeID> node_id, String url)
{
    auto page = this->page(page_id);
    if (!page.has_value()) {
        async_did_resolve_dom_node_url(page_id, request_id, move(url));
        return;
    }

    auto* document = [&]() -> Web::DOM::Document* {
        if (node_id.has_value()) {
            if (auto* node = Web::DOM::Node::from_unique_id(*node_id))
                return &node->document();
            return nullptr;
        }

        return page->page().local_traversable()->active_document().ptr();
    }();

    auto resolved_url = document
        ? document->encoding_parse_url(Utf16String::from_utf8(url))
              .map([](auto const& parsed_url) {
                  return parsed_url.serialize();
              })
              .value_or(url)
        : url;

    async_did_resolve_dom_node_url(page_id, request_id, move(resolved_url));
}

void ConnectionFromClient::set_listen_for_dom_mutations(Web::PageId page_id, bool listen_for_dom_mutations)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    page->page().set_listen_for_dom_mutations(listen_for_dom_mutations);
    if (!listen_for_dom_mutations)
        page->clear_pending_dom_mutations();
}

void ConnectionFromClient::set_has_devtools_client(Web::PageId page_id, bool has_devtools_client)
{
    if (auto page = this->page(page_id); page.has_value())
        page->set_has_devtools_client(has_devtools_client);
}

// The Hub holds the session history, but only learns where the user is in a document once they leave it. Each navigable
// of the page saves what it would save then, and the Hub hears when all of them have.
void ConnectionFromClient::save_session_history_entry_states(Web::PageId page_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;
    for (auto const& navigable : page->page().hosted_navigables()) {
        navigable->save_persisted_state_to_active_session_history_entry();
        auto entry = navigable->active_session_history_entry();
        if (!entry)
            continue;
        if (auto persisted_state = Web::HTML::create_session_history_entry_persisted_state(*entry); persisted_state.has_value())
            async_did_save_session_history_entry_state(page_id, navigable->id(), persisted_state.release_value());
    }
    async_did_save_session_history_entry_states(page_id);
}

void ConnectionFromClient::start_sending_console_output(Web::PageId page_id, bool messages, bool errors)
{
    if (auto page = this->page(page_id); page.has_value())
        page->start_sending_console_output(messages, errors);
}

void ConnectionFromClient::log_console_warning(Web::PageId page_id, Web::HTML::CrossProcessId document_id, String message)
{
    auto page = this->page(page_id);
    if (!page.has_value() || !page->page().has_local_traversable())
        return;
    auto document = page->page().local_traversable()->active_document();
    if (document && document->id() == document_id)
        Web::HTML::log_console_warning(*document, move(message));
}

void ConnectionFromClient::get_dom_node_inner_html(Web::PageId page_id, Web::UniqueNodeID node_id)
{
    auto* dom_node = Web::DOM::Node::from_unique_id(node_id);
    if (!dom_node)
        return;

    Utf16String html;

    if (dom_node->is_element()) {
        auto const& element = static_cast<Web::DOM::Element const&>(*dom_node);
        html = element.inner_html().release_value();
    } else if (dom_node->is_text() || dom_node->is_comment()) {
        auto const& character_data = static_cast<Web::DOM::CharacterData const&>(*dom_node);
        html = character_data.data();
    } else {
        return;
    }

    async_did_get_dom_node_html(page_id, html.to_utf8_but_should_be_ported_to_utf16());
}

void ConnectionFromClient::get_dom_node_outer_html(Web::PageId page_id, Web::UniqueNodeID node_id)
{
    auto* dom_node = Web::DOM::Node::from_unique_id(node_id);
    if (!dom_node)
        return;

    Utf16String html;

    if (dom_node->is_element()) {
        auto const& element = static_cast<Web::DOM::Element const&>(*dom_node);
        html = element.outer_html().release_value();
    } else if (dom_node->is_text() || dom_node->is_comment()) {
        auto const& character_data = static_cast<Web::DOM::CharacterData const&>(*dom_node);
        html = character_data.data();
    } else {
        return;
    }

    async_did_get_dom_node_html(page_id, html.to_utf8_but_should_be_ported_to_utf16());
}

void ConnectionFromClient::set_dom_node_outer_html(Web::PageId page_id, Web::UniqueNodeID node_id, String html)
{
    auto* dom_node = Web::DOM::Node::from_unique_id(node_id);
    if (!dom_node) {
        async_did_finish_editing_dom_node(page_id, {});
        return;
    }

    if (dom_node->is_element()) {
        auto& element = static_cast<Web::DOM::Element&>(*dom_node);
        auto completed_normally = element.set_outer_html(Utf16String::from_utf8(html));
        VERIFY(completed_normally);
    } else if (dom_node->is_text() || dom_node->is_comment()) {
        auto& character_data = static_cast<Web::DOM::CharacterData&>(*dom_node);
        character_data.set_data(Utf16String::from_utf8(html));
    } else {
        async_did_finish_editing_dom_node(page_id, {});
        return;
    }

    async_did_finish_editing_dom_node(page_id, node_id);
}

void ConnectionFromClient::set_dom_node_text(Web::PageId page_id, Web::UniqueNodeID node_id, String text)
{
    auto* dom_node = Web::DOM::Node::from_unique_id(node_id);
    if (!dom_node || (!dom_node->is_text() && !dom_node->is_comment())) {
        async_did_finish_editing_dom_node(page_id, {});
        return;
    }

    auto& character_data = static_cast<Web::DOM::CharacterData&>(*dom_node);
    character_data.set_data(Utf16String::from_utf8(text));

    async_did_finish_editing_dom_node(page_id, character_data.unique_id());
}

void ConnectionFromClient::set_dom_node_tag(Web::PageId page_id, Web::UniqueNodeID node_id, Utf16FlyString name)
{
    auto* dom_node = Web::DOM::Node::from_unique_id(node_id);
    if (!dom_node || !dom_node->is_element() || !dom_node->parent()) {
        async_did_finish_editing_dom_node(page_id, {});
        return;
    }

    auto& element = static_cast<Web::DOM::Element&>(*dom_node);
    auto new_element = Web::DOM::create_element(element.document(), move(name), element.namespace_uri(), element.prefix(), element.is_value()).release_value_but_fixme_should_propagate_errors();

    element.for_each_attribute([&](Web::DOM::Attr const& attribute) {
        new_element->set_attribute_value(attribute.local_name(), attribute.value(), attribute.prefix(), attribute.namespace_uri());
    });

    while (auto* child_node = element.first_child()) {
        MUST(element.remove_child(*child_node));
        MUST(new_element->append_child(*child_node));
    }

    element.parent()->replace_child(*new_element, element).release_value_but_fixme_should_propagate_errors();
    async_did_finish_editing_dom_node(page_id, new_element->unique_id());
}

void ConnectionFromClient::add_dom_node_attributes(Web::PageId page_id, Web::UniqueNodeID node_id, Vector<WebView::Attribute> attributes)
{
    auto* dom_node = Web::DOM::Node::from_unique_id(node_id);
    if (!dom_node || !dom_node->is_element()) {
        async_did_finish_editing_dom_node(page_id, {});
        return;
    }

    auto& element = static_cast<Web::DOM::Element&>(*dom_node);

    for (auto const& attribute : attributes) {
        // NOTE: We ignore invalid attributes for now, but we may want to send feedback to the user that this failed.
        element.set_attribute_value(attribute.name, attribute.value);
    }

    async_did_finish_editing_dom_node(page_id, element.unique_id());
}

void ConnectionFromClient::replace_dom_node_attribute(Web::PageId page_id, Web::UniqueNodeID node_id, Utf16FlyString name, Vector<WebView::Attribute> replacement_attributes)
{
    auto* dom_node = Web::DOM::Node::from_unique_id(node_id);
    if (!dom_node || !dom_node->is_element()) {
        async_did_finish_editing_dom_node(page_id, {});
        return;
    }

    auto& element = static_cast<Web::DOM::Element&>(*dom_node);
    bool should_remove_attribute = true;

    for (auto const& attribute : replacement_attributes) {
        if (should_remove_attribute && name.equals_ignoring_ascii_case(attribute.name))
            should_remove_attribute = false;

        // NOTE: We ignore invalid attributes for now, but we may want to send feedback to the user that this failed.
        element.set_attribute_value(attribute.name, attribute.value);
    }

    if (should_remove_attribute)
        element.remove_attribute(name);

    async_did_finish_editing_dom_node(page_id, element.unique_id());
}

void ConnectionFromClient::create_child_element(Web::PageId page_id, Web::UniqueNodeID node_id)
{
    auto* dom_node = Web::DOM::Node::from_unique_id(node_id);
    if (!dom_node) {
        async_did_finish_editing_dom_node(page_id, {});
        return;
    }

    auto element = Web::DOM::create_element(dom_node->document(), Web::HTML::TagNames::div, Web::Namespace::HTML).release_value_but_fixme_should_propagate_errors();
    dom_node->append_child(element).release_value_but_fixme_should_propagate_errors();

    async_did_finish_editing_dom_node(page_id, element->unique_id());
}

void ConnectionFromClient::insert_dom_node_before(Web::PageId page_id, Web::UniqueNodeID node_id, Web::UniqueNodeID parent_node_id, Optional<Web::UniqueNodeID> sibling_node_id)
{
    auto* dom_node = Web::DOM::Node::from_unique_id(node_id);
    auto* parent_dom_node = Web::DOM::Node::from_unique_id(parent_node_id);

    if (!dom_node || !parent_dom_node) {
        async_did_finish_editing_dom_node(page_id, {});
        return;
    }

    GC::Ptr<Web::DOM::Node> sibling_dom_node;
    if (sibling_node_id.has_value()) {
        sibling_dom_node = Web::DOM::Node::from_unique_id(*sibling_node_id);

        if (!sibling_dom_node) {
            async_did_finish_editing_dom_node(page_id, {});
            return;
        }
    }

    parent_dom_node->insert_before(*dom_node, sibling_dom_node);
    async_did_finish_editing_dom_node(page_id, dom_node->unique_id());
}

void ConnectionFromClient::clone_dom_node(Web::PageId page_id, Web::UniqueNodeID node_id)
{
    auto* dom_node = Web::DOM::Node::from_unique_id(node_id);
    if (!dom_node || !dom_node->parent_node()) {
        async_did_finish_editing_dom_node(page_id, {});
        return;
    }

    auto dom_node_clone = MUST(dom_node->clone_node(nullptr, true));
    dom_node->parent_node()->insert_before(dom_node_clone, dom_node->next_sibling());

    async_did_finish_editing_dom_node(page_id, dom_node_clone->unique_id());
}

void ConnectionFromClient::remove_dom_node(Web::PageId page_id, Web::UniqueNodeID node_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    auto active_document = page->page().local_traversable()->active_document();
    if (!active_document) {
        async_did_finish_editing_dom_node(page_id, {});
        return;
    }

    auto* dom_node = Web::DOM::Node::from_unique_id(node_id);
    if (!dom_node) {
        async_did_finish_editing_dom_node(page_id, {});
        return;
    }

    auto* previous_dom_node = dom_node->previous_sibling();
    if (!previous_dom_node)
        previous_dom_node = dom_node->parent();

    dom_node->remove();

    async_did_finish_editing_dom_node(page_id, previous_dom_node->unique_id());
}

void ConnectionFromClient::take_document_screenshot(Web::PageId page_id, Compositing::ScreenshotRequestId request_id, bool from_the_viewport)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    page->queue_screenshot_task(request_id, {}, from_the_viewport ? Web::ScreenshotOrigin::Viewport : Web::ScreenshotOrigin::Document);
}

void ConnectionFromClient::take_dom_node_screenshot(Web::PageId page_id, Compositing::ScreenshotRequestId request_id, Web::UniqueNodeID node_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    page->queue_screenshot_task(request_id, node_id);
}

void ConnectionFromClient::screenshot_finished(Web::PageId page_id, Compositing::ScreenshotRequestId request_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().screenshot_finished(request_id);
}

static void append_page_text(Web::Page& page, StringBuilder& builder)
{
    auto document = page.local_traversable()->active_document();
    if (!document) {
        builder.append("(no DOM tree)"sv);
        return;
    }

    auto* body = document->body();
    if (!body) {
        builder.append("(no body)"sv);
        return;
    }

    builder.append(body->inner_text());
}

static void append_layout_tree(Web::Page& page, StringBuilder& builder)
{
    auto document = page.local_traversable()->active_document();
    if (!document) {
        builder.append("(no DOM tree)"sv);
        return;
    }

    page.local_traversable()->update_layout_of_hosted_inclusive_descendant_documents(Web::DOM::UpdateLayoutReason::Debugging);

    Web::Layout::ForcedReadScope read { *document };
    auto* layout_root = document->layout_node(read);
    if (!layout_root) {
        builder.append("(no layout tree)"sv);
        return;
    }

    Web::dump_tree(builder, *layout_root);
}

static void append_stacking_context_tree(Web::Page& page, StringBuilder& builder)
{
    auto document = page.local_traversable()->active_document();
    if (!document) {
        builder.append("(no DOM tree)"sv);
        return;
    }

    Web::Layout::ForcedReadScope read { *document };
    document->update_layout(Web::DOM::UpdateLayoutReason::Debugging);

    auto* layout_root = document->layout_node(read);
    if (!layout_root) {
        builder.append("(no layout tree)"sv);
        return;
    }
    if (!document->has_committed_viewport_box()) {
        builder.append("(no paint tree)"sv);
        return;
    }

    Web::Painting::dump_stacking_context_tree(read, builder, *document);
}

static void append_display_list(Web::Page& page, StringBuilder& builder)
{
    auto document = page.local_traversable()->active_document();
    if (!document) {
        builder.append("(no DOM tree)"sv);
        return;
    }

    builder.append(document->dump_display_list({}).to_utf8());
}

static void append_gc_graph(StringBuilder& builder)
{
    auto gc_graph = GC::Heap::the().dump_graph();
    gc_graph.serialize(builder);
}

void ConnectionFromClient::describe_owners_of_visual_context_nodes(Web::PageId page_id, Vector<u32> spatial_node_indices, Vector<u32> effect_node_indices)
{
    Web::Painting::OwnersOfVisualContextNodes owners;
    auto page = this->page(page_id);
    if (auto document = page.has_value() && page->page().has_local_traversable() ? page->page().local_traversable()->active_document() : nullptr)
        owners = Web::Painting::describe_owners_of_visual_context_nodes(*document, spatial_node_indices, effect_node_indices);
    else
        owners.owners.resize(spatial_node_indices.size() + effect_node_indices.size());
    async_did_describe_owners_of_visual_context_nodes(page_id, owners.structural_epoch, move(spatial_node_indices), move(effect_node_indices), move(owners.owners));
}

void ConnectionFromClient::request_internal_page_info(Web::PageId page_id, WebView::PageInfoType type)
{
    auto page = this->page(page_id);
    if (!page.has_value()) {
        async_did_get_internal_page_info(page_id, type, {});
        return;
    }

    StringBuilder builder;

    if (has_flag(type, WebView::PageInfoType::Text)) {
        append_page_text(page->page(), builder);
    }

    if (has_flag(type, WebView::PageInfoType::LayoutTree)) {
        if (!builder.is_empty())
            builder.append("\n"sv);
        append_layout_tree(page->page(), builder);
    }

    if (has_flag(type, WebView::PageInfoType::StackingContextTree)) {
        if (!builder.is_empty())
            builder.append("\n"sv);
        append_stacking_context_tree(page->page(), builder);
    }

    if (has_flag(type, WebView::PageInfoType::DisplayList)) {
        if (!builder.is_empty())
            builder.append("\n"sv);
        append_display_list(page->page(), builder);
    }

    if (has_flag(type, WebView::PageInfoType::AccessibilityTree)) {
        if (!builder.is_empty())
            builder.append("\n"sv);
        auto doc = page->page().local_traversable()->active_document();
        if (doc) {
            doc->update_layout(Web::DOM::UpdateLayoutReason::InspectAccessibilityTree);
            auto nodes = doc->build_accessibility_node_data();

            HashMap<i64, WebView::AccessibilityNodeData const*> node_map;
            i64 root_id = -1;
            for (auto const& node : nodes) {
                node_map.set(node.id, &node);
                if (node.parent_id == -1)
                    root_id = node.id;
            }

            // Anchor links like <a href="#section"> resolve to the document's own URL plus a fragment — e.g.,
            // file:///path/to/test.html#section. Dumping that absolute URL would make the test's expectations depend on
            // the absolute path of the test source on disk — which differs from machine to machine. So, when a node's
            // URL starts with the document's own URL (modulo fragment), strip that prefix and dump only the suffix —
            // that is, just the fragment — so that the result is path-independent output.
            auto document_url_no_fragment = doc->url().serialize(URL::ExcludeFragment::Yes);

            Function<void(i64, int)> dump_node = [&](i64 id, int depth) {
                auto const* node = node_map.get(id).value_or(nullptr);
                if (!node)
                    return;

                for (int i = 0; i < depth; ++i)
                    builder.append("  "sv);

                builder.append(node->role.view());

                if (!node->name.is_empty()) {
                    builder.append(" name=\""sv);
                    builder.append(node->name.bytes_as_string_view());
                    builder.append("\""sv);
                }

                if (!node->details->description.is_empty()) {
                    builder.append(" description=\""sv);
                    builder.append(node->details->description.bytes_as_string_view());
                    builder.append("\""sv);
                }

                if (!node->details->value.is_empty()) {
                    builder.append(" value=\""sv);
                    builder.append(node->details->value.bytes_as_string_view());
                    builder.append("\""sv);
                }

                if (!node->details->url.is_empty()) {
                    builder.append(" url=\""sv);
                    auto url_view = node->details->url.bytes_as_string_view();
                    if (url_view.starts_with(document_url_no_fragment))
                        builder.append(url_view.substring_view(document_url_no_fragment.bytes_as_string_view().length()));
                    else
                        builder.append(url_view);
                    builder.append("\""sv);
                }

                if (!node->details->language.is_empty()) {
                    builder.append(" lang=\""sv);
                    builder.append(node->details->language.bytes_as_string_view());
                    builder.append("\""sv);
                }

                if (!node->details->keybinding.is_empty()) {
                    builder.append(" accesskey=\""sv);
                    builder.append(node->details->keybinding.bytes_as_string_view());
                    builder.append("\""sv);
                }

                if (node->heading_level > 0)
                    builder.appendff(" level={}", node->heading_level);
                else if (node->hierarchical_level > 0)
                    builder.appendff(" level={}", node->hierarchical_level);

                if (!node->details->live.is_empty()) {
                    builder.append(" live=\""sv);
                    builder.append(node->details->live.bytes_as_string_view());
                    builder.append("\""sv);
                }

                if (node->details->value_numeric.has_value()) {
                    builder.appendff(" value={}", *node->details->value_numeric);
                    if (node->details->value_minimum.has_value())
                        builder.appendff(" min={}", *node->details->value_minimum);
                    if (node->details->value_maximum.has_value())
                        builder.appendff(" max={}", *node->details->value_maximum);
                }

                if (node->details->column_span != 1)
                    builder.appendff(" colspan={}", node->details->column_span);
                if (node->details->row_span != 1)
                    builder.appendff(" rowspan={}", node->details->row_span);
                if (node->details->cell_column_index >= 0)
                    builder.appendff(" cell_col={}", node->details->cell_column_index);
                if (node->details->table_row_count >= 0)
                    builder.appendff(" rows={}", node->details->table_row_count);
                if (node->details->table_column_count >= 0)
                    builder.appendff(" cols={}", node->details->table_column_count);

                using CheckedState = WebView::AccessibilityNodeData::CheckedState;
                switch (node->checked_state) {
                case CheckedState::Checked:
                    builder.append(" checked"sv);
                    break;
                case CheckedState::Unchecked:
                    builder.append(" unchecked"sv);
                    break;
                case CheckedState::Mixed:
                    builder.append(" mixed"sv);
                    break;
                case CheckedState::NotApplicable:
                    break;
                }

                using ExpandedState = WebView::AccessibilityNodeData::ExpandedState;
                switch (node->expanded_state) {
                case ExpandedState::Expanded:
                    builder.append(" expanded"sv);
                    break;
                case ExpandedState::Collapsed:
                    builder.append(" collapsed"sv);
                    break;
                case ExpandedState::NotApplicable:
                    break;
                }

                if (node->is_focused)
                    builder.append(" focused"sv);
                if (node->is_disabled)
                    builder.append(" disabled"sv);
                if (node->is_selected)
                    builder.append(" selected"sv);
                if (node->is_editable)
                    builder.append(" editable"sv);
                if (auto const& range = node->details->text_control_selection_utf16; range.has_value() && range->start != range->end)
                    builder.appendff(" selection={}-{}", range->start, range->end);
                if (node->is_password)
                    builder.append(" password"sv);
                if (node->is_multi_line)
                    builder.append(" multiline"sv);
                if (node->is_read_only)
                    builder.append(" readonly"sv);
                if (node->is_required)
                    builder.append(" required"sv);
                if (node->is_invalid)
                    builder.append(" invalid"sv);
                if (node->is_multi_selectable)
                    builder.append(" multiselectable"sv);
                using PressedState = WebView::AccessibilityNodeData::PressedState;
                switch (node->pressed_state) {
                case PressedState::Pressed:
                    builder.append(" pressed"sv);
                    break;
                case PressedState::NotPressed:
                    builder.append(" unpressed"sv);
                    break;
                case PressedState::Mixed:
                    builder.append(" mixed"sv);
                    break;
                case PressedState::NotApplicable:
                    break;
                }
                if (node->is_visited)
                    builder.append(" visited"sv);

                builder.append("\n"sv);

                for (auto child_id : node->child_ids)
                    dump_node(child_id, depth + 1);
            };

            if (root_id != -1)
                dump_node(root_id, 0);
        }
    }

    if (has_flag(type, WebView::PageInfoType::GCGraph)) {
        if (!builder.is_empty())
            builder.append("\n"sv);
        append_gc_graph(builder);
    }

    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(builder.length()));
    if (builder.length() > 0)
        memcpy(buffer.data<void>(), builder.string_view().characters_without_null_termination(), builder.length());
    async_did_get_internal_page_info(page_id, type, buffer);
}

void ConnectionFromClient::get_selected_text(Web::PageId page_id, u64 request_id)
{
    ByteString selection;
    if (auto page = this->page(page_id); page.has_value()) {
        if (auto navigable = page->page().hosted_focused_navigable())
            selection = navigable->selected_text().to_utf8().to_byte_string();
    }
    async_did_get_selected_text(page_id, request_id, selection);
}

void ConnectionFromClient::generate_text_fragment_url(Web::PageId page_id, u64 request_id, u64 generation_id)
{
    Optional<URL::URL> generated_url;
    if (auto page = this->page(page_id); page.has_value())
        generated_url = page->generate_text_fragment_url(generation_id);
    async_did_generate_text_fragment_url(page_id, request_id, move(generated_url));
}

void ConnectionFromClient::get_dictionary_lookup(Web::PageId page_id, u64 request_id, Optional<Web::DevicePixelPoint> position)
{
    auto page = this->page(page_id);
    async_did_get_dictionary_lookup(page_id, request_id, page.has_value() ? page->page().dictionary_lookup(position) : Optional<WebView::DictionaryLookup> {});
}

void ConnectionFromClient::copy_selection(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value()) {
        if (auto navigable = page->page().hosted_focused_navigable())
            navigable->copy_selection();
    }
    async_did_run_clipboard_command(page_id);
}

void ConnectionFromClient::cut_selection(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value()) {
        if (auto navigable = page->page().hosted_focused_navigable())
            navigable->cut_selection();
    }
    async_did_run_clipboard_command(page_id);
}

void ConnectionFromClient::select_all(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value()) {
        if (auto navigable = page->page().hosted_focused_navigable())
            navigable->select_all();
    }
}

void ConnectionFromClient::undo(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value()) {
        if (auto navigable = page->page().hosted_focused_navigable())
            navigable->undo();
    }
    update_input_method_state(page_id);
}

void ConnectionFromClient::redo(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value()) {
        if (auto navigable = page->page().hosted_focused_navigable())
            navigable->redo();
    }
    update_input_method_state(page_id);
}

void ConnectionFromClient::find_in_page(Web::PageId page_id, Utf16String query, CaseSensitivity case_sensitivity)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    auto result = page->page().find_in_page({ .string = query, .case_sensitivity = case_sensitivity, .dim_page = true });
    async_did_find_in_page(page_id, result.current_match_index, result.total_match_count);
}

void ConnectionFromClient::find_in_page_next_match(Web::PageId page_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    auto result = page->page().find_in_page_next_match();
    async_did_find_in_page(page_id, result.current_match_index, result.total_match_count);
}

void ConnectionFromClient::find_in_page_previous_match(Web::PageId page_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    auto result = page->page().find_in_page_previous_match();
    async_did_find_in_page(page_id, result.current_match_index, result.total_match_count);
}

void ConnectionFromClient::find_in_page_end(Web::PageId page_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    page->page().find_in_page_end();
}

void ConnectionFromClient::paste(Web::PageId page_id, Utf16String text)
{
    if (auto page = this->page(page_id); page.has_value()) {
        if (auto navigable = page->page().hosted_focused_navigable())
            navigable->paste(text);
    }
}

void ConnectionFromClient::paste_from_clipboard(Web::PageId page_id, Vector<Web::Clipboard::SystemClipboardItem> system_clipboard_data)
{
    if (auto page = this->page(page_id); page.has_value()) {
        if (auto navigable = page->page().hosted_focused_navigable())
            navigable->paste_from_clipboard(move(system_clipboard_data));
    }
}

void ConnectionFromClient::set_marked_text_from_input_method(Web::PageId page_id, Utf16String text)
{
    if (auto page = this->page(page_id); page.has_value()) {
        if (auto navigable = page->page().hosted_focused_navigable())
            navigable->set_marked_text_from_input_method(text);
    }
    update_input_method_state(page_id);
}

void ConnectionFromClient::commit_text_from_input_method(Web::PageId page_id, Utf16String text, i32 replacement_start, i32 replacement_length)
{
    if (auto page = this->page(page_id); page.has_value()) {
        if (auto navigable = page->page().hosted_focused_navigable())
            navigable->commit_text_from_input_method(text, replacement_start, replacement_length);
    }
    update_input_method_state(page_id);
}

void ConnectionFromClient::unmark_text_from_input_method(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value()) {
        if (auto navigable = page->page().hosted_focused_navigable())
            navigable->unmark_text_from_input_method();
    }
    update_input_method_state(page_id);
}

static constexpr size_t maximum_input_method_surrounding_text_length = 1024;

// https://html.spec.whatwg.org/multipage/interaction.html#input-modalities:-the-inputmode-attribute
static Web::HTML::InputMode input_mode_of(Web::DOM::Node const& node)
{
    auto const* element = as_if<Web::HTML::HTMLElement>(node);
    if (!element)
        return Web::HTML::InputMode::Text;

    if (auto input_mode = element->get_attribute(Web::HTML::AttributeNames::inputmode); input_mode.has_value()) {
        if (input_mode->equals_ignoring_ascii_case("none"sv))
            return Web::HTML::InputMode::None;
        if (input_mode->equals_ignoring_ascii_case("text"sv))
            return Web::HTML::InputMode::Text;
        if (input_mode->equals_ignoring_ascii_case("tel"sv))
            return Web::HTML::InputMode::Telephone;
        if (input_mode->equals_ignoring_ascii_case("url"sv))
            return Web::HTML::InputMode::URL;
        if (input_mode->equals_ignoring_ascii_case("email"sv))
            return Web::HTML::InputMode::Email;
        if (input_mode->equals_ignoring_ascii_case("numeric"sv))
            return Web::HTML::InputMode::Numeric;
        if (input_mode->equals_ignoring_ascii_case("decimal"sv))
            return Web::HTML::InputMode::Decimal;
        if (input_mode->equals_ignoring_ascii_case("search"sv))
            return Web::HTML::InputMode::Search;
    }

    // NB: An element without a valid inputmode gets the virtual keyboard its type suggests.
    if (auto const* input_element = as_if<Web::HTML::HTMLInputElement>(*element)) {
        using enum Web::HTML::HTMLInputElement::TypeAttributeState;
        switch (input_element->type_state()) {
        case Telephone:
            return Web::HTML::InputMode::Telephone;
        case URL:
            return Web::HTML::InputMode::URL;
        case Email:
            return Web::HTML::InputMode::Email;
        case Number:
            return Web::HTML::InputMode::Decimal;
        case Search:
            return Web::HTML::InputMode::Search;
        default:
            break;
        }
    }
    return Web::HTML::InputMode::Text;
}

void ConnectionFromClient::update_input_method_state(Web::PageId page_id)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    // Push the updated input state to the UI, so platform input methods can place their overlays. We deliberately
    // push this asynchronously instead of answering a synchronous request from inside a UI-side text-input callback.
    // Blocking there re-enters the run loop and can deadlock input-method server <-> UI <-> WebContent message flow.
    Optional<Web::DevicePixelRect> caret_rect;
    bool is_enabled = false;
    bool is_sensitive = false;
    auto input_mode = Web::HTML::InputMode::Text;
    i32 cursor_position = 0;
    i32 anchor_position = 0;
    Utf16String text_before_cursor;
    Utf16String text_after_cursor;

    auto navigable = page->page().hosted_focused_navigable();
    if (auto document = navigable ? navigable->active_document() : nullptr) {
        if (auto rect = document->current_caret_rect(); rect.has_value())
            caret_rect = page->page().enclosing_device_rect(*rect);

        if (auto const* text_control = as_if<Web::HTML::FormAssociatedTextControlElement>(document->focused_area().ptr())) {
            auto const& html_element = text_control->text_control_to_html_element();
            auto const* input_element = as_if<Web::HTML::HTMLInputElement>(html_element);
            // NB: Of the input elements, only those that hold text to edit take text input. That includes the email
            //     and number fields, which have no selection API: They take text input with no surrounding text.
            if (input_element)
                is_enabled = input_element->has_selectable_text() && input_element->is_mutable();
            else if (auto const* text_area_element = as_if<Web::HTML::HTMLTextAreaElement>(html_element))
                is_enabled = text_area_element->is_mutable();
            input_mode = input_mode_of(html_element);

            if (input_element && input_element->type_state() == Web::HTML::HTMLInputElement::TypeAttributeState::Password) {
                // NB: Password fields report no surrounding text and are marked as sensitive. Composition still
                //     works without surrounding text.
                is_sensitive = true;
            } else if (text_control->selection_applies()) {
                auto value = text_control->relevant_value();
                auto selection_start = text_control->selection_start();
                auto selection_end = text_control->selection_end();
                auto cursor = text_control->selection_direction_state() == Web::HTML::SelectionDirection::Backward ? selection_start : selection_end;
                auto anchor = cursor == selection_start ? selection_end : selection_start;
                auto value_length = value.length_in_code_units();
                auto text_before_start = cursor > maximum_input_method_surrounding_text_length ? cursor - maximum_input_method_surrounding_text_length : 0;
                auto text_after_length = min(value_length - cursor, maximum_input_method_surrounding_text_length);

                cursor_position = AK::clamp_to<i32>(cursor);
                anchor_position = AK::clamp_to<i32>(anchor);
                text_before_cursor = Utf16String::from_utf16(value.substring_view(text_before_start, cursor - text_before_start));
                text_after_cursor = Utf16String::from_utf16(value.substring_view(cursor, text_after_length));
            }
        } else if (auto focused_area = document->focused_area(); focused_area && focused_area->is_editable_or_editing_host()) {
            // The focused area is contenteditable, or a document with designMode enabled. Qt answers Qt::ImEnabled from
            // this. While it's false, no composition begins: A dead key would be dropped before the engine ever saw it.
            is_enabled = true;
            input_mode = input_mode_of(*focused_area);

            // Approximate the surrounding text as the contents of the Text node containing the selection focus. This
            // reports exactly the text a replacement request can reach. With the caret between elements, an empty
            // context is reported: Composition still works — but the input method just gets no surrounding text.
            if (auto selection = document->get_selection()) {
                if (auto const* text_node = as_if<Web::DOM::Text>(selection->focus_node().ptr())) {
                    auto const& data = text_node->data();
                    auto data_length = data.length_in_code_units();
                    auto cursor = min(static_cast<size_t>(selection->focus_offset()), data_length);
                    auto anchor = selection->anchor_node() == selection->focus_node()
                        ? min(static_cast<size_t>(selection->anchor_offset()), data_length)
                        : cursor;
                    auto text_before_start = cursor > maximum_input_method_surrounding_text_length ? cursor - maximum_input_method_surrounding_text_length : 0;
                    auto text_after_length = min(data_length - cursor, maximum_input_method_surrounding_text_length);

                    cursor_position = AK::clamp_to<i32>(cursor);
                    anchor_position = AK::clamp_to<i32>(anchor);
                    text_before_cursor = Utf16String::from_utf16(data.substring_view(text_before_start, cursor - text_before_start));
                    text_after_cursor = Utf16String::from_utf16(data.substring_view(cursor, text_after_length));
                }
            }
        }
    }

    async_did_update_input_method_state(page_id, caret_rect, is_enabled, is_sensitive, cursor_position, anchor_position, move(text_before_cursor), move(text_after_cursor), input_mode);
}

void ConnectionFromClient::set_content_blocking_policy(Web::PageId page_id, bool enabled, Vector<String> disabled_sites)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().set_content_blocking_policy(enabled, disabled_sites);
}

void ConnectionFromClient::set_content_blockers(Optional<IPC::File> compiled_rules, u64 compiled_rules_size)
{
    // No file stands for no rules.
    Core::ImmutableBytes compiled_rules_bytes;
    if (compiled_rules.has_value()) {
        if (compiled_rules_size == 0 || compiled_rules_size > NumericLimits<size_t>::max()) {
            dbgln("Refusing invalid content blocker rules size {}", compiled_rules_size);
            return;
        }
        auto mapping = Core::MappedFile::map_from_shared_memory(compiled_rules->take_handle(), "content blocker rules"sv, static_cast<size_t>(compiled_rules_size));
        if (mapping.is_error()) {
            dbgln("Failed to map content blocker rules: {}", mapping.error());
            return;
        }
        compiled_rules_bytes = Core::ImmutableBytes::adopt_mapped_file(mapping.release_value());
    }

    auto& blocker = Web::ContentBlocker::the();
    auto had_cosmetic_rules = blocker.has_cosmetic_rules();
    auto result = blocker.set_compiled_rules(move(compiled_rules_bytes));
    if (result.is_error()) {
        dbgln("Failed to set content blockers: {}", result.error());
        return;
    }

    if (had_cosmetic_rules || blocker.has_cosmetic_rules())
        m_page_host->invalidate_user_style();
}

// NB: Extensions see a request only once it reaches RequestServer. The memory cache serves and stores no response for a
//     URL whose requests a webRequest listener of an extension may see, so that the listener sees each of them, and
//     the cache keeps nothing that a listener changed.
class URLsThatExtensionsObserve final : public Web::Fetch::Fetching::URLSet {
public:
    // NB: Patterns that are not valid name every URL, so that no request that a listener may see comes from the cache.
    explicit URLsThatExtensionsObserve(RefPtr<Web::WebExtensions::MatchPatternSet> patterns)
        : m_patterns(move(patterns))
    {
    }

    virtual bool contains(URL::URL const& url) const override { return !m_patterns || m_patterns->matches(url); }

private:
    RefPtr<Web::WebExtensions::MatchPatternSet> m_patterns;
};

void ConnectionFromClient::set_urls_that_extensions_observe(Vector<String> patterns)
{
    RefPtr<Web::Fetch::Fetching::URLSet const> urls;
    if (!patterns.is_empty())
        urls = adopt_ref(*new URLsThatExtensionsObserve(Web::WebExtensions::MatchPatternSet::create(patterns)));
    Web::Fetch::Fetching::set_urls_that_bypass_http_memory_cache(move(urls));
}

void ConnectionFromClient::set_force_dark_settings(Web::PageId page_id, bool enabled, HashMap<String, bool> per_host)
{
    if (auto page = this->page(page_id); page.has_value() && page->page().has_local_traversable())
        page->page().local_traversable()->set_force_dark_settings(enabled, move(per_host));
}

void ConnectionFromClient::set_force_dark_for_local_roots(Web::PageId page_id, bool enabled)
{
    if (auto page = this->page(page_id); page.has_value() && !page->page().has_local_traversable())
        page->page().set_force_dark_for_local_roots(enabled);
}

void ConnectionFromClient::set_autoplay_settings(Web::PageId, Web::HTML::AutoplayPolicy policy, OrderedHashMap<String, Web::HTML::AutoplayPolicy> site_policies)
{
    Web::HTML::AutoplaySettings::the().set_policy(policy, site_policies);
}

void ConnectionFromClient::set_preferred_color_scheme(Web::PageId page_id, Web::CSS::PreferredColorScheme color_scheme)
{
    if (auto page = this->page(page_id); page.has_value())
        page->set_preferred_color_scheme(color_scheme);
}

void ConnectionFromClient::set_preferred_contrast(Web::PageId page_id, Web::CSS::PreferredContrast contrast)
{
    if (auto page = this->page(page_id); page.has_value())
        page->set_preferred_contrast(contrast);
}

void ConnectionFromClient::set_preferred_motion(Web::PageId page_id, Web::CSS::PreferredMotion motion)
{
    if (auto page = this->page(page_id); page.has_value())
        page->set_preferred_motion(motion);
}

void ConnectionFromClient::set_preferred_languages(Web::PageId, Vector<String> preferred_languages)
{
    // FIXME: Whenever the user agent needs to make the navigator.languages attribute of a Window or WorkerGlobalScope
    // object global return a new set of language tags, the user agent must queue a global task on the DOM manipulation
    // task source given global to fire an event named languagechange at global, and wait until that task begins to be
    // executed before actually returning a new value.
    Web::update_loader_config([&](auto& config) { config.preferred_languages = move(preferred_languages); });
}

void ConnectionFromClient::set_browsing_behavior(Web::PageId page_id, WebView::BrowsingBehavior browsing_behavior)
{
    if (auto page = this->page(page_id); page.has_value()) {
        page->page().set_enable_autoscroll(browsing_behavior.enable_autoscroll);
        page->page().set_enable_primary_paste(browsing_behavior.enable_primary_paste);
    }
}

void ConnectionFromClient::consume_user_activation(Web::PageId page_id, Web::HTML::UserActivationConsumption consumption)
{
    if (auto page = this->page(page_id); page.has_value())
        Web::HTML::Window::consume_user_activation_of_windows_hosted_by(page->page(), consumption);
}

void ConnectionFromClient::notify_about_user_activation(Web::PageId page_id, Web::HTML::CrossProcessId document_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().notify_document_about_user_activation(document_id);
}

void ConnectionFromClient::set_enable_global_privacy_control(Web::PageId, bool enable)
{
    Web::update_loader_config([&](auto& config) { config.enable_global_privacy_control = enable; });
}

void ConnectionFromClient::set_network_prediction_enabled(Web::PageId, bool enabled)
{
    Web::update_loader_config([&](auto& config) { config.network_prediction_enabled = enabled; });
}

void ConnectionFromClient::set_geolocation_emulated_position(Web::PageId page_id, WebView::GeolocationPositionData position, Optional<u16> error_code)
{
    if (auto page = this->page(page_id); page.has_value())
        page->set_geolocation_emulated_position(position, error_code);
}

void ConnectionFromClient::geolocation_position_response(Web::PageId page_id, u64 request_id, WebView::GeolocationPositionData position, Optional<u16> error_code)
{
    if (auto page = this->page(page_id); page.has_value())
        page->geolocation_position_response(request_id, position, error_code);
}

void ConnectionFromClient::permission_request_completed(Web::PageId page_id, u64 request_id, Web::Permissions::EffectiveState state)
{
    if (auto page = this->page(page_id); page.has_value())
        page->permission_request_completed(request_id, state);
}

void ConnectionFromClient::display_capture_granted(Web::PageId page_id, u64 request_id, ScreenCapture::DisplayCaptureGrant grant)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().display_capture_request_completed(request_id, grant);
}

void ConnectionFromClient::display_capture_denied(Web::PageId page_id, u64 request_id, ScreenCapture::DisplayCaptureDenial denial)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().display_capture_request_completed(request_id, denial);
}

void ConnectionFromClient::did_answer_extension_popup_request_for_testing(Web::PageId page_id, u64 request_id, String answer)
{
    if (auto page = this->page(page_id); page.has_value())
        page->did_answer_extension_popup_request_for_testing(request_id, answer);
}

void ConnectionFromClient::notification_shown(Web::PageId page_id, u64 notification_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().notification_shown(notification_id);
}

void ConnectionFromClient::make_credential_completed(Web::PageId page_id, u64 request_id, Web::WebAuthentication::MakeCredentialResult result)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().make_credential_completed(request_id, result);
}

void ConnectionFromClient::get_assertion_completed(Web::PageId page_id, u64 request_id, Web::WebAuthentication::GetAssertionResult result)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().get_assertion_completed(request_id, result);
}

void ConnectionFromClient::notification_show_failed(Web::PageId page_id, u64 notification_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().notification_show_failed(notification_id);
}

void ConnectionFromClient::notification_clicked(Web::PageId page_id, u64 notification_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().notification_clicked(notification_id);
}

void ConnectionFromClient::notification_closed(Web::PageId page_id, u64 notification_id, bool by_user)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().notification_closed(notification_id, by_user);
}

void ConnectionFromClient::set_has_focus(Web::PageId page_id, bool has_focus)
{
    if (auto page = this->page(page_id); page.has_value())
        page->set_has_focus(has_focus);
}

void ConnectionFromClient::set_focused_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().focused_navigable_changed_in_another_page(navigable_id);
}

void ConnectionFromClient::set_top_level_traversable_is_closable_by_script(Web::PageId page_id, bool closable)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().set_top_level_traversable_is_closable_by_script(closable);
}

void ConnectionFromClient::set_page_is_never_rendered(Web::PageId page_id, bool is_never_rendered)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().set_is_never_rendered(is_never_rendered);
}

void ConnectionFromClient::set_extension_view(Web::PageId page_id, Web::WebExtensions::ExtensionViewType type, Optional<u64> tab_id, Optional<u64> window_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().set_extension_view(type, tab_id, window_id);
}

void ConnectionFromClient::set_zoom_level(Web::PageId page_id, double zoom_level)
{
    if (auto page = this->page(page_id); page.has_value())
        page->set_zoom_level(zoom_level);
}

void ConnectionFromClient::set_maximum_frames_per_second(Web::PageId page_id, double maximum_frames_per_second)
{
    if (auto page = this->page(page_id); page.has_value())
        page->set_maximum_frames_per_second(maximum_frames_per_second);
}

void ConnectionFromClient::set_screen_shows_high_dynamic_range(Web::PageId page_id, bool screen_shows_high_dynamic_range)
{
    if (auto page = this->page(page_id); page.has_value())
        page->set_screen_shows_high_dynamic_range(screen_shows_high_dynamic_range);
}

void ConnectionFromClient::set_frame_rate_capped(Web::PageId page_id, bool capped)
{
    if (auto page = this->page(page_id); page.has_value())
        page->set_frame_rate_capped(capped);
}

void ConnectionFromClient::set_window_position(Web::PageId page_id, Web::DevicePixelPoint position)
{
    if (auto page = this->page(page_id); page.has_value())
        page->set_window_position(position);
}

void ConnectionFromClient::set_window_size(Web::PageId page_id, Web::DevicePixelSize size)
{
    if (auto page = this->page(page_id); page.has_value())
        page->set_window_size(size);
}

void ConnectionFromClient::did_complete_window_rect_request(Web::PageId page_id, u64 completion_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().did_complete_window_rect_request(completion_id);
}

void ConnectionFromClient::handle_file_return(Web::PageId, i32 error, Optional<IPC::File> file, i32 request_id)
{
    auto file_request = m_requested_files.take(request_id);

    VERIFY(file_request.has_value());
    VERIFY(file_request.value().on_file_request_finish);

    file_request.value().on_file_request_finish(error != 0 ? Error::from_errno(error) : ErrorOr<Core::Handle> { file->take_handle() });
}

void ConnectionFromClient::request_extension_resource(Web::PageId page_id, URL::URL const& url, StringView method, Optional<Web::HTML::CrossProcessId> client_document_id, bool has_origin_of_url_unlike_client, Optional<URL::URL> const& document_url, Optional<URL::URL> const& url_that_redirected, StringView web_request_type, Web::PageClient::ExtensionResourceCallback on_complete)
{
    i32 const id = last_id++;
    m_requested_extension_resources.set(id, { page_id, move(on_complete) });
    async_did_request_extension_resource(page_id, url, method, client_document_id, has_origin_of_url_unlike_client, document_url, url_that_redirected, web_request_type, id);
}

// The reads that a page started end with it, so that what their callbacks hold does not outlive the page.
void ConnectionFromClient::drop_requested_extension_resources(Web::PageId page_id)
{
    m_requested_extension_resources.remove_all_matching([&](auto, auto const& request) {
        return request.page_id == page_id;
    });
}

void ConnectionFromClient::handle_extension_resource_return(Web::PageId, i32 request_id, Optional<ByteBuffer> data, Vector<HTTP::Header> response_headers)
{
    // NB: The read is no longer pending once its page has closed.
    auto request = m_requested_extension_resources.take(request_id);
    if (!request.has_value())
        return;
    request->on_complete(move(data), move(response_headers));
}

void ConnectionFromClient::set_hosted_extension(String uuid, String bootstrap_json)
{
    Web::WebExtensions::set_hosted_extension(move(uuid), move(bootstrap_json));
}

void ConnectionFromClient::extension_did_unload(u64 extension_load_serial, bool hosted)
{
    Web::WebExtensions::cancel_declared_content_scripts(extension_load_serial);
    Web::WebExtensions::revoke_content_script_page_access(extension_load_serial);
    if (hosted)
        Web::WebExtensions::hosted_extension_did_unload();
}

void ConnectionFromClient::deliver_extension_api_response(Web::PageId, Web::HTML::CrossProcessId document_id, Optional<String> content_script_extension_uuid, u64 request_id, Optional<String> error, Optional<String> result_json)
{
    Web::WebExtensions::deliver_response(document_id, content_script_extension_uuid, request_id, move(error), move(result_json));
}

void ConnectionFromClient::deliver_extension_event(Web::PageId page_id, Web::HTML::CrossProcessId document_id, Optional<String> content_script_extension_uuid, u64 token, String event_name, String arguments_json)
{
    if (!Web::WebExtensions::deliver_event(document_id, content_script_extension_uuid, token, move(event_name), move(arguments_json)) && token != 0)
        async_did_reply_to_extension_event(page_id, document_id, move(content_script_extension_uuid), token, false, false, {}, {});
}

void ConnectionFromClient::deliver_extension_web_request_event(Web::PageId page_id, Web::HTML::CrossProcessId document_id, u64 token, String event_name, String arguments_json, bool is_request_of_this_process)
{
    auto request_of_this_process = is_request_of_this_process ? Web::WebExtensions::RequestOfThisProcess::Yes : Web::WebExtensions::RequestOfThisProcess::No;
    if (!Web::WebExtensions::deliver_event(document_id, {}, token, move(event_name), move(arguments_json), request_of_this_process) && token != 0)
        async_did_reply_to_extension_event(page_id, document_id, {}, token, false, false, {}, {});
}

void ConnectionFromClient::deliver_extension_response_filter_data(Web::PageId, Web::HTML::CrossProcessId document_id, u64 filter_id, ByteBuffer data)
{
    Web::WebExtensions::deliver_response_filter_data(document_id, filter_id, data);
}

void ConnectionFromClient::end_extension_response_filter(Web::PageId, Web::HTML::CrossProcessId document_id, u64 filter_id, Optional<String> error)
{
    Web::WebExtensions::end_response_filter(document_id, filter_id, error);
}

// NB: The answer goes out once the process handles the message, which it cannot while a script runs for ever.
void ConnectionFromClient::check_responsiveness(Web::PageId page_id, u64 token)
{
    async_did_check_responsiveness(page_id, token);
}

void ConnectionFromClient::retire_extension_event(Web::PageId, Web::HTML::CrossProcessId document_id, Optional<String> content_script_extension_uuid, u64 token)
{
    Web::WebExtensions::retire_event(document_id, content_script_extension_uuid, token);
}

void ConnectionFromClient::inject_extension_content(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId document_id, u64 token, Web::WebExtensions::ContentInjection injection)
{
    auto reply = [weak_this = make_weak_ptr<ConnectionFromClient>(), page_id, document_id, token](Web::WebExtensions::ContentInjectionOutcome outcome, Optional<String> result) {
        if (weak_this)
            weak_this->async_did_inject_extension_content(page_id, document_id, token, outcome, move(result));
    };

    auto page = this->page(page_id);
    auto* navigable = page.has_value() ? as_if<Web::HTML::LocalNavigable>(page->page().navigable_with_id(navigable_id).ptr()) : nullptr;
    auto document = navigable ? navigable->active_document() : nullptr;
    if (!document || document->id() != document_id) {
        reply(Web::WebExtensions::ContentInjectionOutcome::DocumentWentAway, {});
        return;
    }
    Web::WebExtensions::inject_content(*document, move(injection), move(reply));
}

void ConnectionFromClient::cancel_extension_content_injections(Web::PageId, String extension_uuid, u64 extension_load_serial)
{
    Web::WebExtensions::cancel_injections(extension_uuid, extension_load_serial);
}

void ConnectionFromClient::request_file(Web::PageId page_id, Web::FileRequest file_request)
{
    i32 const id = last_id++;

    auto path = file_request.path();
    m_requested_files.set(id, move(file_request));

    async_did_request_file(page_id, path, id);
}

void ConnectionFromClient::request_file_for_webdriver(Web::PageId page_id, u64 command_id, Web::FileRequest file_request)
{
    i32 const id = last_id++;

    auto path = file_request.path();
    m_requested_files.set(id, move(file_request));

    async_did_request_file_for_webdriver(page_id, command_id, path, id);
}

void ConnectionFromClient::blob_url_entry_removed(Utf16String url)
{
    if (auto url_record = Web::DOMURL::parse(url.utf16_view()); url_record.has_value())
        Web::FileAPI::remove_entry_from_blob_url_store(*url_record);
}

void ConnectionFromClient::set_system_visibility_state(Web::PageId page_id, Web::HTML::VisibilityState system_visibility_state)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().set_system_visibility_state(system_visibility_state);
}

void ConnectionFromClient::set_browsing_context_group(Web::PageId page_id, u64 browsing_context_group_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().set_browsing_context_group(browsing_context_group_id);
}

void ConnectionFromClient::update_visibility_state(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::VisibilityState visibility_state)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    auto* navigable = as_if<Web::HTML::LocalNavigable>(page->page().navigable_with_id(navigable_id).ptr());
    if (!navigable)
        return;

    // 1. Let document be navigable's active document.
    auto document = navigable->active_document();
    if (!document)
        return;

    // 2. Queue a global task on the user interaction task source given document's relevant global object
    //    to update the visibility state of document with newState.
    Web::HTML::queue_global_task(Web::HTML::Task::Source::UserInteraction, Web::HTML::relevant_settings_object(*document), GC::create_function(GC::Heap::the(), GC::captures(visibility_state, document), [](auto& visibility_state, auto& document) {
        document->update_the_visibility_state(visibility_state);
    }));
}

void ConnectionFromClient::reset_zoom(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().local_traversable()->reset_zoom();
}

void ConnectionFromClient::js_console_input(Web::PageId page_id, String js_source)
{
    auto page = this->page(page_id);
    if (!page.has_value())
        return;

    page->js_console_input(js_source);
}

void ConnectionFromClient::complete_js_console_input(Web::PageId page_id, u64 request_id, String input)
{
    auto page = this->page(page_id);
    auto completion = page.has_value() ? page->complete_js_console_input(input) : OptionalNone {};
    if (!completion.has_value()) {
        async_did_complete_js_console_input(page_id, request_id, OptionalNone {}, String {});
        return;
    }

    async_did_complete_js_console_input(page_id, request_id, move(completion->matches), move(completion->match_prop));
}

void ConnectionFromClient::run_javascript(Web::PageId page_id, String js_source)
{
    if (auto page = this->page(page_id); page.has_value())
        page->run_javascript(js_source);
}

void ConnectionFromClient::did_open_dialog_in_another_process(Web::PageId page_id, Web::Page::PendingDialog dialog, Utf16String message)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().did_open_dialog_in_another_process(dialog, message);
}

void ConnectionFromClient::alert_closed(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().alert_closed();
}

void ConnectionFromClient::before_unload_closed(Web::PageId page_id, bool accepted)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().before_unload_closed(accepted);
}

void ConnectionFromClient::confirm_closed(Web::PageId page_id, bool accepted)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().confirm_closed(accepted);
}

void ConnectionFromClient::prompt_closed(Web::PageId page_id, Optional<Utf16String> response)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().prompt_closed(move(response));
}

void ConnectionFromClient::color_picker_update(Web::PageId page_id, Optional<Color> picked_color, Web::HTML::ColorPickerUpdateState state)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().color_picker_update(picked_color, state);
}

void ConnectionFromClient::date_picker_closed(Web::PageId page_id, Optional<Utf16String> picked_value)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().date_picker_closed(move(picked_value));
}

void ConnectionFromClient::file_picker_closed(Web::PageId page_id, Vector<Web::HTML::SelectedFile> selected_files)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().file_picker_closed(selected_files);
}

void ConnectionFromClient::select_dropdown_closed(Web::PageId page_id, u64 request_id, Optional<u32> selected_item_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().select_dropdown_closed(request_id, selected_item_id);
}

void ConnectionFromClient::retrieved_clipboard_entries(Web::PageId page_id, u64 request_id, Optional<Vector<Web::Clipboard::SystemClipboardItem>> items)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().retrieved_clipboard_entries(request_id, move(items));
}

void ConnectionFromClient::set_spell_checking_available(Web::PageId page_id, bool available)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().set_spell_checking_available(available);
}

void ConnectionFromClient::did_check_spelling(Web::PageId page_id, u64 request_id, Vector<Web::SpellingError> errors)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().did_check_spelling(request_id, move(errors));
}

void ConnectionFromClient::set_writing_suggestions_available(Web::PageId page_id, bool available)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().set_writing_suggestions_available(available);
}

void ConnectionFromClient::did_get_writing_suggestion(Web::PageId page_id, u64 request_id, Optional<Web::WritingSuggestion> suggestion)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().did_get_writing_suggestion(request_id, move(suggestion));
}

void ConnectionFromClient::did_find_text_replacement(Web::PageId page_id, u64 request_id, Optional<Web::TextReplacement> replacement)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().did_find_text_replacement(request_id, move(replacement));
}

void ConnectionFromClient::request_translation_language_sample(Web::PageId page_id, u64 request_id)
{
    if (auto page = this->page(page_id); page.has_value())
        async_did_get_translation_language_sample(page_id, request_id, page->page().translation_language_sample());
}

void ConnectionFromClient::start_translation(Web::PageId page_id, String source_language, String target_language)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().start_translation(move(source_language), move(target_language));
}

void ConnectionFromClient::stop_translation(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().stop_translation();
}

void ConnectionFromClient::did_translate(Web::PageId page_id, Web::TranslatedUnit unit)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().did_translate(move(unit));
}

void ConnectionFromClient::replace_context_menu_misspelling(Web::PageId page_id, Utf16String replacement)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().replace_context_menu_misspelling(replacement);
}

void ConnectionFromClient::accept_spelling_word(Web::PageId page_id, Utf16String word)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().accept_spelling_word(word);
}

void ConnectionFromClient::forget_accepted_spelling_words(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().forget_accepted_spelling_words();
}

void ConnectionFromClient::did_complete_spelling_menu_action_for_testing(Web::PageId page_id, String menu)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().did_complete_spelling_menu_action_for_testing(move(menu));
}

void ConnectionFromClient::did_delete_all_cookies(Web::PageId page_id, u64 request_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->did_delete_all_cookies(request_id);
}

void ConnectionFromClient::copy_context_menu_image(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().copy_context_menu_image();
}

void ConnectionFromClient::toggle_media_play_state(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().toggle_media_play_state();
}

void ConnectionFromClient::toggle_media_mute_state(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().toggle_media_mute_state();
}

void ConnectionFromClient::toggle_media_loop_state(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().toggle_media_loop_state();
}

void ConnectionFromClient::toggle_media_statistics_state(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().toggle_media_statistics_state();
}

void ConnectionFromClient::set_media_playback_rate(Web::PageId page_id, double playback_rate)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().set_media_playback_rate(playback_rate);
}

void ConnectionFromClient::toggle_media_fullscreen_state(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().toggle_media_fullscreen_state();
}

void ConnectionFromClient::toggle_media_picture_in_picture_state(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().toggle_media_picture_in_picture_state();
}

void ConnectionFromClient::toggle_media_controls_state(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().toggle_media_controls_state();
}

void ConnectionFromClient::system_time_zone_changed()
{
    Web::Bindings::clear_javascript_system_time_zone_cache();
    Unicode::clear_system_time_zone_cache();
}

void ConnectionFromClient::set_system_font_family(String family)
{
    Web::Platform::FontPlugin::set_system_font_family(Utf16FlyString::from_utf8(family));
}

void ConnectionFromClient::set_gamepad_state_buffer(Web::Gamepad::GamepadStateBuffer gamepad_state_buffer)
{
    Web::Gamepad::GamepadRegistry::the().set_shared_state_buffer(move(gamepad_state_buffer));
}

void ConnectionFromClient::gamepad_connected(Web::Gamepad::GamepadDescription description)
{
    dispatch_gamepad_change_event(Web::Gamepad::GamepadConnectedEvent { move(description) });
    dispatch_changed_gamepad_states();
}

void ConnectionFromClient::gamepad_disconnected(Web::Gamepad::GamepadHandle handle)
{
    dispatch_gamepad_change_event(Web::Gamepad::GamepadDisconnectedEvent { handle });
}

void ConnectionFromClient::gamepad_states_changed()
{
    dispatch_changed_gamepad_states();
}

void ConnectionFromClient::dispatch_gamepad_change_event(Web::Gamepad::GamepadChangeEvent const& event)
{
    auto& registry = Web::Gamepad::GamepadRegistry::the();
    event.visit(
        [&](Web::Gamepad::GamepadConnectedEvent const& connected_event) {
            registry.gamepad_connected(connected_event.description);
            m_page_host->for_each_page([&](PageClient& page) {
                page.page().handle_gamepad_connected(connected_event.description);
            });
        },
        [&](Web::Gamepad::GamepadDisconnectedEvent const& disconnected_event) {
            registry.gamepad_disconnected(disconnected_event.handle);
            m_page_host->for_each_page([&](PageClient& page) {
                page.page().handle_gamepad_disconnected(disconnected_event.handle);
            });
        });
}

void ConnectionFromClient::dispatch_changed_gamepad_states()
{
    for (auto const& state : Web::Gamepad::GamepadRegistry::the().take_changed_shared_states()) {
        m_page_host->for_each_page([&](PageClient& page) {
            page.page().handle_gamepad_updated(state);
        });
    }
}

void ConnectionFromClient::pump_and_dispatch_gamepad_events()
{
    auto* test_connection = this->test_connection();
    if (!test_connection)
        return;

    auto response = test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::PumpGamepadEvents>();
    if (!response)
        return;
    for (auto const& event : response->take_events())
        dispatch_gamepad_change_event(event);
    dispatch_changed_gamepad_states();
}

void ConnectionFromClient::set_document_cookie_version_buffer(Web::PageId page_id, Core::AnonymousBuffer document_cookie_version_buffer)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().client().page_did_receive_document_cookie_version_buffer(move(document_cookie_version_buffer));
}

void ConnectionFromClient::set_document_cookie_version_index(Web::PageId page_id, i64 document_id, Core::SharedVersionIndex document_index)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().client().page_did_receive_document_cookie_version_index(document_id, document_index);
}

void ConnectionFromClient::cookies_changed(Web::PageId page_id, Web::HTML::CrossProcessId document_id, Vector<HTTP::Cookie::Cookie> cookies)
{
    if (auto page = this->page(page_id); page.has_value()) {
        // Cookie notifications can arrive after a process switch has made this page's traversable remote.
        if (!page->page().has_local_traversable())
            return;

        auto window = page->page().local_traversable()->active_window();
        if (!window)
            return;

        // Another document may have become active since the UI process chose the cookies for this one.
        if (window->associated_document().optional_id() != document_id)
            return;

        Web::CookieStore::process_cookie_changes(*window, cookies);
    }
}

void ConnectionFromClient::broadcast_channel_message(Web::HTML::BroadcastChannelMessage message)
{
    Web::HTML::deliver_broadcast_channel_message_locally(move(message));
}

void ConnectionFromClient::service_worker_job_settled(u64 request_id, Web::ServiceWorker::ServiceWorkerJobResult result)
{
    Web::ServiceWorker::service_worker_job_settled(request_id, move(result));
}

void ConnectionFromClient::service_worker_registration_lookup_finished(u64 request_id, Vector<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot> registrations)
{
    Web::ServiceWorker::service_worker_registration_lookup_finished(request_id, move(registrations));
}

void ConnectionFromClient::service_worker_registration_state_changed(u64 registration_id, Web::ServiceWorker::ServiceWorkerRegistrationSlot target, Optional<Web::ServiceWorker::ServiceWorkerDescriptor> source)
{
    Web::ServiceWorker::service_worker_registration_state_changed(registration_id, target, move(source));
}

void ConnectionFromClient::service_worker_update_found(u64 registration_id)
{
    Web::ServiceWorker::service_worker_update_found(registration_id);
}

void ConnectionFromClient::service_worker_registration_update_via_cache_changed(u64 registration_id, Web::ServiceWorker::ServiceWorkerUpdateViaCache update_via_cache)
{
    Web::ServiceWorker::service_worker_registration_update_via_cache_changed(registration_id, update_via_cache);
}

void ConnectionFromClient::service_worker_ready(u64 request_id, Web::ServiceWorker::ServiceWorkerRegistrationSnapshot registration)
{
    Web::ServiceWorker::service_worker_ready(request_id, move(registration));
}

void ConnectionFromClient::navigation_preload_settled(u64 request_id, Optional<Web::ServiceWorker::ServiceWorkerNavigationPreloadState> state)
{
    Web::ServiceWorker::navigation_preload_settled(request_id, state);
}

void ConnectionFromClient::cache_storage_operation_finished(u64 request_id, Web::ServiceWorker::CacheStorageResult result)
{
    Web::ServiceWorker::cache_storage_operation_finished(request_id, move(result));
}

void ConnectionFromClient::request_service_worker_client_snapshots(Web::PageId page_id, u64 gather_id, Vector<Web::HTML::EnvironmentId> client_ids)
{
    async_did_provide_service_worker_client_snapshots(page_id, gather_id, Web::ServiceWorker::service_worker_client_snapshots(client_ids));
}

void ConnectionFromClient::navigate_service_worker_client(Web::PageId page_id, u64 navigation_id, Web::HTML::EnvironmentId client_id, URL::URL url)
{
    Web::ServiceWorker::navigate_window_client(client_id, url, GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr<ConnectionFromClient>(), page_id, navigation_id), [](auto& weak_this, auto& page_id, auto& navigation_id, Optional<Web::ServiceWorker::ServiceWorkerJobError> error, Optional<Web::ServiceWorker::ServiceWorkerClientSnapshot> client, Optional<Utf16String> started_navigation_id) {
        if (auto connection = weak_this.strong_ref())
            connection->async_did_navigate_service_worker_client(page_id, navigation_id, error, move(client), move(started_navigation_id));
    }));
}

void ConnectionFromClient::service_worker_message_to_client(Web::HTML::EnvironmentId client_id, Web::ServiceWorker::ServiceWorkerDescriptor source, URL::Origin origin, Web::HTML::SerializedTransferRecord message)
{
    Web::ServiceWorker::service_worker_message_to_client(client_id, move(source), origin, move(message));
}

void ConnectionFromClient::service_worker_state_changed(Web::ServiceWorker::ServiceWorkerDescriptor worker)
{
    Web::ServiceWorker::service_worker_state_changed(move(worker));
}

void ConnectionFromClient::service_worker_controller_changed(Web::HTML::EnvironmentId client_id, Web::ServiceWorker::ServiceWorkerDescriptor controller)
{
    Web::ServiceWorker::service_worker_controller_changed(client_id, move(controller));
}

void ConnectionFromClient::service_worker_fetch_channel_ready(u64 request_id, bool should_skip_fetch_events, Optional<IPC::TransportHandle> handle)
{
    Web::ServiceWorker::service_worker_fetch_channel_ready(request_id, should_skip_fetch_events, move(handle));
}

void ConnectionFromClient::did_worker_agent_fail_loading_script(Web::HTML::WorkerAgentOwnerToken owner_token)
{
    Web::HTML::WorkerAgentParent::did_fail_loading_worker_script(owner_token);
}

void ConnectionFromClient::did_worker_agent_report_content_security_policy_violation(Web::HTML::WorkerAgentOwnerToken owner_token, u64 policy_index, String effective_directive, URL::URL resource)
{
    Web::HTML::WorkerAgentParent::did_report_content_security_policy_violation(owner_token, policy_index, move(effective_directive), move(resource));
}

void ConnectionFromClient::did_worker_agent_close(Web::HTML::WorkerAgentOwnerToken owner_token)
{
    Web::HTML::WorkerAgentParent::did_close_worker(owner_token);
}

void ConnectionFromClient::did_worker_agent_die(Web::HTML::WorkerAgentOwnerToken owner_token)
{
    Web::HTML::WorkerAgentParent::did_worker_agent_die(owner_token);
}

// https://html.spec.whatwg.org/multipage/speculative-loading.html#nav-traversal-ui:close-a-top-level-traversable
void ConnectionFromClient::request_close(Web::PageId page_id)
{
    // Browser user agents should offer users the ability to arbitrarily close any top-level traversable in their top-level traversable set.
    // For example, by clicking a "close tab" button.
    if (auto page = this->page(page_id); page.has_value()) {
        // NB: A close queued before a process switch can arrive after this page has stopped hosting the traversable.
        if (auto* traversable = as_if<Web::HTML::LocalTraversableNavigable>(page->page().top_level_traversable().ptr()))
            traversable->close_top_level_traversable();
        else
            discard_embedded_page(page_id);
    }
}

void ConnectionFromClient::request_close_without_prompting(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value()) {
        if (auto* traversable = as_if<Web::HTML::LocalTraversableNavigable>(page->page().top_level_traversable().ptr()))
            traversable->close_top_level_traversable(Web::HTML::LocalTraversableNavigable::PromptToUnload::No);
    }
}

void ConnectionFromClient::traversable_close_canceled(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value()) {
        if (auto* traversable = as_if<Web::HTML::LocalTraversableNavigable>(page->page().top_level_traversable().ptr()))
            traversable->did_cancel_close();
    }
}

void ConnectionFromClient::force_close(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value()) {
        // NB: A close queued before a process switch can arrive after this page has stopped hosting the traversable.
        if (auto* traversable = as_if<Web::HTML::LocalTraversableNavigable>(page->page().top_level_traversable().ptr()))
            traversable->close_top_level_traversable(Web::HTML::LocalTraversableNavigable::PromptToUnload::No);
        else
            discard_embedded_page(page_id);
    }
}

void ConnectionFromClient::exit_fullscreen(Web::PageId page_id)
{
    if (auto page = this->page(page_id); page.has_value()) {
        Web::HTML::TemporaryExecutionContext context(page->page().local_traversable()->active_document()->relevant_settings_object(), Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes);
        page->page().local_traversable()->active_document()->fully_exit_fullscreen();
    }
}

void ConnectionFromClient::set_has_picture_in_picture_support(Web::PageId page_id, bool has_support)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().picture_in_picture_controller().set_has_picture_in_picture_support(has_support);
}

void ConnectionFromClient::set_offers_to_trust_certificates(Web::PageId page_id, bool self_signed, bool invalid)
{
    if (auto page = this->page(page_id); page.has_value()) {
        page->page().set_offers_to_trust_self_signed_certificates(self_signed);
        page->page().set_offers_to_trust_invalid_certificates(invalid);
    }
}

void ConnectionFromClient::did_open_picture_in_picture_window(Web::PageId page_id, Gfx::IntSize window_size)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().picture_in_picture_controller().did_open_window(window_size);
}

void ConnectionFromClient::picture_in_picture_window_did_resize(Web::PageId page_id, Gfx::IntSize window_size)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().picture_in_picture_controller().window_did_resize(window_size);
}

void ConnectionFromClient::picture_in_picture_window_did_close(Web::PageId page_id, bool pause_video)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().picture_in_picture_controller().window_did_close(pause_video);
}

void ConnectionFromClient::set_picture_in_picture_window_controls_in_use(Web::PageId page_id, bool in_use)
{
    if (auto page = this->page(page_id); page.has_value())
        page->page().set_picture_in_picture_window_controls_in_use(in_use);
}

}
