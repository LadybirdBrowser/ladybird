/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/LexicalPath.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/WeakPtr.h>
#include <LibAudio/Audibility.h>
#include <LibCompositing/Types.h>
#include <LibCore/Forward.h>
#include <LibFetch/Fetch/Infrastructure/ClientContextSnapshot.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGfx/Point.h>
#include <LibGfx/Rect.h>
#include <LibGfx/SharedImage.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/SandboxingFlagSet.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebCommon/PermissionsPolicy/PermissionsPolicy.h>
#include <LibWebCommon/StorageAPI/StorageEndpoint.h>
#include <LibWebView/AuthenticatorManager.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/CaptureAuthorizer.h>
#include <LibWebView/Export.h>
#include <LibWebView/Extension.h>
#include <LibWebView/FileDownloader.h>
#include <LibWebView/Forward.h>
#include <LibWebView/OngoingNavigation.h>
#include <WebContent/WebContentClientEndpoint.h>
#include <WebContent/WebContentServerEndpoint.h>
#include <WebContent/WebContentTestClientEndpoint.h>

namespace WebView {

class SharedSystemSleepInhibitor;

enum class WebContentProcessLost : bool {
    No,
    Yes,
};

// A reply a page owes its traversable for a message the traversable sent it.
struct OwedReply {
    enum class Kind : u8 {
        BeforeunloadCheck,
        ChangingJob,
        ContinuationApplied,
        NonchangingUpdate,
        DescendantUnload,
    };

    Kind kind;
    Web::HTML::CrossProcessId id;
    Web::HTML::CrossProcessId navigable_id;

    bool operator==(OwedReply const&) const = default;
};

}

template<>
struct AK::Traits<WebView::OwedReply> : public DefaultTraits<WebView::OwedReply> {
    static unsigned hash(WebView::OwedReply const& reply)
    {
        return pair_int_hash(to_underlying(reply.kind), pair_int_hash(Traits<Web::HTML::CrossProcessId>::hash(reply.id), Traits<Web::HTML::CrossProcessId>::hash(reply.navigable_id)));
    }
};

