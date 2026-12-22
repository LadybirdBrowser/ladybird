/*
 * Copyright (c) 2018-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2022, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/Queue.h>
#include <AK/RefPtr.h>
#include <AK/SourceLocation.h>
#include <LibCompositing/Types.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibGC/Root.h>
#include <LibIPC/ConnectionFromClient.h>
#include <LibJS/Forward.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/SessionHistoryEntry.h>
#include <LibWeb/IndexedDB/IndexedDBClient.h>
#include <LibWeb/Loader/FileRequest.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Platform/Timer.h>
#include <LibWeb/StorageAPI/StorageAreaMirrorClient.h>
#include <LibWebCommon/Bindings/Navigation.h>
#include <LibWebCommon/Bindings/NavigationType.h>
#include <LibWebCommon/CSS/PreferredColorScheme.h>
#include <LibWebCommon/CSS/PreferredContrast.h>
#include <LibWebCommon/CSS/PreferredMotion.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Directive.h>
#include <LibWebCommon/Forward.h>
#include <LibWebCommon/Gamepad/GamepadSnapshot.h>
#include <LibWebCommon/Gamepad/GamepadStateBuffer.h>
#include <LibWebCommon/HTML/AutoplayPolicy.h>
#include <LibWebCommon/HTML/WorkerAgentTypes.h>
#include <LibWebCommon/Page/EventResult.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebCommon/Page/QueuedInputEvent.h>
#include <LibWebCommon/Page/ViewportIsFullscreen.h>
#include <LibWebCommon/WebView/DOMNodeProperties.h>
#include <LibWebCommon/WebView/Debugger.h>
#include <LibWebCommon/WebView/Geolocation.h>
#include <LibWebCommon/WebView/PageInfo.h>
#include <WebContent/Forward.h>
#include <WebContent/WebContentClientEndpoint.h>
#include <WebContent/WebContentServerEndpoint.h>

namespace WebContent {

class ConnectionFromClient final
    : public IPC::ConnectionFromClient<WebContentClientEndpoint, WebContentServerEndpoint>
    , public Web::StorageAPI::StorageAreaMirrorClient
    , public Web::IndexedDB::IndexedDBClient {
    C_OBJECT(ConnectionFromClient);

    friend class TestConnection;

public:
    ~ConnectionFromClient() override;

    virtual void die() override;

    void request_file(Web::PageId page_id, Web::FileRequest);
    void request_extension_resource(Web::PageId page_id, URL::URL const&, StringView method, Optional<Web::HTML::CrossProcessId> client_document_id, bool has_origin_of_url_unlike_client, Optional<URL::URL> const& document_url, Optional<URL::URL> const& url_that_redirected, StringView web_request_type, Web::PageClient::ExtensionResourceCallback);
    void drop_requested_extension_resources(Web::PageId page_id);
    void request_file_for_webdriver(Web::PageId page_id, u64 command_id, Web::FileRequest);

    PageHost& page_host() { return *m_page_host; }
    PageHost const& page_host() const { return *m_page_host; }
    Web::Compositor::CompositorConnection* compositor_process_connection() const;
    Web::Compositor::CompositorConnection* wait_for_first_compositor_process_connection();
    void did_destroy_compositor_context(Web::CompositorContextId);

    Function<void(IPC::TransportHandle const&, Optional<int> client_id, Optional<Utf16String> const& top_level_site)> on_request_server_connection;

    // Asks the Browser to spawn this process's MediaServer if it has none, and to connect a client to it.
    ErrorOr<IPC::TransportHandle> request_media_server_transport_handle();
    ErrorOr<NonnullOwnPtr<IPC::Transport>> request_audio_server_transport();
    ErrorOr<IPC::TransportHandle> request_audio_server_transport_handle();
    ErrorOr<NonnullOwnPtr<IPC::Transport>> request_camera_server_transport();
    // The transport to this process's ScreenCaptureServer, which the client of display capture sessions talks to it over.
    // A server hands it out once, so the client keeps it for as long as the server lives.
    ErrorOr<IPC::TransportHandle> request_screen_capture_server_transport_handle();
    ErrorOr<NonnullOwnPtr<IPC::Transport>> request_webrtc_client_transport();
    ErrorOr<NonnullOwnPtr<IPC::Transport>> request_image_decoder_transport();

    // Null outside test mode: the UI process connects the test endpoint only when it runs tests.
    TestConnection* test_connection();

    Queue<Web::QueuedInputEvent>& input_event_queue() { return m_input_event_queue; }
    void finish_key_events_for_closed_page(Web::PageId);
    void update_input_method_state(Web::PageId page_id);

    void pump_and_dispatch_gamepad_events();

private:
    ConnectionFromClient(NonnullOwnPtr<IPC::Transport>, bool enable_test_mode);

    Optional<PageClient&> page(Web::PageId index, SourceLocation = SourceLocation::current());
    Optional<PageClient const&> page(Web::PageId index, SourceLocation = SourceLocation::current()) const;

    virtual void set_font_service(IPC::TransportHandle, IPC::File catalog, u64 catalog_size, u64 generation) override;
    virtual void release_memory() override;
    virtual void initialize(Web::PageId initial_page_id, Vector<Web::HTML::RemoteNavigableDescriptor> remote_navigables, Web::HTML::CrossProcessId root_navigable_id, Web::HTML::CrossProcessIdAllocator cross_process_id_allocator, Web::HTML::RendererSeed renderer_seed, Web::HTML::SessionHistoryEntryDescriptor initial_history_entry, Web::HTML::CrossProcessId initial_document_id, Web::HTML::EnvironmentId initial_environment_id, Web::HTML::VisibilityState system_visibility_state) override;
    virtual void create_top_level_page(Web::PageId page_id, Web::HTML::CrossProcessId root_navigable_id, Web::HTML::SessionHistoryEntryDescriptor initial_history_entry, Web::HTML::CrossProcessId initial_document_id, Web::HTML::EnvironmentId initial_environment_id, Web::HTML::VisibilityState system_visibility_state) override;
    virtual void create_representing_page(Web::PageId page_id, Vector<Web::HTML::RemoteNavigableDescriptor> remote_navigables) override;
    virtual void create_embedded_page(Web::PageId page_id, Vector<Web::HTML::RemoteNavigableDescriptor> remote_navigables, Web::HTML::CrossProcessId root_navigable_id, Web::HTML::SessionHistoryEntryDescriptor initial_history_entry, Web::HTML::VisibilityState system_visibility_state) override;
    virtual void continue_history_navigation_population(Web::PageId page_id, Web::HTML::CrossProcessId operation_id, Web::HTML::NavigationPopulation) override;
    virtual void populate_history_entry_document(Web::PageId page_id, Web::HTML::CrossProcessId operation_id, Web::HTML::SessionHistoryEntryDescriptor target_entry, Optional<Web::Bindings::NavigationType>, bool ongoing_navigation_is_traversal, Web::HTML::NavigationPopulation) override;
    virtual void media_session_action(Web::PageId page_id, Web::Bindings::MediaSessionAction action, Optional<double> seek_offset, Optional<double> seek_time, Optional<bool> fast_seek) override;
    virtual void insert_remote_navigable(Web::PageId page_id, Web::HTML::RemoteNavigableDescriptor) override;
    virtual void remove_remote_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id) override;
    virtual void update_remote_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::ReplicatedNavigableState) override;
    virtual void content_navigable_completely_finished_loading(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id) override;
    virtual void update_local_root_container_state(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::ReplicatedContainerState) override;
    virtual void close_server() override;
    virtual void start_worker_thread(IPC::TransportHandle worker_transport, Web::HTML::AgentType agent_type) override;
    virtual Messages::WebContentServer::GetWindowHandleResponse get_window_handle(Web::PageId page_id) override;
    virtual void set_window_handle(Web::PageId page_id, String handle) override;
    virtual void run_webdriver_command(Web::PageId page_id, u64 command_id, Optional<Web::HTML::CrossProcessId> navigable_id, String name, JsonValue payload, Vector<String> arguments, Optional<Compositing::ScreenshotRequestId> screenshot_request_id, IPC::Reply<Web::WebDriver::Response> reply) override;
    virtual void run_webdriver_bidi_command(Web::PageId page_id, u64 command_id, Web::HTML::CrossProcessId navigable_id, String method, JsonValue params, Optional<Compositing::ScreenshotRequestId> screenshot_request_id, IPC::Reply<Web::WebDriver::Response> reply) override;
    virtual void set_webdriver_bidi_session_state(Web::WebDriver::BiDiSessionState state) override;
    virtual void resolve_webdriver_bidi_network_interception(Web::Fetch::Infrastructure::FetchControllerToken controller, Web::Fetch::Engine::ContinuationId continuation, Web::Fetch::Engine::NetworkDecision decision, IPC::Reply<bool> reply) override;
    virtual void set_webdriver_session_config(Web::PageId page_id, Web::WebDriver::UserPromptHandler user_prompt_handler, Web::WebDriver::PageLoadStrategy page_load_strategy, bool strict_file_interactability, JsonValue timeouts) override;
    virtual void run_webdriver_user_prompt_handling(Web::PageId page_id, IPC::Reply<Web::WebDriver::Response> reply) override;
    virtual void did_handle_webdriver_mouse_event(Web::PageId page_id, u64 request_id) override;
    virtual void connect_to_web_ui(Web::PageId page_id, IPC::TransportHandle handle) override;
    virtual void connect_to_request_server(IPC::TransportHandle handle, int client_id, Optional<Utf16String> top_level_site) override;
    virtual void media_server_connection_ready(Optional<IPC::TransportHandle> handle) override;
    virtual void connect_to_test_endpoint(IPC::TransportHandle handle) override;
    virtual void disconnect_from_image_decoder() override;
    virtual void connect_to_compositor_process(IPC::TransportHandle handle, IPC::TransportHandle render_clock_handle, u64 last_keyboard_dispatch_id) override;
    virtual void set_site_compatibility_data(JsonValue data) override;
    virtual void set_permission_snapshot(Web::Permissions::PermissionSnapshot snapshot) override;
    virtual void compositor_process_reconnected() override;
    virtual void update_system_theme(Web::PageId page_id, Core::AnonymousBuffer) override;
    virtual void update_screen_rects(Web::PageId page_id, Vector<Web::DevicePixelRect>, Vector<Web::DevicePixelRect>, u32) override;
    virtual void populate_navigation(Web::PageId page_id, Web::HTML::NavigationPopulation) override;
    virtual void stop_loading(Web::PageId page_id) override;
    virtual void set_ongoing_navigation(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Utf16String navigation_id) override;
    virtual void adopt_held_navigation(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Utf16String navigation_id) override;
    virtual void navigate_to_a_fragment(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, URL::URL url, Web::HTML::HistoryHandlingBehavior, Web::HTML::UserNavigationInvolvement, Utf16String navigation_id) override;
    virtual void navigate_to_a_javascript_url(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, URL::URL url, Web::HTML::HistoryHandlingBehavior, URL::Origin initiator_origin, Web::HTML::NavigationSourceSnapshot source_snapshot_params, Web::HTML::UserNavigationInvolvement, Web::ContentSecurityPolicy::Directives::Directive::NavigationType csp_navigation_type, Utf16String navigation_id) override;
    virtual void navigation_ended(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Utf16String navigation_id) override;
    virtual void navigation_params_creation_started(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Utf16String navigation_id) override;
    virtual void clear_pending_resource_timing_start_time_of_container(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Utf16String navigation_id) override;
    virtual void deliver_posted_message(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::MessageDescriptor) override;
    virtual void report_violation_of_environment(Web::PageId page_id, Web::HTML::EnvironmentId environment_id, u64 policy_index, Web::ContentSecurityPolicy::RemoteViolationDirective, URL::URL resource) override;
    virtual void report_navigation_response_violation(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::ContentSecurityPolicy::SerializedPolicy policy, Utf16String directive, URL::URL resource) override;
    virtual void take_text_directive_user_activation(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, IPC::Reply<bool> reply) override;
    virtual void close_traversable_from_script(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id) override;
    virtual void run_focusing_steps_for_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::FocusTrigger) override;
    virtual void navigate_focus_sequentially_into_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, bool forward) override;
    virtual void navigate_focus_sequentially_from_container_of(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, bool forward) override;
    virtual void focus_window_of_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id) override;
    virtual void set_opener_of_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId opener_navigable_id) override;
    virtual void begin_hosting_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::SessionHistoryEntryDescriptor, Web::HTML::VisibilityState) override;
    virtual void discard_provisional_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id) override;
    virtual void stop_hosting_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::ReplicatedNavigableState) override;
    virtual void set_hosted_root_viewport(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::DevicePixelSize, Web::DevicePixelRect viewport_intersection, double device_pixel_ratio) override;
    virtual void set_rendering_stats_displayed(Web::PageId, Web::HTML::CrossProcessId, bool) override;
    virtual void run_beforeunload_check(Web::PageId page_id, Web::HTML::CrossProcessId check_id, Vector<Web::HTML::CrossProcessId> document_ids, Optional<Utf16String> navigation_id, Optional<Web::HTML::SessionHistoryEntryDescriptor> target_entry, Optional<Web::HTML::UserNavigationInvolvement> user_involvement_for_navigate_event, Web::HTML::UnloadPromptShown unload_prompt_shown) override;
    virtual void discard_embedded_page(Web::PageId page_id) override;
    virtual void queue_navigation_api_state_clear_task(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id) override;
    virtual void run_changing_navigable_history_job(Web::PageId page_id, Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::SessionHistoryEntryDescriptor target_entry, Web::HTML::UserNavigationInvolvement user_involvement, Optional<Web::Bindings::NavigationType> navigation_type, Optional<Utf16String> finalized_navigation_id, bool ongoing_navigation_is_traversal, Web::HTML::HistoryStepPopulation population) override;
    virtual void clear_ongoing_history_traversal(Web::PageId page_id, Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id) override;
    virtual void apply_changing_navigable_continuation(Web::PageId page_id, Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::SessionHistoryEntryIdentity target_entry, u64 script_history_length, u64 script_history_index, Vector<Web::HTML::SessionHistoryEntryDescriptor> entries_for_navigation_api, Web::HTML::HistoryEntryUpdates updates, bool hold_parser_start) override;
    virtual void unload_displayed_document_and_apply_changing_navigable_continuation(Web::PageId page_id, Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::SessionHistoryEntryIdentity target_entry, u64 script_history_length, u64 script_history_index, Vector<Web::HTML::SessionHistoryEntryDescriptor> entries_for_navigation_api, Web::HTML::HistoryEntryUpdates updates, bool hold_parser_start) override;
    virtual void release_held_parser_start(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId document_id) override;
    virtual void run_descendant_unload_task(Web::PageId page_id, Web::HTML::CrossProcessId unload_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::ChildNavigableDestruction, Web::HTML::StopHostingAfterUnload) override;
    virtual void continue_child_navigable_destruction(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id) override;
    virtual void abort_navigable_document(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id) override;
    virtual void unfullscreen_navigable_document(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id) override;
    virtual void fullscreen_navigable_container(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId requesting_navigable_id, Web::Fullscreen::RequestType request_type) override;
    virtual void container_fullscreen_complete(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id) override;
    virtual void unfullscreen_navigable_container(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id) override;
    virtual void container_unfullscreen_complete(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id) override;
    virtual void run_traversable_close_unload_task(Web::PageId page_id) override;
    virtual void update_nonchanging_navigable_history_state(Web::PageId page_id, Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, u64 script_history_length, u64 script_history_index) override;
    virtual void complete_history_operation(Web::PageId page_id, Web::HTML::CrossProcessId operation_id, Web::HistoryOperationOutcome outcome, Optional<i32> target_entry_step, u64 session_history_entry_count) override;
    virtual void set_viewport(Web::PageId page_id, Web::DevicePixelSize, double device_pixel_ratio, Web::ViewportIsFullscreen is_fullscreen) override;
    virtual void set_viewport_is_fullscreen(Web::PageId page_id, Web::ViewportIsFullscreen is_fullscreen) override;
    virtual void deny_fullscreen_window(Web::PageId page_id) override;
    virtual void answer_pointer_lock_request(Web::PageId page_id, Web::PointerLockResponse response) override;
    virtual void end_middle_button_scroll_for_press(Web::PageId page_id, u64 input_event_id) override;
    virtual void take_pointer_lock(Web::PageId page_id) override;
    virtual void key_event(Web::PageId page_id, Web::KeyEvent, u64 dispatch_id, bool wait_for_keyboard_scroll) override;
    virtual void dispatch_key_event_without_scrolling(Web::PageId page_id, u64 dispatch_id) override;
    virtual void mouse_event(Web::PageId page_id, Optional<Web::HTML::CrossProcessId> navigable_id, Web::MouseEvent, u64 after_keyboard_dispatch_id) override;
    virtual void update_hover_in_hosted_root(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Optional<Web::CSSPixelPoint> position, Web::CSSPixelPoint screen_position, u32 buttons, u32 modifiers) override;
    virtual void drag_event(Web::PageId page_id, Web::DragEvent, u64 after_keyboard_dispatch_id) override;
    virtual void pinch_event(Web::PageId page_id, Optional<Web::HTML::CrossProcessId> navigable_id, Web::PinchEvent, u64 after_keyboard_dispatch_id) override;
    virtual void debug_request(Web::PageId page_id, ByteString, ByteString) override;
    virtual void get_source(Web::PageId page_id) override;
    virtual void inspect_dom_tree(Web::PageId page_id, IPC::Reply<String> reply) override;
    virtual void inspect_storage(Web::PageId page_id, Web::StorageAPI::StorageEndpointType storage_endpoint, IPC::Reply<JsonValue> reply) override;
    // Web::StorageAPI::StorageAreaMirrorClient: the mirrors' link to the browser process, which owns the storage.
    virtual Web::StorageAPI::StorageAreaConnection connect_to_storage_area(Web::PageId, Web::StorageAPI::StorageEndpointType, Web::HTML::EnvironmentId const&) override;
    virtual void disconnect_from_storage_area(Web::StorageAPI::StorageAreaId) override;
    virtual void set_storage_item(Web::StorageAPI::StorageAreaId, Utf16String const& key, Utf16String const& value, String const& document_url) override;
    virtual void remove_storage_item(Web::StorageAPI::StorageAreaId, Utf16String const& key, String const& document_url) override;
    virtual void clear_storage_area(Web::StorageAPI::StorageAreaId, String const& document_url) override;

    virtual void storage_area_changed(Web::StorageAPI::StorageAreaId area_id, Optional<Utf16String> key, Optional<Utf16String> old_value, Optional<Utf16String> new_value, String url) override;
    virtual void storage_area_write_acknowledged(Web::StorageAPI::StorageAreaId area_id) override;
    virtual void storage_area_write_refused(Web::StorageAPI::StorageAreaId area_id, Vector<Utf16String> keys, Vector<Utf16String> values) override;
    virtual void storage_area_write_failed(Web::StorageAPI::StorageAreaId area_id) override;
    virtual void storage_area_reset(Web::StorageAPI::StorageAreaId area_id, Vector<Utf16String> keys, Vector<Utf16String> values) override;

    virtual Optional<u64> connect_to_indexed_db(Web::PageId, Web::HTML::EnvironmentId const&) override;
    virtual void indexed_db_request(u64 client_id, ReadonlyBytes request) override;
    virtual void disconnect_from_indexed_db(u64 client_id) override;
    virtual ByteBuffer inspect_indexed_db(u64 client_id, ReadonlyBytes inspection) override;
    virtual void indexed_db_events(u64 client_id, ByteBuffer events) override;
    virtual void inspect_dom_node(Web::PageId page_id, WebView::DOMNodeProperties::Type, Web::UniqueNodeID node_id, Optional<Web::CSS::PseudoElement> pseudo_element, JsonValue options, IPC::Reply<JsonValue> reply) override;
    virtual void inspect_grid_layouts(Web::PageId page_id, Web::UniqueNodeID root_node_id, IPC::Reply<JsonValue> reply) override;
    virtual void inspect_current_grid(Web::PageId page_id, Web::UniqueNodeID node_id, IPC::Reply<JsonValue> reply) override;
    virtual void inspect_current_flexbox(Web::PageId page_id, Web::UniqueNodeID node_id, bool only_look_at_parents, IPC::Reply<JsonValue> reply) override;
    virtual void inspect_indexed_database_storage(Web::PageId page_id, IPC::Reply<JsonValue> reply) override;
    virtual void inspect_indexed_database_objects(Web::PageId page_id, String host, JsonValue names, JsonValue options, IPC::Reply<JsonValue> reply) override;
    virtual void delete_indexed_database(Web::PageId page_id, String host, String name, IPC::Reply<JsonValue> reply) override;
    virtual void clear_indexed_database_object_store(Web::PageId page_id, String host, String name, IPC::Reply<JsonValue> reply) override;
    virtual void delete_indexed_database_record(Web::PageId page_id, String host, String name, IPC::Reply<JsonValue> reply) override;
    virtual void clear_inspected_dom_node(Web::PageId page_id) override;
    virtual void highlight_dom_node(Web::PageId page_id, Web::UniqueNodeID node_id, Optional<Web::CSS::PseudoElement> pseudo_element) override;
    virtual void highlight_flexbox(Web::PageId page_id, Web::UniqueNodeID node_id, JsonValue options) override;
    virtual void clear_flexbox_highlight(Web::PageId page_id, Web::UniqueNodeID node_id) override;
    virtual void highlight_grid(Web::PageId page_id, Web::UniqueNodeID node_id, JsonValue options) override;
    virtual void clear_grid_highlight(Web::PageId page_id, Web::UniqueNodeID node_id) override;
    virtual void inspect_accessibility_tree(Web::PageId page_id, IPC::Reply<String> reply) override;
    virtual void request_accessibility_tree(Web::PageId page_id) override;
    virtual void perform_accessibility_action(Web::PageId page_id, i64 node_id, String action, WebView::AccessibilityActionValue value) override;
    virtual void get_node_id_at_position(Web::PageId page_id, Web::DevicePixelPoint position, IPC::Reply<Web::UniqueNodeID> reply) override;

    virtual void list_style_sheets(Web::PageId page_id, IPC::Reply<Vector<Web::CSS::StyleSheetIdentifier>> reply) override;
    virtual void request_style_sheet_source(Web::PageId page_id, Web::CSS::StyleSheetIdentifier identifier, IPC::Reply<Utf16String> reply) override;
    virtual void list_devtools_sources(Web::PageId page_id, IPC::Reply<Vector<Web::HTML::ScriptRegistryDescription>> reply) override;
    virtual void request_devtools_source(Web::PageId page_id, Web::HTML::ScriptRegistry::Identifier source_id, IPC::Reply<Optional<Web::HTML::ScriptRegistryContent>> reply) override;
    virtual void attach_debugger(Web::PageId page_id) override;
    virtual void configure_debugger(Web::PageId page_id, WebView::DebuggerConfiguration) override;
    virtual void detach_debugger(Web::PageId page_id) override;
    virtual void interrupt_debugger(Web::PageId page_id) override;
    virtual void resume_debugger(Web::PageId page_id, WebView::DebuggerResumeMode) override;
    virtual void update_debugger_blackboxing(Web::PageId page_id, Utf16String, Vector<WebView::DebuggerBlackboxRange>, WebView::DebuggerBlackboxingOperation) override;
    virtual void set_debugger_breakpoint(Web::PageId page_id, WebView::DebuggerBreakpointLocation, WebView::DebuggerBreakpointOptions, IPC::Reply<bool> reply) override;
    virtual void remove_debugger_breakpoint(Web::PageId page_id, WebView::DebuggerBreakpointLocation, IPC::Reply<bool> reply) override;
    virtual void get_debugger_environments(Web::PageId page_id, u64 frame_id, IPC::Reply<Optional<String>, Vector<WebView::DebuggerEnvironment>> reply) override;
    virtual void evaluate_javascript_in_debugger_frame(Web::PageId page_id, u64 frame_id, Utf16String source_text, IPC::Reply<Optional<String>, WebView::DebuggerEvaluationResult> reply) override;
    virtual void get_debugger_object_properties(Web::PageId page_id, u64 object_id, WebView::DebuggerObjectScope scope, IPC::Reply<Optional<String>, WebView::DebuggerObjectProperties> reply) override;
    virtual void get_debugger_source_positions(Web::PageId page_id, Web::HTML::ScriptRegistry::Identifier, IPC::Reply<Vector<WebView::DebuggerSourcePosition>> reply) override;
    virtual void resolve_dom_node_url(Web::PageId page_id, Optional<Web::UniqueNodeID> node_id, String url, IPC::Reply<String> reply) override;
    virtual void complete_js_console_input(Web::PageId page_id, String input, IPC::Reply<Optional<Vector<String>>, String> reply) override;

    virtual void set_listen_for_dom_mutations(Web::PageId page_id, bool) override;
    virtual void set_has_devtools_client(Web::PageId page_id, bool has_devtools_client) override;
    virtual void save_session_history_entry_states(Web::PageId page_id, IPC::Reply<> reply) override;
    virtual void start_sending_console_output(Web::PageId page_id, bool messages, bool errors) override;
    virtual void log_console_warning(Web::PageId page_id, Web::HTML::CrossProcessId document_id, String message) override;
    virtual void get_dom_node_inner_html(Web::PageId page_id, Web::UniqueNodeID node_id, IPC::Reply<String> reply) override;
    virtual void get_dom_node_outer_html(Web::PageId page_id, Web::UniqueNodeID node_id, IPC::Reply<String> reply) override;
    virtual void set_dom_node_outer_html(Web::PageId page_id, Web::UniqueNodeID node_id, String html, IPC::Reply<Optional<Web::UniqueNodeID>> reply) override;
    virtual void set_dom_node_text(Web::PageId page_id, Web::UniqueNodeID node_id, String text, IPC::Reply<Optional<Web::UniqueNodeID>> reply) override;
    virtual void set_dom_node_tag(Web::PageId page_id, Web::UniqueNodeID node_id, Utf16FlyString name, IPC::Reply<Optional<Web::UniqueNodeID>> reply) override;
    virtual void add_dom_node_attributes(Web::PageId page_id, Web::UniqueNodeID node_id, Vector<WebView::Attribute> attributes, IPC::Reply<Optional<Web::UniqueNodeID>> reply) override;
    virtual void replace_dom_node_attribute(Web::PageId page_id, Web::UniqueNodeID node_id, Utf16FlyString name, Vector<WebView::Attribute> replacement_attributes, IPC::Reply<Optional<Web::UniqueNodeID>> reply) override;
    virtual void create_child_element(Web::PageId page_id, Web::UniqueNodeID node_id, IPC::Reply<Optional<Web::UniqueNodeID>> reply) override;
    virtual void insert_dom_node_before(Web::PageId page_id, Web::UniqueNodeID node_id, Web::UniqueNodeID parent_node_id, Optional<Web::UniqueNodeID> sibling_node_id, IPC::Reply<Optional<Web::UniqueNodeID>> reply) override;
    virtual void clone_dom_node(Web::PageId page_id, Web::UniqueNodeID node_id, IPC::Reply<Optional<Web::UniqueNodeID>> reply) override;
    virtual void remove_dom_node(Web::PageId page_id, Web::UniqueNodeID node_id, IPC::Reply<Optional<Web::UniqueNodeID>> reply) override;

    virtual void set_content_blocking_policy(Web::PageId page_id, bool enabled, Vector<String> disabled_sites) override;
    virtual void set_content_blockers(Optional<IPC::File> compiled_rules, u64 compiled_rules_size) override;
    virtual void set_urls_that_extensions_observe(Vector<String> patterns) override;

    virtual void set_force_dark_settings(Web::PageId page_id, bool enabled, HashMap<String, bool> per_host) override;
    virtual void set_force_dark_for_local_roots(Web::PageId page_id, bool enabled) override;
    virtual void set_autoplay_settings(Web::PageId page_id, Web::HTML::AutoplayPolicy policy, OrderedHashMap<String, Web::HTML::AutoplayPolicy> site_policies) override;
    virtual void set_preferred_color_scheme(Web::PageId page_id, Web::CSS::PreferredColorScheme) override;
    virtual void set_preferred_contrast(Web::PageId page_id, Web::CSS::PreferredContrast) override;
    virtual void set_preferred_motion(Web::PageId page_id, Web::CSS::PreferredMotion) override;
    virtual void set_preferred_languages(Web::PageId page_id, Vector<String>) override;
    virtual void set_browsing_behavior(Web::PageId page_id, WebView::BrowsingBehavior) override;
    virtual void set_enable_global_privacy_control(Web::PageId page_id, bool) override;
    virtual void set_network_prediction_enabled(Web::PageId page_id, bool) override;
    virtual void set_spell_checking_available(Web::PageId page_id, bool available) override;
    virtual void set_writing_suggestions_available(Web::PageId page_id, bool available) override;
    virtual void set_geolocation_emulated_position(Web::PageId page_id, WebView::GeolocationPositionData, Optional<u16> error_code) override;
    virtual void geolocation_position_response(Web::PageId page_id, u64 request_id, WebView::GeolocationPositionData, Optional<u16> error_code) override;
    virtual void permission_request_completed(Web::PageId page_id, u64 request_id, Web::Permissions::EffectiveState state) override;
    virtual void display_capture_granted(Web::PageId page_id, u64 request_id, ScreenCapture::DisplayCaptureGrant grant) override;
    virtual void display_capture_denied(Web::PageId page_id, u64 request_id, ScreenCapture::DisplayCaptureDenial denial) override;
    virtual void did_answer_extension_popup_request_for_testing(Web::PageId page_id, u64 request_id, String answer) override;
    virtual void notification_shown(Web::PageId page_id, u64 notification_id) override;
    virtual void notification_show_failed(Web::PageId page_id, u64 notification_id) override;
    virtual void notification_clicked(Web::PageId page_id, u64 notification_id) override;
    virtual void notification_closed(Web::PageId page_id, u64 notification_id, bool by_user) override;
    virtual void make_credential_completed(Web::PageId page_id, u64 request_id, Web::WebAuthentication::MakeCredentialResult result) override;
    virtual void get_assertion_completed(Web::PageId page_id, u64 request_id, Web::WebAuthentication::GetAssertionResult result) override;
    virtual void set_has_focus(Web::PageId page_id, bool) override;
    virtual void set_focused_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id) override;
    virtual void consume_user_activation(Web::PageId page_id, Web::HTML::UserActivationConsumption) override;
    virtual void notify_about_user_activation(Web::PageId page_id, Web::HTML::CrossProcessId document_id) override;
    virtual void set_top_level_traversable_is_closable_by_script(Web::PageId page_id, bool) override;
    virtual void set_page_is_never_rendered(Web::PageId page_id, bool) override;
    virtual void set_extension_view(Web::PageId page_id, Web::WebExtensions::ExtensionViewType, Optional<u64> tab_id, Optional<u64> window_id) override;
    virtual void set_zoom_level(Web::PageId page_id, double zoom_level) override;
    virtual void set_maximum_frames_per_second(Web::PageId page_id, double) override;
    virtual void set_screen_shows_high_dynamic_range(Web::PageId page_id, bool) override;
    virtual void set_frame_rate_capped(Web::PageId page_id, bool) override;
    virtual void set_window_position(Web::PageId page_id, Web::DevicePixelPoint) override;
    virtual void set_window_size(Web::PageId page_id, Web::DevicePixelSize) override;
    virtual void did_complete_window_rect_request(Web::PageId page_id, u64 completion_id) override;
    virtual void handle_file_return(Web::PageId page_id, i32 error, Optional<IPC::File> file, i32 request_id) override;
    virtual void handle_extension_resource_return(Web::PageId page_id, i32 request_id, Optional<ByteBuffer> data, Vector<HTTP::Header> response_headers) override;
    virtual void set_hosted_extension(String uuid, String bootstrap_json) override;
    virtual void extension_did_unload(u64 extension_load_serial, bool hosted) override;
    virtual void deliver_extension_api_response(Web::PageId page_id, Web::HTML::CrossProcessId document_id, Optional<String> content_script_extension_uuid, u64 request_id, Optional<String> error, Optional<String> result_json) override;
    virtual void deliver_extension_event(Web::PageId page_id, Web::HTML::CrossProcessId document_id, Optional<String> content_script_extension_uuid, u64 token, String event_name, String arguments_json) override;
    virtual void deliver_extension_web_request_event(Web::PageId page_id, Web::HTML::CrossProcessId document_id, u64 token, String event_name, String arguments_json, bool is_request_of_this_process) override;
    virtual void deliver_extension_response_filter_data(Web::PageId page_id, Web::HTML::CrossProcessId document_id, u64 filter_id, ByteBuffer data) override;
    virtual void end_extension_response_filter(Web::PageId page_id, Web::HTML::CrossProcessId document_id, u64 filter_id, Optional<String> error) override;
    virtual void check_responsiveness(Web::PageId page_id, IPC::Reply<> reply) override;
    virtual void retire_extension_event(Web::PageId page_id, Web::HTML::CrossProcessId document_id, Optional<String> content_script_extension_uuid, u64 token) override;
    virtual void inject_extension_content(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId document_id, u64 token, Web::WebExtensions::ContentInjection injection) override;
    virtual void cancel_extension_content_injections(Web::PageId page_id, String extension_uuid, u64 extension_load_serial) override;
    virtual void blob_url_entry_removed(Utf16String url) override;
    virtual void did_delete_all_cookies(Web::PageId page_id, u64 request_id) override;
    virtual void set_system_visibility_state(Web::PageId page_id, Web::HTML::VisibilityState) override;
    virtual void set_browsing_context_group(Web::PageId page_id, u64 browsing_context_group_id) override;
    virtual void update_visibility_state(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::VisibilityState) override;
    virtual void reset_zoom(Web::PageId page_id) override;

    virtual void js_console_input(Web::PageId page_id, String, IPC::Reply<WebView::DebuggerValue> reply) override;
    virtual void run_javascript(Web::PageId page_id, String) override;

    virtual void did_open_dialog_in_another_process(Web::PageId page_id, Web::Page::PendingDialog dialog, Utf16String message) override;
    virtual void alert_closed(Web::PageId page_id) override;
    virtual void before_unload_closed(Web::PageId page_id, bool accepted) override;
    virtual void confirm_closed(Web::PageId page_id, bool accepted) override;
    virtual void prompt_closed(Web::PageId page_id, Optional<Utf16String> response) override;
    virtual void color_picker_update(Web::PageId page_id, Optional<Color> picked_color, Web::HTML::ColorPickerUpdateState state) override;
    virtual void date_picker_closed(Web::PageId page_id, Optional<Utf16String> picked_value) override;
    virtual void file_picker_closed(Web::PageId page_id, Vector<Web::HTML::SelectedFile> selected_files) override;
    virtual void select_dropdown_closed(Web::PageId page_id, u64 request_id, Optional<u32> selected_item_id) override;

    virtual void retrieved_clipboard_entries(Web::PageId page_id, u64 request_id, Optional<Vector<Web::Clipboard::SystemClipboardItem>>) override;
    virtual void did_check_spelling(Web::PageId page_id, u64 request_id, Vector<Web::SpellingError> errors) override;
    virtual void did_get_writing_suggestion(Web::PageId page_id, u64 request_id, Optional<Web::WritingSuggestion> suggestion) override;
    virtual void did_find_text_replacement(Web::PageId page_id, u64 request_id, Optional<Web::TextReplacement> replacement) override;
    virtual void request_translation_language_sample(Web::PageId page_id, IPC::Reply<Web::TranslationLanguageSample> reply) override;
    virtual void start_translation(Web::PageId page_id, String source_language, String target_language) override;
    virtual void stop_translation(Web::PageId page_id) override;
    virtual void did_translate(Web::PageId page_id, Web::TranslatedUnit unit) override;
    virtual void replace_context_menu_misspelling(Web::PageId page_id, Utf16String replacement) override;
    virtual void accept_spelling_word(Web::PageId page_id, Utf16String word) override;
    virtual void forget_accepted_spelling_words(Web::PageId page_id) override;
    virtual void did_complete_spelling_menu_action_for_testing(Web::PageId page_id, String menu) override;

    virtual void copy_context_menu_image(Web::PageId page_id) override;
    virtual void toggle_media_play_state(Web::PageId page_id) override;
    virtual void toggle_media_mute_state(Web::PageId page_id) override;
    virtual void toggle_media_loop_state(Web::PageId page_id) override;
    virtual void toggle_media_statistics_state(Web::PageId page_id) override;
    virtual void set_media_playback_rate(Web::PageId page_id, double playback_rate) override;
    virtual void toggle_media_fullscreen_state(Web::PageId page_id) override;
    virtual void toggle_media_picture_in_picture_state(Web::PageId page_id) override;
    virtual void toggle_media_controls_state(Web::PageId page_id) override;

    virtual void take_document_screenshot(Web::PageId page_id, Compositing::ScreenshotRequestId, bool from_the_viewport) override;
    virtual void take_dom_node_screenshot(Web::PageId page_id, Compositing::ScreenshotRequestId, Web::UniqueNodeID node_id) override;
    virtual void screenshot_finished(Web::PageId page_id, Compositing::ScreenshotRequestId) override;

    virtual void request_internal_page_info(Web::PageId page_id, WebView::PageInfoType, IPC::Reply<Optional<IPC::BufferCopiedOnReceipt>> reply) override;
    virtual void describe_owners_of_visual_context_nodes(Web::PageId page_id, Vector<u32> spatial_node_indices, Vector<u32> effect_node_indices, IPC::Reply<u64, Vector<String>> reply) override;

    virtual void get_selected_text(Web::PageId page_id, IPC::Reply<ByteString> reply) override;
    virtual void generate_text_fragment_url(Web::PageId page_id, u64 generation_id, IPC::Reply<Optional<URL::URL>> reply) override;
    virtual void get_dictionary_lookup(Web::PageId page_id, Optional<Web::DevicePixelPoint> position, IPC::Reply<Optional<WebView::DictionaryLookup>> reply) override;
    virtual void copy_selection(Web::PageId page_id) override;
    virtual void cut_selection(Web::PageId page_id) override;
    virtual void select_all(Web::PageId page_id) override;
    virtual void undo(Web::PageId page_id) override;
    virtual void redo(Web::PageId page_id) override;

    virtual void find_in_page(Web::PageId page_id, Utf16String query, CaseSensitivity) override;
    virtual void find_in_page_next_match(Web::PageId page_id) override;
    virtual void find_in_page_previous_match(Web::PageId page_id) override;
    virtual void find_in_page_end(Web::PageId page_id) override;

    virtual void paste(Web::PageId page_id, Utf16String text) override;
    virtual void paste_from_clipboard(Web::PageId page_id, Vector<Web::Clipboard::SystemClipboardItem> system_clipboard_data) override;
    virtual void set_marked_text_from_input_method(Web::PageId page_id, Utf16String text) override;
    virtual void commit_text_from_input_method(Web::PageId page_id, Utf16String text, i32 replacement_start, i32 replacement_length) override;
    virtual void unmark_text_from_input_method(Web::PageId page_id) override;

    virtual void system_time_zone_changed() override;
    virtual void set_system_font_family(String family) override;

    virtual void set_gamepad_state_buffer(Web::Gamepad::GamepadStateBuffer gamepad_state_buffer) override;
    virtual void gamepad_connected(Web::Gamepad::GamepadDescription description) override;
    virtual void gamepad_disconnected(Web::Gamepad::GamepadHandle handle) override;
    virtual void gamepad_states_changed() override;
    void dispatch_gamepad_change_event(Web::Gamepad::GamepadChangeEvent const&);
    void dispatch_changed_gamepad_states();

    virtual void set_document_cookie_version_buffer(Web::PageId page_id, Core::AnonymousBuffer document_cookie_version_buffer) override;
    virtual void set_document_cookie_version_index(Web::PageId page_id, i64 document_id, Core::SharedVersionIndex document_index) override;
    virtual void cookies_changed(Web::PageId page_id, Web::HTML::CrossProcessId document_id, Vector<HTTP::Cookie::Cookie>) override;
    virtual void broadcast_channel_message(Web::HTML::BroadcastChannelMessage message) override;
    virtual void service_worker_job_settled(u64 request_id, Web::ServiceWorker::ServiceWorkerJobResult result) override;
    virtual void service_worker_registration_lookup_finished(u64 request_id, Vector<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot> registrations) override;
    virtual void service_worker_registration_state_changed(u64 registration_id, Web::ServiceWorker::ServiceWorkerRegistrationSlot target, Optional<Web::ServiceWorker::ServiceWorkerDescriptor> source) override;
    virtual void service_worker_state_changed(Web::ServiceWorker::ServiceWorkerDescriptor worker) override;
    virtual void service_worker_update_found(u64 registration_id) override;
    virtual void service_worker_registration_update_via_cache_changed(u64 registration_id, Web::ServiceWorker::ServiceWorkerUpdateViaCache update_via_cache) override;
    virtual void service_worker_ready(u64 request_id, Web::ServiceWorker::ServiceWorkerRegistrationSnapshot registration) override;
    virtual void navigation_preload_settled(u64 request_id, Optional<Web::ServiceWorker::ServiceWorkerNavigationPreloadState> state) override;
    virtual void cache_storage_operation_finished(u64 request_id, Web::ServiceWorker::CacheStorageResult result) override;
    virtual void request_service_worker_client_snapshots(Web::PageId page_id, u64 gather_id, Vector<Web::HTML::EnvironmentId> client_ids) override;
    virtual void navigate_service_worker_client(Web::PageId page_id, u64 navigation_id, Web::HTML::EnvironmentId client_id, URL::URL url) override;
    virtual void service_worker_message_to_client(Web::HTML::EnvironmentId client_id, Web::ServiceWorker::ServiceWorkerDescriptor source, URL::Origin origin, Web::HTML::SerializedTransferRecord message) override;
    virtual void service_worker_controller_changed(Web::HTML::EnvironmentId client_id, Web::ServiceWorker::ServiceWorkerDescriptor controller) override;
    virtual void service_worker_fetch_channel_ready(u64 request_id, bool should_skip_fetch_events, Optional<IPC::TransportHandle> handle) override;
    virtual void did_worker_agent_fail_loading_script(Web::HTML::WorkerAgentOwnerToken owner_token) override;
    virtual void did_worker_agent_report_content_security_policy_violation(Web::HTML::WorkerAgentOwnerToken owner_token, u64 policy_index, String effective_directive, URL::URL resource) override;
    virtual void did_worker_agent_close(Web::HTML::WorkerAgentOwnerToken owner_token) override;
    virtual void did_worker_agent_die(Web::HTML::WorkerAgentOwnerToken owner_token) override;

    virtual void request_close(Web::PageId page_id) override;
    virtual void request_close_without_prompting(Web::PageId page_id) override;
    virtual void traversable_close_canceled(Web::PageId page_id) override;
    virtual void force_close(Web::PageId page_id) override;

    virtual void exit_fullscreen(Web::PageId page_id) override;

    virtual void set_has_picture_in_picture_support(Web::PageId page_id, bool has_support) override;
    virtual void set_offers_to_trust_certificates(Web::PageId page_id, bool self_signed, bool invalid) override;
    virtual void did_open_picture_in_picture_window(Web::PageId page_id, Gfx::IntSize window_size) override;
    virtual void picture_in_picture_window_did_resize(Web::PageId page_id, Gfx::IntSize window_size) override;
    virtual void picture_in_picture_window_did_close(Web::PageId page_id, bool pause_video) override;
    virtual void set_picture_in_picture_window_controls_in_use(Web::PageId page_id, bool in_use) override;

    RefPtr<TestConnection> m_test_connection;
    RefPtr<Web::Compositor::CompositorConnection> m_compositor_connection;
    bool m_compositor_connection_replaced_another { false };
    bool m_gave_up_waiting_for_first_compositor_connection { false };
    NonnullOwnPtr<PageHost> m_page_host;
    OwnPtr<DevToolsDebugger> m_devtools_debugger;

    HashMap<int, Web::FileRequest> m_requested_files {};
    struct RequestedExtensionResource {
        Web::PageId page_id { 0 };
        Web::PageClient::ExtensionResourceCallback on_complete {};
    };
    HashMap<int, RequestedExtensionResource> m_requested_extension_resources {};
    int last_id { 0 };

    struct KeyboardScrollResult {
        bool performed_default_action;
        Optional<u64> user_input_scroll_count_with_nothing_to_scroll;
    };
    struct PendingKeyEvent {
        Web::PageId page_id {};
        Optional<Web::KeyEvent> event;
        Optional<KeyboardScrollResult> scroll_result;
        Vector<Web::QueuedInputEvent> following_input;
    };
    HashMap<u64, PendingKeyEvent> m_pending_key_events;
    u64 m_next_keyboard_dispatch_id { 1 };
    u64 m_last_key_before_compositor_connection { 0 };
    u64 m_last_keyboard_scroll_result_id { 0 };

    void finish_keyboard_scroll(u64 dispatch_id, KeyboardScrollResult);
    void dispatch_ready_input();
    void enqueue_ready_input(Web::QueuedInputEvent);
    void enqueue_input_after_key(u64 dispatch_id, Web::QueuedInputEvent);
    void enqueue_input_event(Web::QueuedInputEvent);
    void enqueue_mouse_event(Web::PageId page_id, Optional<Web::HTML::CrossProcessId> navigable_id, Web::MouseEvent);
    void enqueue_pinch_event(Web::PageId page_id, Optional<Web::HTML::CrossProcessId> navigable_id, Web::PinchEvent);

    Queue<Web::QueuedInputEvent> m_input_event_queue;
    bool m_enable_test_mode { false };
};

}