namespace WebView {

class WEBVIEW_API WebContentPage final
    : public RefCounted<WebContentPage>
    , public WebContentClientPageStub
    , public WebContentTestClientPageStub
    , public WebContentServerPageProxy {
    AK_MAKE_NONCOPYABLE(WebContentPage);
    AK_MAKE_NONMOVABLE(WebContentPage);
    AK_ALLOC_WITH_KMALLOC;

    friend class WebContentClient;
    friend class WebContentTestClient;

public:
    WebContentPage(WebContentClient&, Web::PageId, CanonicalTraversable&);
    virtual ~WebContentPage() override;

    WebContentClient& client() const;
    Web::PageId id() const { return m_id; }
    WebContentClient* routed_connection() const { return m_is_open ? m_client.ptr() : nullptr; }
    virtual WebContentServerProxy* routed_proxy() const override;
    virtual Web::PageId routed_page_id() const override { return m_id; }

    CanonicalTraversable& traversable() const;
    // NB: The tab of a page can go away before the page is closed.
    bool has_traversable() const { return !m_traversable.is_null(); }
    ViewImplementation& view() const;
    // The view, or nothing for a page that has none yet or whose view is gone already.
    ViewImplementation* view_if_exists() const;
    bool displays_tab() const;
    String dump_process_tree() const;
    Optional<CanonicalNavigable&> hosted_navigable(Web::HTML::CrossProcessId) const;
    bool hosts_active_document_of(CanonicalNavigable const&) const;
    // The navigable, if the page hosts it or populates a document for it to host.
    Optional<CanonicalNavigable&> hosted_or_populating_navigable(Web::HTML::CrossProcessId) const;

    // A navigation's source document as the UI process found it when it admitted the navigation: the page hosting it,
    // and what the UI process records of it.
    struct SourceOfNavigation {
        Web::PageId page_id;
        NonnullRefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> client_context;
        Optional<URL::URL> inherited_url;
        String content_script_precursor;
        // https://html.spec.whatwg.org/multipage/browsers.html#active-sandboxing-flag-set
        Web::HTML::SandboxingFlagSet active_sandboxing_flag_set;
        Web::HTML::EmbedderPolicy embedder_policy;
        // The browsing session, local file access and extension of the process hosting the source.
        WeakPtr<BrowsingSession> session;
        MayReadLocalFile may_read_local_file;
        RefPtr<Extension> hosted_extension;

        // https://html.spec.whatwg.org/multipage/browsing-the-web.html#snapshotting-source-snapshot-params
        // allows downloading: false if sourceDocument's active sandboxing flag set has the sandboxed downloads browsing
        //                     context flag set; otherwise true
        bool allows_downloading() const { return !has_flag(active_sandboxing_flag_set, Web::HTML::SandboxingFlagSet::SandboxedDownloads); }

        // Reports a violation of the source's policies to its page, if the page still hosts it.
        void report_violation(Web::ContentSecurityPolicy::RemoteViolationDirective, u64 policy_index, URL::URL const&) const;
    };
    // A navigation a page asked the browser's UI to start, with the source the UI process verified it against.
    struct NavigationFromPage {
        Web::HTML::PreparedNavigationDescriptor descriptor;
        SourceOfNavigation source;
        // Keeps the blob URL entry that the navigation's URL names, which the page may revoke before the URL is fetched.
        BlobURLHandle blob_url;
    };
    // The source whose active document is the navigable's, if the page hosts it and the fetch client is its environment.
    static Optional<SourceOfNavigation> source_of_navigation(CanonicalNavigable const&, WebContentPage&, Web::HTML::SerializedEnvironmentSettingsObject const& fetch_client);
    // The source in the process whose active document's environment the fetch client is.
    static Optional<SourceOfNavigation> find_source_of_navigation(WebContentClient& process, Web::HTML::SerializedEnvironmentSettingsObject const& fetch_client);
    // A navigation that the browser's UI may hold on to before it loads it, such as one for a link opened in a tab that
    // waits to load in the background, keeps the source found for it now, as its source document may be gone by then.
    static void hold_source_of_navigation(Web::HTML::PreparedNavigationDescriptor const&);
    static Optional<SourceOfNavigation> take_held_source_of_navigation(Utf16String const& navigation_id, Web::HTML::SerializedEnvironmentSettingsObject const& fetch_client);
    static void release_held_source_of_navigation(Utf16String const& navigation_id);
    static RefPtr<WebContentPage> page_with_id(Web::PageId);

    // Where the user chose to save a download the browser's UI started, before its response was fetched.
    struct ChosenDownloadDestination {
        LexicalPath path;
        FileDownloader::MayReplaceDestination may_replace_destination { FileDownloader::MayReplaceDestination::No };
    };
    // Fetches a hyperlink's download in the context of its source document.
    static void fetch_hyperlink_download(SourceOfNavigation, Web::HTML::SerializedEnvironmentSettingsObject const& fetch_client, URL::URL, Optional<ByteString> proposed_filename, Web::ReferrerPolicy::ReferrerPolicy, StartedInBrowserUI, Optional<ChosenDownloadDestination>);
    // Fetches the request in the context of the source document, and handles its response as a download.
    static void fetch_download(SourceOfNavigation, Web::HTML::SerializedEnvironmentSettingsObject const& fetch_client, NonnullRefPtr<Web::Fetch::Infrastructure::Request>, Optional<ByteString> proposed_filename, StartedInBrowserUI, Optional<ChosenDownloadDestination>);

    // Takes the text directive user activation of the active document of the navigable, which this page hosts. The
    // steps get false if the page closes first.
    void take_text_directive_user_activation(Web::HTML::CrossProcessId navigable_id, Function<void(bool)> steps);
    void handle_navigation_response_as_a_download(NavigationLoader&);
    void handle_external_url_from_navigation(URL::URL const&, URL::Origin const& initiator_origin, bool has_transient_activation);
    // Starts creating the navigation params of a navigation of the navigable, from the source document that the request's
    // fetch client names. Returns null if the request names one and the source is not given.
    // A traversal to an entry whose document state held a WebExtension's page names the extension, whose files it may
    // load all of again.
    RefPtr<NavigationParamsCreation> start_creating_navigation_params(CanonicalNavigable&, Web::HTML::NavigationPopulationRequest const&, OngoingNavigation expected_ongoing_navigation, Optional<SourceOfNavigation> const& source, AllowPOST, MayReadLocalFile, StartedInBrowserUI, Optional<String> const& held_extension_uuid, Function<void(NavigationPopulationResult)> completion_steps);
    Optional<CanonicalEnvironmentSettingsObject const&> hosted_environment(Web::HTML::EnvironmentId const& environment_id) const;

    Optional<bool> hosted_environment_is_cross_origin_isolated(Web::HTML::EnvironmentId const& environment_id) const;
    bool hosts_an_environment_with_storage_key(Web::StorageAPI::StorageKey const&) const;
    void for_each_hosted_environment(Function<IterationDecision(CanonicalEnvironmentSettingsObject const&)> const&) const;
    Optional<CanonicalNavigable const&> navigable_of_hosted_environment(Web::HTML::EnvironmentId const&) const;
    void spoof_document_origin_for_testing(Web::HTML::EnvironmentId const& environment_id, URL::Origin);
    // Clears the bottle an environment of this page names, the way the browser's own clearing does: through the jar.
    void clear_storage_for_testing(Web::StorageAPI::StorageEndpointType, Web::HTML::EnvironmentId const&);
    // The process and page hosting the document of a navigable that a page represents. A page represents every
    // navigable of its tab whose document it does not host, so those are the ones it can ask to navigate or post to.
    RefPtr<WebContentPage> endpoint_hosting_navigable_represented_by(Web::HTML::CrossProcessId navigable_id) const;
    RefPtr<WebContentPage> page_hosting_container_of(Web::HTML::CrossProcessId navigable_id) const;
    RefPtr<WebContentPage> page_hosting_navigable(Web::HTML::CrossProcessId navigable_id) const;

    // False once the page can no longer host work: the page is unregistered or the process is gone. A page
    // awaiting a detached close remains open; it still coordinates its own close.
    bool is_open() const { return m_is_open; }
    ResourceRequesterID resource_requester_id() const { return m_resource_requester_id; }
    // Whether the AudioServer has recently heard the page, muted or not.
    Audio::Audibility audibility() const { return m_audibility; }
    void set_audibility(Audio::Audibility);
    // Whether the helper that serves the device, such as the AudioServer for the microphone, holds a capture stream for
    // the page.
    bool is_capturing(CaptureDevice device) const { return m_capturing_devices.contains(device); }
    void set_capturing(CaptureDevice, bool);

    // The channel to the WebUI this page shows, if it shows one. Each page has its own, so two WebUI pages in one
    // process each keep theirs.
    RefPtr<WebUI> const& web_ui() const { return m_web_ui; }
    void set_web_ui(RefPtr<WebUI>);
    void web_ui_disconnected(Badge<WebUI>, WebUI&);

    // Whether a document this page hosts may use the feature. The process hosting the page can act for any of them.
    bool hosts_a_document_allowed_to_use(Web::PermissionsPolicy::PolicyControlledFeature) const;
    void for_each_navigable_with_a_hosted_active_document(Function<IterationDecision(CanonicalNavigable const&)> const&) const;
    // Calls the callback for each active document of the extension's origin, in a process of the private-ness that
    // hosts the extension's pages.
    // NB: A document that its navigable commits next sends requests already, as its scripts run, so it has listeners.
    //     It gets events, but no message or port waits for it, as it may never commit.
    enum class IncludeDocumentsToCommit : u8 {
        No,
        Yes,
    };
    // Calls the callback for each document of the extension, which are those of private sessions too only if it runs in
    // them, as one background serves them all.
    static void for_each_extension_document(Extension const&, Function<void(WebContentPage&, Web::HTML::CrossProcessId)> const&, IncludeDocumentsToCommit = IncludeDocumentsToCommit::No);
    // Fires alarms.onAlarm in the documents of the extension, with the JSON of the event's arguments.
    static void fire_alarm(Extension const&, String const& arguments_json);
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/sendMessage
    // Sends the message, as JSON, from the document of the extension to the content scripts of the extension in the
    // pages of the traversable, or in its frame with the ID, and answers the request with the first answer.
    void send_extension_message_to_content_scripts(Extension const&, Web::HTML::CrossProcessId sender_document_id, URL::URL const& sender_url, u64 request_id, CanonicalTraversable const&, Optional<u64> frame_id, String const& message_json);
    // The extension with the UUID unloaded, so the messages of its documents and content scripts that wait for an answer
    // fail, and the documents they went to wait for nothing.
    static void extension_did_unload(String const& extension_uuid);
    // Whether a page of the origin asked for a prompt to unload, which tests ask.
    static bool has_requested_before_unload_prompt_for_testing(StringView origin);
    static String hold_before_unload_prompts_for_testing(String origin);
    static void answer_before_unload_prompt_for_testing(String const& origin, Optional<bool> accepted, Function<void(String)> answer);
    RefPtr<CanonicalDocument> hosted_document_with_id(Web::HTML::CrossProcessId) const;
    bool document_may_use(Web::HTML::CrossProcessId, Web::Permissions::PermissionName) const;
    // Whether a hosted document of a file: page may use the permission, which it was granted for as long as it lives.
    bool hosts_a_local_file_document_that_may_use(Web::Permissions::PermissionName) const;

    Web::Permissions::PermissionSnapshot set_permission_for_testing(Web::HTML::CrossProcessId document_id, String const& name, String const& state);
    void set_next_permission_prompt_outcome_for_testing(String const& name, String const& outcome, bool held);
    void set_paste_confirmation_answer_for_testing(String const& answer, u32 reads);
    void set_system_microphone_authorization_for_testing(String const& authorization, String const& answer, bool held);
    void release_system_microphone_answer_for_testing();
    String microphone_state_for_testing() const;
    void set_system_camera_authorization_for_testing(String const& authorization, String const& answer, bool held);
    void release_system_camera_answer_for_testing();
    String camera_state_for_testing() const;
    void release_held_permission_prompt_for_testing(u32 waiters);
    Web::Permissions::PermissionSnapshot advance_permission_clock_for_testing(u64 milliseconds);
    void close(WebContentProcessLost = WebContentProcessLost::No);
    void did_close_browsing_context();

    void owe_reply(OwedReply);
    bool take_owed_reply(OwedReply);
    bool owes_reply() const { return !m_owed_replies.is_empty(); }

    // The user activation the UI process gives a page when it delivers input the user produced. Unlike the activation
    // a renderer reports, a compromised renderer cannot claim it.
    void give_user_activation();
    struct ExtensionClick final : public RefCounted<ExtensionClick> {
        explicit ExtensionClick(u64 token, MonotonicTime now = MonotonicTime::now())
            : token(token)
            , expires(now + AK::Duration::from_seconds(30))
        {
        }

        bool is_active() const { return !consumed && MonotonicTime::now() < expires; }

        u64 const token;
        MonotonicTime const expires;
        bool consumed { false };
    };
    void note_extension_click(Web::HTML::CrossProcessId document_id, NonnullRefPtr<ExtensionClick> click) { m_extension_clicks.set(document_id, move(click)); }
    bool consume_extension_user_activation(Web::HTML::CrossProcessId document_id);
    void forget_extension_click(Web::HTML::CrossProcessId document_id) { m_extension_clicks.remove(document_id); }
    bool has_extension_user_activation(Web::HTML::CrossProcessId document_id) const;
    void give_sticky_activation_to_window_of(Web::HTML::CrossProcessId document_id);
    void notify_about_user_activation(Web::HTML::CrossProcessId document_id);
    bool has_transient_user_activation() const;
    // Consumes the activation of every page of the tab, as consuming a window's activation does for the windows of its
    // top-level traversable. Returns false, consuming nothing, when the page has no transient activation.
    bool consume_transient_user_activation();

    bool needs_beforeunload_check() const { return m_needs_beforeunload_check; }
    // NB: Until the page reports, needs_beforeunload_check() assumes a handler, which the page may not have.
    bool has_reported_beforeunload_handler() const { return m_has_reported_needs_beforeunload_check && m_needs_beforeunload_check; }
    bool had_user_edits() const { return m_had_user_edits; }
    bool detached_close_pending() const { return m_detached_close_pending; }
    void set_detached_close_pending(bool pending) { m_detached_close_pending = pending; }

    void begin_top_level_load(URL::URL const&);
    void begin_navigation_unload_check(CanonicalNavigable&, Utf16String const& navigation_id);

    void request_close();
    void discard();

    Web::CompositorContextId compositor_context_id();
    // Returns whether the event was posted; a page without a compositor sends it to WebContent itself.
    bool handle_and_dispatch_key_event_in_compositor(u64 dispatch_id, Web::KeyEvent const&, bool allow_keyboard_scroll);
    bool handle_and_dispatch_pinch_event_in_compositor(Web::PinchEvent const&);
    // Returns whether the event was posted; a page without a compositor sends it to WebContent itself.
    bool handle_and_dispatch_mouse_event_in_compositor(Web::MouseEvent const&);
    void did_consume_input_event_in_compositor(u64 event_id);
    void did_update_compositor_layers(Compositing::CompositorLayersDescription const&);
    void did_not_dispatch_input_event_through_compositor(u64 event_id);
    void did_dispatch_input_event_through_compositor(u64 event_id, bool performed_default_action);
    void did_present_bitmap(Gfx::IntRect content_rect, Gfx::IntRect damage_rect, i32 bitmap_id, double device_pixel_ratio);
    void did_present_frame_in_remote_layer(Gfx::IntRect content_rect, Gfx::IntRect damage_rect, double device_pixel_ratio);
    void did_present_backing_stores(Vector<i32> bitmap_ids, Vector<Gfx::SharedImage> backing_stores);
    void did_add_backing_stores(Vector<i32> bitmap_ids, Vector<Gfx::SharedImage> backing_stores);
    void did_retire_backing_stores(ReadonlySpan<i32> bitmap_ids);
    // The backing stores the compositor presented while the page did not display the tab, for the view to install
    // once it does.
    struct PresentedBackingStores {
        Vector<i32> bitmap_ids;
        Vector<Gfx::SharedImage> backing_stores;
    };
    Optional<PresentedBackingStores> take_presented_backing_stores();
    void release_presented_bitmap(i32 bitmap_id);
    void reset_state_for_testing();

private:
    void update_system_sleep_inhibitor();

    void relay_finished_input_event(WebContentPage const& reporting_page, u64 event_id, Web::EventResult event_result, Optional<Web::HTML::CrossProcessId> scrolling_navigable_id);
    Optional<CanonicalNavigable&> population_worker_navigable(Web::HTML::CrossProcessId navigable_id) const;
    bool holds_container_of(CanonicalNavigable const& child_frame, StringView message_name);
    Optional<ViewImplementation&> view_for_network_activity(u64 request_id) const;
    void for_each_hosted_document(Function<IterationDecision(CanonicalDocument&)> const&) const;
    Optional<CanonicalDocument&> document_with_hosted_environment(Web::HTML::EnvironmentId const& environment_id) const;
    StorageJar* storage_jar(Web::StorageAPI::StorageEndpointType) const;
    Optional<String> canonical_storage_key(Web::HTML::EnvironmentId const&) const;
    struct ViewPosition {
        ViewImplementation& view;
        Gfx::IntPoint position;
    };
    Optional<ViewPosition> view_position(Web::HTML::CrossProcessId local_root_id, Gfx::IntPoint) const;
    void did_open_dialog(Web::PendingDialog, Utf16String const& message, Optional<Web::HTML::CrossProcessId> check_id = {});
    void maybe_record_history_visit_for_current_load(URL::URL const&, Optional<String> title, StringView reason);

    virtual void did_request_navigation_of_navigable(Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId source_navigable_id, Web::HTML::CrossProcessId source_document_id, Web::HTML::PreparedNavigationDescriptor navigation) override;
    virtual void did_post_message_to_navigable(Web::HTML::CrossProcessId navigable_id, Web::HTML::PostedMessageDescriptor posted_message) override;
    virtual void did_request_focusing_steps_for_navigable(Web::HTML::CrossProcessId navigable_id, Web::HTML::FocusTrigger focus_trigger) override;
    virtual void did_request_sequential_focus_navigation_into_navigable(Web::HTML::CrossProcessId navigable_id, bool forward) override;
    virtual void did_request_sequential_focus_navigation_out_of_navigable(Web::HTML::CrossProcessId navigable_id, bool forward) override;
    virtual void did_request_window_focus_of_navigable(Web::HTML::CrossProcessId navigable_id) override;
    virtual void did_request_set_opener_of_navigable(Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId opener_navigable_id) override;
    virtual void did_completely_finish_loading(Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId document_id) override;
    virtual void did_dispatch_dom_content_loaded(Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId document_id) override;
    virtual void did_create_child_frame(Web::HTML::CrossProcessId parent_frame_id, Web::HTML::CrossProcessId container_document_id, Web::HTML::CrossProcessId frame_id, Web::HTML::ReplicatedContainerState container, Web::HTML::HostedNavigableState hosted_state, Web::HTML::PendingSessionHistoryEntryDescriptor initial_history_entry, Web::HTML::CrossProcessId document_id, Web::HTML::CrossProcessId operation_id) override;
    virtual void did_set_browser_zoom(double factor) override;
    virtual void did_set_device_pixel_ratio_for_testing(double device_pixel_ratio) override;
    virtual void did_find_in_page(size_t current_match_index, Optional<size_t> total_match_count) override;
    virtual void did_request_certificate_warning(Web::HTML::CrossProcessId document_state_id) override;
    virtual void did_request_cursor_change(Gfx::Cursor cursor) override;
    virtual void did_update_editing_history_state(bool can_undo, bool can_redo) override;
    virtual void did_set_text_fragment_indication_visibility(bool visible) override;
    virtual void did_enter_tooltip_area(ByteString title) override;
    virtual void did_leave_tooltip_area() override;
    virtual void did_hover_link(URL::URL url) override;
    virtual void did_unhover_link() override;
    virtual void did_click_link(Web::HTML::PreparedNavigationDescriptor navigation, ByteString target, unsigned modifiers) override;
    virtual void did_middle_click_link(Web::HTML::PreparedNavigationDescriptor navigation, ByteString, unsigned) override;
    virtual void did_inspect_storage(u64 request_id, String storage_items) override;
    virtual void did_inspect_grid_layouts(String grid_layouts) override;
    virtual void did_inspect_current_grid(String grid_layout) override;
    virtual void did_inspect_current_flexbox(String flexbox_layout) override;
    virtual void did_inspect_indexed_database(u64 request_id, String result) override;
    virtual void did_inspect_accessibility_tree(String accessibility_tree) override;
    virtual void did_get_accessibility_tree(u64 sequence, EncodedAccessibilityTree tree) override;
    virtual void did_change_accessibility_tree(u64 base_sequence, u64 sequence, EncodedAccessibilityTreeDelta delta) override;
    virtual void did_accessibility_focus_change(i64 focused_node_id) override;
    virtual void did_get_node_id_at_position(u64 request_id, Web::UniqueNodeID node_id) override;
    virtual void did_list_style_sheets(Vector<Web::CSS::StyleSheetIdentifier> stylesheets) override;
    virtual void did_get_style_sheet_source(Web::CSS::StyleSheetIdentifier identifier, URL::URL base_url, Utf16String source) override;
    virtual void did_list_devtools_sources(u64 request_id, Vector<Web::HTML::ScriptRegistryDescription> sources) override;
    virtual void did_get_devtools_source(Web::HTML::ScriptRegistryIdentifier source_id, Optional<Web::HTML::ScriptRegistryContent> source) override;
    virtual void did_add_devtools_source(Web::HTML::ScriptRegistryDescription source) override;
    virtual void did_pause_debugger(DebuggerPause pause) override;
    virtual void did_resume_debugger() override;
    virtual void did_complete_debugger_breakpoint_operation(u64 request_id, Optional<String> error) override;
    virtual void did_cancel_screenshot(Compositing::ScreenshotRequestId) override;
    virtual void did_get_internal_page_info(WebView::PageInfoType type, Optional<IPC::BufferCopiedOnReceipt> info) override;
    virtual void did_describe_owners_of_visual_context_nodes(u64 structural_epoch, Vector<u32> spatial_node_indices, Vector<u32> effect_node_indices, Vector<String> owners) override;
    virtual void did_get_selected_text(u64 request_id, ByteString selection) override;
    virtual void did_get_dictionary_lookup(u64 request_id, Optional<DictionaryLookup> lookup) override;
    virtual void did_execute_js_console_input(DebuggerValue result) override;
    virtual void did_output_js_console_message(ConsoleOutput console_output) override;
    virtual void did_block_resource(URL::URL url, String kind) override;
    virtual void did_start_network_request(u64 request_id, URL::URL url, ByteString method, Vector<HTTP::Header> request_headers, ByteBuffer request_body, Optional<String> initiator_type, String referrer_policy, bool is_navigation_request, Web::Fetch::Infrastructure::RequestPriority priority) override;
    virtual void did_receive_network_response_body(u64 request_id, ByteBuffer data) override;
    virtual void did_finish_network_request(u64 request_id, u64 body_size, Requests::RequestTimingInfo timing_info, Optional<Requests::NetworkError> network_error) override;
    virtual void did_request_set_prompt_text(Utf16String message) override;
    virtual void did_request_accept_dialog() override;
    virtual void did_request_dismiss_dialog() override;
    virtual void did_request_document_cookie_version_index(Web::HTML::EnvironmentId environment_id, i64 document_id, String domain) override;
    virtual void did_set_cookie(Optional<Web::HTML::EnvironmentId>, URL::URL, HTTP::Cookie::ParsedCookie, HTTP::Cookie::Source) override;
    void did_remove_blob_url_entries(Web::HTML::EnvironmentId environment_id, Vector<Utf16String> urls);
    Messages::WebContentClient::ConnectToStorageAreaResponse connect_to_storage_area(Web::StorageAPI::StorageEndpointType storage_endpoint, Web::HTML::EnvironmentId environment_id);
    Optional<u64> connect_to_indexed_db(Web::HTML::EnvironmentId const& environment_id);
    virtual void did_change_needs_beforeunload_check(bool needs_beforeunload_check) override;
    virtual void did_change_had_user_edits(bool had_user_edits) override;
    virtual void did_save_session_history_entry_state(Web::HTML::CrossProcessId navigable_id, Web::HTML::SessionHistoryEntryPersistedState persisted_state) override;
    virtual void did_save_session_history_entry_states() override;
    virtual void did_consume_user_activation(Web::HTML::UserActivationConsumption consumption) override;
    virtual void did_notify_about_user_activation(Web::HTML::CrossProcessId document_id) override;
    virtual void webdriver_user_prompt_handling_complete(u64 request_id, Web::WebDriver::Response response) override;
    virtual void webdriver_did_set_current_browsing_context(u64 command_id, Web::HTML::CrossProcessId navigable_id) override;
    virtual void webdriver_command_complete(u64 command_id, Web::WebDriver::Response response) override;
    virtual void webdriver_bidi_event(Web::HTML::CrossProcessId navigable_id, String name, JsonValue params) override;
    virtual void webdriver_bidi_navigation_event(Web::HTML::CrossProcessId navigable_id, String name, Optional<Utf16String> navigation_id, URL::URL url) override;
    virtual void did_update_resource_count(i32 count_waiting) override;
    virtual void did_request_restore_window() override;
    virtual void did_request_reposition_window(Gfx::IntPoint position, u64 completion_id) override;
    virtual void did_request_resize_window(Gfx::IntSize size, u64 completion_id) override;
    virtual void did_request_maximize_window(u64 completion_id) override;
    virtual void did_request_minimize_window() override;
    virtual void did_request_fullscreen_window() override;
    virtual void did_request_exit_fullscreen() override;
    virtual void did_stop_middle_button_scroll(u64 input_event_id) override;
    virtual void did_request_pointer_lock(Web::HTML::CrossProcessId document_id, bool has_transient_activation) override;
    virtual void did_release_pointer_lock(bool released_by_document) override;
    virtual void did_exit_picture_in_picture() override;
    virtual void did_change_picture_in_picture_video_size(Gfx::IntSize video_size) override;
    virtual void did_change_picture_in_picture_player_controls_visibility(bool shown) override;
    virtual void did_request_file(ByteString path, i32 request_id) override;
    virtual void did_request_extension_resource(URL::URL url, ByteString method, Optional<Web::HTML::CrossProcessId> client_document_id, bool has_origin_of_url_unlike_client, Optional<URL::URL> document_url, Optional<URL::URL> url_that_redirected, ByteString web_request_type, i32 request_id) override;
    virtual void did_send_extension_api_request(Web::HTML::CrossProcessId document_id, Optional<String> content_script_extension_uuid, u64 request_id, String namespace_name, String function_name, String arguments_json) override;
    void did_send_content_script_api_request(Web::HTML::CrossProcessId document_id, String const& extension_uuid, u64 request_id, String const& namespace_name, String const& function_name, String const& arguments_json);
    virtual void did_check_responsiveness(u64 token) override;
    virtual void did_control_extension_response_filter(Web::HTML::CrossProcessId document_id, u64 filter_id, u8 command, u64 argument, ByteBuffer data) override;
    virtual void did_reply_to_extension_event(Web::HTML::CrossProcessId document_id, Optional<String> content_script_extension_uuid, u64 token, bool has_listeners, bool has_response, Optional<String> response_json, Optional<String> error) override;
    virtual void did_inject_extension_content(Web::HTML::CrossProcessId document_id, u64 token, Web::WebExtensions::ContentInjectionOutcome outcome, Optional<String> result) override;
    void send_extension_message(Extension const&, Web::HTML::CrossProcessId sender_document_id, Optional<String> const& sender_content_script_extension_uuid, JsonObject const& sender, u64 request_id, String const& message_json);
    static void fire_storage_changed(Extension const&, String const& changes_json);
    virtual void did_request_file_for_webdriver(u64 command_id, ByteString path, i32 request_id) override;
    virtual void did_request_color_picker(Color current_color) override;
    virtual void did_request_date_picker(Utf16String input_type, Utf16String value, Utf16String minimum, Utf16String maximum) override;
    virtual void did_request_geolocation_position(u64 request_id, Web::HTML::CrossProcessId document_id) override;
    virtual void did_cancel_geolocation_position_request(u64 request_id) override;
    virtual void did_start_geolocation_position_watch(u64 request_id, Web::HTML::CrossProcessId document_id) override;
    virtual void did_stop_geolocation_position_watch(u64 request_id) override;
    virtual void did_request_permission(u64 request_id, Web::HTML::CrossProcessId document_id, Utf16String name, bool names_device) override;
    virtual void did_request_display_capture(u64 request_id, Web::HTML::CrossProcessId document_id, ScreenCapture::SelectionOptions options, bool show_cursor) override;
    virtual void did_fail_to_start_display_capture(u64 session_id) override;
    virtual void did_request_show_notification(u64 notification_id, Web::HTML::CrossProcessId document_id, Web::NotificationsAPI::NotificationData data, Optional<Gfx::ShareableBitmap> icon) override;
    virtual void did_request_close_notification(u64 notification_id) override;
    virtual void did_abandon_notification(u64 notification_id) override;
    virtual void did_handle_notification_click(u64 notification_id, bool into_focus) override;
    virtual void did_request_click_notification_for_testing(u64 notification_id) override;
    virtual void did_request_click_notification_by_id_for_testing(u64 browser_notification_id) override;
    virtual void did_request_dismiss_notification_for_testing(u64 notification_id) override;
    virtual void did_request_hold_next_notification_show_for_testing() override;
    virtual void did_request_fail_held_notification_show_for_testing() override;
    virtual void did_request_make_credential(u64 request_id, Web::HTML::CrossProcessId document_id, Web::WebAuthentication::MakeCredentialRequest request) override;
    virtual void did_request_get_assertion(u64 request_id, Web::HTML::CrossProcessId document_id, Web::WebAuthentication::GetAssertionRequest request) override;
    virtual void did_cancel_web_authentication_request(u64 request_id) override;
    virtual void did_focus_web_authentication_field(Web::HTML::CrossProcessId document_id) override;
    virtual void did_request_file_picker(Web::HTML::FileFilter accepted_file_types, Web::HTML::AllowMultipleFiles allow_multiple_files) override;
    virtual void did_finish_handling_input_event(u64 event_id, Web::EventResult event_result, Optional<Web::HTML::CrossProcessId> scrolling_navigable_id) override;
    virtual void did_update_input_method_state(Optional<Web::DevicePixelRect> caret_rect, bool is_enabled, bool is_sensitive, i32 cursor_position, i32 anchor_position, Utf16String text_before_cursor, Utf16String text_after_cursor, Web::HTML::InputMode input_mode) override;
    virtual void did_change_theme_color(Gfx::Color color) override;
    virtual void did_change_background_color(Gfx::Color color) override;
    virtual void did_insert_clipboard_item(Web::Clipboard::SystemClipboardItem item, String, Optional<Web::HTML::CrossProcessId> writing_document_id) override;
    virtual void did_change_media_session_state(Optional<Web::MediaSession::MediaSessionState>) override;
    virtual void did_change_screen_wake_lock_state(Web::ScreenWakeLockState wake_lock_state) override;
    virtual void did_start_using_gamepads() override;
    virtual void did_update_session_history_entry_navigation_api_state(Web::HTML::CrossProcessId navigable_id, Web::HTML::SessionHistoryEntryIdentity entry_identity, Web::HTML::StorageSerializationRecord navigation_api_state) override;
    virtual void did_set_navigable_target_name(Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId document_id, Utf16String navigable_target_name) override;
    virtual void did_change_focused_navigable(Web::HTML::CrossProcessId navigable_id) override;
    virtual void did_request_key_event_for_testing(Web::KeyEvent event) override;
    virtual void did_request_spelling_menu_action_for_testing(Web::SpellingMenuActionForTesting action, u32 guess_index) override;
    virtual void did_request_page_translation_for_testing(String target_language) override;
    virtual void request_history_operation(Web::HTML::CrossProcessId operation_id, Web::HistoryOperationParameters parameters) override;
    virtual void revoke_history_operation(Web::HTML::CrossProcessId operation_id) override;
    virtual void beforeunload_check_result(Web::HTML::CrossProcessId operation_id, Web::HTML::CheckIfUnloadingIsCanceledResult result, Web::HTML::UnloadPromptShown unload_prompt_shown) override;
    virtual void changing_navigable_history_job_reached_population(Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Optional<Web::HTML::NavigationSourceSnapshot> active_document_source_snapshot_params) override;
    virtual void changing_navigable_history_job_ready(Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::ChangingNavigableHistoryStepJobDisposition disposition, bool update_only) override;
    virtual void descendant_unload_task_complete(Web::HTML::CrossProcessId unload_id, Web::HTML::CrossProcessId navigable_id) override;
    virtual void request_navigable_document_abort(Web::HTML::CrossProcessId navigable_id) override;
    virtual void request_navigable_document_unfullscreen(Web::HTML::CrossProcessId navigable_id) override;
    virtual void request_navigable_container_fullscreen(Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId requesting_navigable_id, Web::Fullscreen::RequestType request_type) override;
    virtual void navigable_container_fullscreen_complete(Web::HTML::CrossProcessId requesting_navigable_id) override;
    virtual void request_navigable_container_unfullscreen(Web::HTML::CrossProcessId navigable_id) override;
    virtual void navigable_container_unfullscreen_complete(Web::HTML::CrossProcessId navigable_id) override;
    virtual void request_fully_exit_fullscreen() override;
    virtual void request_child_navigable_unload(Web::HTML::CrossProcessId navigable_id) override;
    virtual void changing_navigable_continuation_applied(Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Optional<Web::HTML::HostedNavigableState> activated_navigable_state, Optional<Web::HTML::SessionHistoryEntryPersistedState> previous_entry_persisted_state) override;
    virtual void nonchanging_navigable_history_state_updated(Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id) override;
    virtual void did_request_close_of_traversable(Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId source_navigable_id, Web::HTML::NavigationSourceSnapshot source_snapshot) override;
    virtual void did_inspect_dom_tree(String dom_tree) override;
    virtual void did_inspect_dom_node(DOMNodeProperties properties) override;
    virtual void did_finish_editing_dom_node(Optional<Web::UniqueNodeID> node_id) override;
    virtual void did_mutate_dom(Mutation mutation) override;
    virtual void did_get_dom_node_html(String html) override;
    virtual void did_resolve_dom_node_url(u64 request_id, String resolved_url) override;
    virtual void did_complete_js_console_input(u64 request_id, Optional<Vector<String>> matches, String match_prop) override;
    virtual void did_receive_network_response_headers(u64 request_id, u32 status_code, Optional<String> reason_phrase, Vector<HTTP::Header> response_headers, Requests::CacheState cache_state) override;
    virtual void did_update_indexed_database(String update) override;
    virtual void did_request_clipboard_entries_for_paste(u64 request_id) override;
    virtual void did_request_clipboard_entries(u64 request_id, Web::HTML::CrossProcessId reading_document_id) override;
    virtual void did_run_clipboard_command() override;
    virtual void did_request_copy_selection_for_testing() override;
    virtual void did_request_cut_selection_for_testing() override;
    virtual void did_request_paste_from_clipboard_for_testing() override;
    virtual void did_set_disk_cache_enabled_for_navigations_for_testing(bool enabled) override;
    virtual void did_set_site_compatibility_data_for_testing(JsonValue data) override;
    virtual void did_request_spell_check(u64 request_id, Utf16String text) override;
    virtual void did_request_writing_suggestion(u64 request_id, Utf16String text, u32 caret_offset) override;
    virtual void did_request_text_replacement(u64 request_id, Utf16String text) override;
    virtual void did_get_translation_language_sample(u64 request_id, Web::TranslationLanguageSample sample) override;
    virtual void did_request_translation(Web::TranslationUnit unit) override;
    virtual void did_request_set_system_focus(bool has_system_focus) override;
    virtual void did_request_set_system_visibility_state(Web::HTML::VisibilityState visibility_state) override;
    void did_complete_navigation_unload_check(Web::HTML::CrossProcessId, Utf16String navigation_id, Web::HTML::CheckIfUnloadingIsCanceledResult);
    virtual void did_request_navigation_start(Web::HTML::CrossProcessId navigable_id, URL::URL url, Utf16String navigation_id, Optional<Web::HTML::NavigationStartRequest> start_request) override;
    virtual void did_fail_navigation_population(Web::HTML::CrossProcessId navigable_id, Utf16String navigation_id, Web::HTML::ResponseBodyAdopted) override;
    virtual void did_stop_navigation(Web::HTML::CrossProcessId navigable_id, Utf16String navigation_id) override;
    virtual void did_take_text_directive_user_activation(u64 request_id, bool text_directive_user_activation) override;
    virtual void did_change_hosted_navigable_state(Web::HTML::CrossProcessId navigable_id, Web::HTML::HostedNavigableState state) override;
    virtual void did_set_opener_browsing_context(Web::HTML::CrossProcessId navigable_id, Optional<Web::HTML::CrossProcessId> opener_navigable_id) override;
    virtual void did_change_navigable_container_state(Web::HTML::CrossProcessId navigable_id, Web::HTML::ReplicatedContainerState state) override;
    virtual void did_update_child_frame_viewport(Web::HTML::CrossProcessId frame_id, Web::DevicePixelRect viewport_rect, Web::DevicePixelRect viewport_intersection, double device_pixel_ratio) override;
    virtual void did_update_frame_stats_displayed(Web::HTML::CrossProcessId, bool) override;
    virtual void did_forward_hover_to_child_frame(Web::HTML::CrossProcessId frame_id, Optional<Web::CSSPixelPoint> position, Web::CSSPixelPoint screen_position, u32 buttons, u32 modifiers) override;
    virtual void did_forward_mouse_event_to_child_frame(Web::HTML::CrossProcessId frame_id, Web::MouseEvent) override;
    virtual void did_forward_pinch_event_to_child_frame(Web::HTML::CrossProcessId frame_id, Web::PinchEvent) override;
    virtual void did_destroy_child_frame(Web::HTML::CrossProcessId frame_id, Optional<Web::HTML::CrossProcessId> parent_document_state_id) override;
    virtual void did_request_hyperlink_download(Web::HTML::SerializedEnvironmentSettingsObject fetch_client, URL::URL url, Optional<ByteString> proposed_filename, Web::ReferrerPolicy::ReferrerPolicy referrer_policy) override;
    virtual void did_finish_loading(Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId document_id) override;
    virtual void did_change_title(Utf16String title) override;
    virtual void did_change_preferred_size(Gfx::IntSize size, Web::DevicePixelSize viewport_size) override;
    virtual void did_first_paint(Web::HTML::CrossProcessId document_id, bool is_contentful) override;
    virtual void did_request_context_menu(Web::HTML::CrossProcessId local_root_id, Web::HTML::CrossProcessId navigable_id, Gfx::IntPoint content_position, Web::ContextMenuForInputEventsTarget for_input_events_target, Optional<Utf16String> misspelled_word, Optional<u64> text_fragment_generation_id) override;
    virtual void did_request_link_context_menu(Web::HTML::CrossProcessId local_root_id, Web::HTML::CrossProcessId navigable_id, Gfx::IntPoint content_position, Web::HTML::PreparedNavigationDescriptor navigation, ByteString, unsigned, Optional<u64> text_fragment_generation_id, Optional<ByteString> download_filename) override;
    virtual void did_generate_text_fragment_url(u64 request_id, Optional<URL::URL> url) override;
    virtual void did_request_image_context_menu(Web::HTML::CrossProcessId local_root_id, Web::HTML::CrossProcessId navigable_id, Gfx::IntPoint content_position, Web::HTML::PreparedNavigationDescriptor navigation, ByteString, unsigned, bool image_can_be_copied, Optional<Web::HTML::PreparedNavigationDescriptor> link_navigation, Optional<ByteString> link_download_filename, Optional<String> image_mime_type, Web::HTML::ResourceRequestSettings request_settings) override;
    virtual void did_request_media_context_menu(Web::HTML::CrossProcessId local_root_id, Web::HTML::CrossProcessId navigable_id, Gfx::IntPoint content_position, ByteString, unsigned, Web::MediaContextMenu menu, Optional<Web::HTML::PreparedNavigationDescriptor> navigation, Web::HTML::ResourceRequestSettings request_settings) override;
    virtual void did_get_highlighted_source(String html) override;
    virtual void did_get_debugger_environments(u64 request_id, Optional<String> error, Vector<DebuggerEnvironment> environments) override;
    virtual void did_evaluate_javascript_in_debugger_frame(u64 request_id, Optional<String> error, DebuggerEvaluationResult result) override;
    virtual void did_get_debugger_object_properties(u64 request_id, Optional<String> error, DebuggerObjectProperties properties) override;
    virtual void did_get_debugger_source_positions(u64 request_id, Vector<DebuggerSourcePosition> positions) override;
    virtual void did_request_alert(Utf16String message) override;
    virtual void did_request_before_unload(Web::HTML::CrossProcessId check_id, String source) override;
    virtual void did_request_confirm(Utf16String message) override;
    virtual void did_request_prompt(Utf16String message, Utf16String default_) override;
    virtual void did_change_favicon(Web::HTML::CrossProcessId document_id, Optional<URL::URL> icon_url, Optional<Gfx::ShareableBitmap> favicon, Web::HTML::FaviconChangeCause cause) override;
    virtual void did_request_delete_all_cookies(u64 request_id, URL::URL url) override;
    Messages::WebContentClient::DidRequestNewWebViewResponse did_request_new_web_view(Web::HTML::ActivateTab activate_tab, Web::HTML::WebViewHints hints, Web::HTML::CrossProcessId current_navigable_id, Utf16String name, bool no_opener, Optional<URL::URL> current_document_base_url);
    virtual void did_show_validation_message(Web::HTML::CrossProcessId local_root_id, Gfx::IntPoint position, Utf16String message) override;
    virtual void did_close_select_dropdown() override;
    virtual void did_request_select_dropdown(u64 request_id, Web::HTML::CrossProcessId local_root_id, Gfx::IntRect select_rect, float item_font_size, Vector<Web::HTML::SelectItem> items) override;
    virtual void did_request_primary_paste() override;
    virtual void did_update_primary_selection(String text) override;
    virtual void did_update_session_history_entry_scroll_restoration_mode(Web::HTML::CrossProcessId navigable_id, Web::HTML::SessionHistoryEntryIdentity entry_identity, Web::HTML::ScrollRestorationMode scroll_restoration_mode) override;
    virtual void did_request_webdriver_mouse_event(u64 request_id, Web::HTML::CrossProcessId local_root_id, Web::MouseEvent event) override;
    virtual void did_request_pinch_event_for_testing(Web::HTML::CrossProcessId local_root_id, Web::PinchEvent event) override;
    virtual void request_traversable_close(bool prompt_to_unload) override;
    Messages::WebContentClient::StartWorkerAgentResponse start_worker_agent(Web::HTML::WorkerAgentStartRequest request);
    void register_dedicated_worker(Web::HTML::WorkerAgentStartRequest request, IPC::TransportHandle worker_transport);
    Messages::WebContentClient::DidRequestMediaDeviceSaltResponse did_request_media_device_salt(Web::HTML::EnvironmentId environment_id);
    Messages::WebContentClient::DidRequestStorageUsageResponse did_request_storage_usage(Web::HTML::EnvironmentId environment_id);
    virtual void did_post_broadcast_channel_message(Web::HTML::PostedBroadcastChannelMessage message) override;
    virtual void did_schedule_service_worker_job(Web::ServiceWorker::ServiceWorkerJobRequest request) override;
    void did_request_service_worker_registration(Web::HTML::EnvironmentId environment_id, u64 request_id, URL::URL client_url);
    void did_request_service_worker_registrations(Web::HTML::EnvironmentId environment_id, u64 request_id);
    virtual void did_dispatch_dom_content_loaded_for_service_worker_jobs(Web::HTML::EnvironmentId environment_id) override;
    virtual void did_set_execution_ready_flag(Web::HTML::EnvironmentId environment_id) override;
    virtual void did_request_service_worker_ready(Web::HTML::EnvironmentId environment_id, u64 request_id, URL::URL creation_url) override;
    virtual void did_request_service_worker_fetch_channel(u64 request_id, Web::HTML::EnvironmentId client_id, u64 service_worker_id) override;
    virtual void did_fetch_subresource_with_service_worker(Web::HTML::EnvironmentId client_id, u64 service_worker_id) override;
    virtual void did_post_message_to_service_worker(Web::ServiceWorker::ServiceWorkerClientSnapshot source, u64 service_worker_id, Web::HTML::SerializedTransferRecord message) override;
    void did_request_navigation_preload(Web::HTML::EnvironmentId environment_id, u64 request_id, u64 registration_id, Web::ServiceWorker::ServiceWorkerNavigationPreloadOperation operation, ByteString header_value);
    void did_request_cache_storage_operation(Web::HTML::EnvironmentId environment_id, u64 request_id, Web::ServiceWorker::CacheStorageRequest request);
    virtual void did_release_cache_objects(Web::HTML::EnvironmentId environment_id, Vector<u64> cache_ids) override;
    Messages::WebContentClient::DidRequestCookieResponse did_request_cookie(Optional<Web::HTML::EnvironmentId> const&, URL::URL, HTTP::Cookie::Source);
    Messages::WebContentClient::DidRequestAllCookiesCookiestoreResponse did_request_all_cookies_cookiestore(Web::HTML::EnvironmentId const&, URL::URL);
    Messages::WebContentClient::DidRequestFileSystemOperationResponse did_request_file_system_operation(Web::HTML::EnvironmentId environment_id, Web::FileSystem::Request);
    Messages::WebContentClient::DidAddBlobUrlEntryResponse did_add_blob_url_entry(Web::HTML::EnvironmentId environment_id, Web::FileAPI::SerializedBlobURLEntry);

    // Test-only handlers, reached over the separate test transport (see WebContentTestClient).
    virtual void did_finish_test(String text) override;
    virtual void did_set_test_timeout(double milliseconds) override;
    virtual void did_receive_reference_test_metadata(JsonValue) override;
    virtual void did_simulate_worker_request_server_connection_loss() override;
    virtual void did_request_service_worker_termination_for_testing(u64 service_worker_id, bool kill_process) override;
    virtual void did_request_reload_of_stored_service_worker_registrations_for_testing() override;
    Messages::WebContentTestClient::DidRequestUiProcessSessionHistoryForTestingResponse did_request_ui_process_session_history_for_testing();
    Messages::WebContentTestClient::DidRequestSiteIsolationProcessTreeForTestingResponse did_request_site_isolation_process_tree_for_testing();
    Messages::WebContentTestClient::DidRequestNowPlayingStateForTestingResponse did_request_now_playing_state_for_testing();
    virtual void trigger_now_playing_action_for_testing(Web::Bindings::MediaSessionAction action, Optional<double> seek_offset, Optional<double> seek_time, Optional<bool> fast_seek) override;
    Messages::WebContentTestClient::DidRequestTabIsPlayingAudioForTestingResponse did_request_tab_is_playing_audio_for_testing();
    Messages::WebContentTestClient::DidRequestTabIsHeardPlayingAudioForTestingResponse did_request_tab_is_heard_playing_audio_for_testing();
    Messages::WebContentTestClient::DidRequestTabIsUsingMicrophoneForTestingResponse did_request_tab_is_using_microphone_for_testing();
    Messages::WebContentTestClient::DidRequestTabIsCapturingAudioForTestingResponse did_request_tab_is_capturing_audio_for_testing();
    Messages::WebContentTestClient::DidRequestTabIsCapturingVideoForTestingResponse did_request_tab_is_capturing_video_for_testing();
    void report_audio_capture_for_testing(Web::PageId labelled_page_id, bool capturing);
    void retire_picture_in_picture_window_for_testing();
    Messages::WebContentTestClient::DidRequestTabAudibilityTransitionsForTestingResponse did_request_tab_audibility_transitions_for_testing();
    virtual void did_request_crash_of_remote_frame_processes_for_testing() override;
    virtual void did_request_close_tab_for_testing() override;
    virtual void did_request_stop_loading_for_testing() override;
    virtual void did_request_reload_for_testing(bool bypass_cache) override;
    virtual void did_request_traverse_history_by_delta_for_testing(i32 delta) override;
    virtual void did_reset_state_for_testing(Web::HTML::SessionHistoryEntryDescriptor) override;
    virtual void reset_gamepad_access_for_testing() override;
    Messages::WebContentTestClient::DidRequestHasPopulatedDocumentForTestingResponse did_request_has_populated_document_for_testing(Web::HTML::CrossProcessId navigable_id) const;
    Messages::WebContentTestClient::DidRequestCaptureSessionHistorySnapshotForTestingResponse did_request_capture_session_history_snapshot_for_testing();
    Messages::WebContentTestClient::DidRequestRestoreSessionHistorySnapshotForTestingResponse did_request_restore_session_history_snapshot_for_testing();
    Messages::WebContentTestClient::DidRequestRecordReportedSessionHistoryForTestingResponse did_request_record_reported_session_history_for_testing();
    Messages::WebContentTestClient::DidRequestReportedSessionHistoryForTestingResponse did_request_reported_session_history_for_testing();

    WeakPtr<WebContentClient> m_client;
    Web::PageId m_id;
    WeakPtr<CanonicalTraversable> m_traversable;
    bool m_is_open { true };

    // The requests of the page that a WebAuthn ceremony runs for, each with what takes it back and with the timer
    // that ends it.
    struct ActiveWebAuthenticationRequest {
        NonnullRefPtr<AuthenticatorManager::CeremonyCancellation> cancellation;
        RefPtr<Core::Timer> lifetime_timer;
    };
    HashMap<u64, ActiveWebAuthenticationRequest> m_active_web_authentication_requests;
    HashMap<u64, Function<void(bool)>> m_text_directive_user_activation_takers;
    u64 m_next_text_directive_user_activation_request_id { 0 };
    enum class WebAuthenticationCeremony : u8 {
        MakeCredential,
        GetAssertion,
        // NB: A request with conditional mediation waits for the user to come to it, for as long as that takes.
        GetAssertionWithConditionalMediation,
    };
    NonnullRefPtr<AuthenticatorManager::CeremonyCancellation> start_web_authentication_request(u64 request_id, WebAuthenticationCeremony, Optional<u32> timeout);
    void end_web_authentication_request(u64 request_id);
    // https://w3c.github.io/webauthn/#GetAssn-ConditionalMediation-Interact-FormControl
    // The request with conditional mediation, which waits for the user to use a form control with the "webauthn"
    // autofill detail token.
    struct ConditionalGetAssertionRequest {
        u64 request_id { 0 };
        Web::HTML::CrossProcessId document_id;
        Web::WebAuthentication::GetAssertionRequest request;
        bool is_asking_user { false };
    };
    // NB: A document has one, and a page can host more than one document.
    Vector<ConditionalGetAssertionRequest> m_conditional_get_assertion_requests;
    void run_get_assertion(u64 request_id, Web::HTML::CrossProcessId document_id, Web::WebAuthentication::GetAssertionRequest);
    RefPtr<WebUI> m_web_ui;
    Audio::Audibility m_audibility { Audio::Audibility::Inaudible };
    RefPtr<SharedSystemSleepInhibitor> m_system_sleep_inhibitor;
    HashTable<CaptureDevice> m_capturing_devices;
    Optional<PresentedBackingStores> m_presented_backing_stores;
    bool m_needs_beforeunload_check { true };
    bool m_has_reported_needs_beforeunload_check { false };
    bool m_had_user_edits { false };
    bool m_detached_close_pending { false };
    Optional<String> m_history_recorded_url_for_current_load;
    HashTable<OwedReply> m_owed_replies;
    ResourceRequesterID m_resource_requester_id { next_resource_requester_id() };
    Optional<MonotonicTime> m_last_user_activation;
    HashMap<Web::HTML::CrossProcessId, NonnullRefPtr<ExtensionClick>> m_extension_clicks;

    // The grants a file: page's documents got, which have no origin to be kept for.
    struct FilePermissionGrant {
        Web::HTML::CrossProcessId document_id;
        Web::Permissions::PermissionName name;
    };
    Vector<FilePermissionGrant> m_file_permission_grants;
};

}
