/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Forward.h>
#include <AK/Function.h>
#include <AK/HashFunctions.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/IntrusiveList.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/LexicalPath.h>
#include <AK/OwnPtr.h>
#include <AK/Queue.h>
#include <AK/String.h>
#include <AK/Types.h>
#include <AK/Utf16String.h>
#include <AK/Weakable.h>
#include <LibAudio/Audibility.h>
#include <LibCompositing/UIOverlays.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/Forward.h>
#include <LibCore/GeolocationProvider.h>
#include <LibCore/Promise.h>
#include <LibCore/SharedVersion.h>
#include <LibDevTools/DevToolsDelegate.h>
#include <LibGfx/Color.h>
#include <LibGfx/Cursor.h>
#include <LibGfx/Forward.h>
#include <LibGfx/SharedImage.h>
#include <LibGfx/SharedImageBuffer.h>
#include <LibHTTP/Header.h>
#include <LibIPC/ReplyScope.h>
#include <LibRequests/CacheState.h>
#include <LibRequests/Forward.h>
#include <LibRequests/NetworkError.h>
#include <LibScreenCapture/ScreenCaptureTypes.h>
#include <LibURL/Origin.h>
#include <LibWebCommon/Bindings/Navigation.h>
#include <LibWebCommon/Fetch/Engine/NetworkActivity.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/RequestPriority.h>
#include <LibWebCommon/Forward.h>
#include <LibWebCommon/HTML/ActivateTab.h>
#include <LibWebCommon/HTML/ColorPickerUpdateState.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/FaviconChangeCause.h>
#include <LibWebCommon/HTML/FileFilter.h>
#include <LibWebCommon/HTML/HistoryOperation.h>
#include <LibWebCommon/HTML/InputMode.h>
#include <LibWebCommon/HTML/MuteState.h>
#include <LibWebCommon/HTML/NavigationParamsDescriptor.h>
#include <LibWebCommon/HTML/PreparedNavigationDescriptor.h>
#include <LibWebCommon/HTML/ResourceRequestSettings.h>
#include <LibWebCommon/HTML/Scripting/ScriptRegistryTypes.h>
#include <LibWebCommon/HTML/SelectItem.h>
#include <LibWebCommon/IndexedDB/InspectionRequest.h>
#include <LibWebCommon/Page/DragEvent.h>
#include <LibWebCommon/Page/EventResult.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebCommon/Page/QueuedInputEvent.h>
#include <LibWebCommon/Page/ScreenWakeLockState.h>
#include <LibWebCommon/Page/ViewportIsFullscreen.h>
#include <LibWebCommon/Permissions/Permissions.h>
#include <LibWebCommon/WebDriver/Response.h>
#include <LibWebCommon/WebDriver/SessionBrowsingContext.h>
#include <LibWebCommon/WebView/AccessibilityNodeData.h>
#include <LibWebCommon/WebView/DOMNodeProperties.h>
#include <LibWebCommon/WebView/Debugger.h>
#include <LibWebCommon/WebView/DictionaryLookup.h>
#include <LibWebCommon/WebView/PageInfo.h>
#include <LibWebCommon/WebView/StorageSetResult.h>
#include <LibWebCommon/WebView/ZoomLevel.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CaptureAuthorizer.h>
#include <LibWebView/ContentBlocking.h>
#include <LibWebView/ContextMenuRequest.h>
#include <LibWebView/DiscardBlockers.h>
#include <LibWebView/ExternalURLHandler.h>
#include <LibWebView/Forward.h>
#include <LibWebView/HistoryVisitTransition.h>
#include <LibWebView/PageBackingStores.h>
#include <LibWebView/PageCoverHold.h>
#include <LibWebView/PasskeyPrompts.h>
#include <LibWebView/PermissionManager.h>
#include <LibWebView/SessionHistory.h>
#include <LibWebView/Settings.h>
#include <LibWebView/SpellChecker.h>
#include <LibWebView/TabIndicators.h>
#include <LibWebView/TabPerformanceStats.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebDriverSessionConfig.h>

template<>
struct AK::Traits<Web::CompositorLayerNode> : public DefaultTraits<Web::CompositorLayerNode> {
    static unsigned hash(Web::CompositorLayerNode const& node) { return pair_int_hash(u64_hash(node.id), to_underlying(node.kind)); }
};

namespace WebView {

class CaptureAuthorizerForTesting;

struct GeolocationRequestKey {
    NonnullRefPtr<WebContentPage> page;
    u64 request_id { 0 };

    bool operator==(GeolocationRequestKey const&) const = default;
};

// What the user can ask a document for with a key that its page leaves to the browser.
enum class DocumentCommand : u8 {
    Reload,
    ReloadBypassingCache,
    Undo,
    Redo,
    CopySelection,
    CutSelection,
    Paste,
    PasteAndMatchStyle,
    SelectAll,
    ZoomIn,
    ZoomOut,
    ResetZoom,
    ViewSource,
};

enum class PermissionPromptKind : u8 {
    Question,
    // Tells the user the system keeps the feature from the browser, so no site can have it. Its answer decides nothing.
    SystemDeniedNotice,
};

// A device the user may choose for what a site asks to use, e.g. one of several cameras.
struct PermissionPromptDevice {
    ByteString id;
    String label;
    bool is_default { false };
};

// What the UI shows the user when a site asks for a permission. The origin is the top-level one the decision is kept
// for; a file: page has none worth showing, so the prompt names it as a file instead.
struct PermissionPromptRequest {
    Web::Permissions::PermissionName name;
    URL::Origin top_level_origin;
    bool is_file { false };
    bool show_os_hint { false };
    PermissionPromptKind kind { PermissionPromptKind::Question };
    // The devices the user is offered a choice of, where there is more than one and the site has not named its own.
    Vector<PermissionPromptDevice> devices {};

    bool is_same_request_as(PermissionPromptRequest const& other) const
    {
        return name == other.name && kind == other.kind && is_file == other.is_file && top_level_origin.is_same_origin(other.top_level_origin);
    }
};

using PermissionPromptCallback = Function<void(Web::Permissions::PromptOutcome)>;
using PasskeyChoiceCallback = Function<void(Optional<u32>)>;

// One permission as the site information panel shows it for the site a view shows.
struct SitePermissionRow {
    Web::Permissions::PermissionName name;
    Optional<PermissionDecision> decision;
    bool one_time_grant_is_live { false };
    bool requested_by_page { false };
};

class WEBVIEW_API ViewImplementation
    : public SettingsObserver
    , public Weakable<ViewImplementation> {
    friend class WebContentClient;
    friend class WebContentPage;
    friend class CanonicalTraversable;
    friend class PageKeeper;
    friend class PageTranslation;

public:
    // Tells the processes of the pages of the view whether speculative connections and lookups are made.
    void network_prediction_changed();

    virtual ~ViewImplementation();

    // Destroys the view of a tab that the user closed once its documents are unloaded, or after a while if they aren't.
    // The browser stops counting it among its views at once.
    static void destroy_after_unload(NonnullOwnPtr<ViewImplementation>);

    static void for_each_view(Function<IterationDecision(ViewImplementation&)>);
    static void for_each_session_storage(BrowsingSession const&, Function<void(StorageJar&)> const&);
    static Optional<ViewImplementation&> find_view_by_id(u64);

    IsPrivate is_private() const { return m_is_private; }
    BrowsingSession& session() const { return *m_session; }

    // Asks the user, unless an identical prompt is already up, in which case its answer goes to every request for it.
    void request_permission_prompt(PermissionPromptRequest, PermissionPromptCallback);
    void set_next_permission_prompt_outcome_for_testing(Web::Permissions::PermissionName, Web::Permissions::PromptOutcome, bool held);
    // Answers the held prompt once this many requests wait on it, since the requests arrive over another connection.
    void release_held_permission_prompt_for_testing(u32 waiters);
    void reset_permission_prompts_for_testing();

    // The origin the view's permissions are kept for: its top-level document's, which an inherited about:blank keeps
    // while the URL's origin is opaque.
    URL::Origin permission_origin() const;
    // The site information panel's view of, and changes to, the permissions of the site this view shows.
    Vector<SitePermissionRow> site_permission_rows() const;
    // These act on the site given, which a panel showing it keeps even after the view moves on to another site.
    void set_site_permission(URL::Origin const&, Web::Permissions::PermissionName, Optional<PermissionDecision>);
    void reset_site_permissions(URL::Origin const&);
    void did_request_permission(Badge<WebContentPage>, Web::Permissions::PermissionName);

    CaptureAuthorization capture_authorization(CaptureDevice) const;
    // Calls back with whether the system lets the browser use the device, once the system has asked the user if it never
    // has. The user is told why when it doesn't.
    void ensure_capture_authorization(CaptureDevice, Function<void(bool authorized)>);
    // Tells the user the system keeps the device from the browser, unless this tab has already shown them that for the
    // site it shows.
    void show_capture_denied_notice(CaptureDevice);
    // The UI calls this each time a prompt comes up on screen.
    void did_show_permission_prompt(PermissionPromptRequest const&);
    // The user allowed the request with this one of the devices its prompt offered. Said ahead of the answer.
    void did_choose_permission_prompt_device(PermissionPromptRequest const&, ByteString const& device_id);

    // The system answers with answer when it's asked, which it is while authorization is NotDetermined. A held answer
    // waits for release_system_capture_answer_for_testing().
    void set_capture_authorization_for_testing(CaptureDevice, CaptureAuthorization authorization, CaptureAuthorization answer, bool held);
    void release_system_capture_answer_for_testing(CaptureDevice);
    u64 system_capture_requests_for_testing(CaptureDevice) const;
    u64 capture_denied_notices_shown_for_testing(CaptureDevice device) const { return m_capture_denied_notices_shown.get(device).value_or(0); }

    // Ends every location request and watch whose document the user has since taken the permission away from.
    void revoke_geolocation_without_permission();

    u64 view_id() const { return m_view_id; }
    pid_t web_content_pid() const;

    // A view that shows a page on behalf of another view, such as a Picture-in-Picture window, is part of that view's
    // tab rather than a tab or window of its own.
    Optional<u64> owner_view_id() const { return m_owner_view_id; }
    // Whether the view shows the developer tools of the view that owns it.
    bool shows_developer_tools() const;
    // Whether the view is the hidden page that a WebExtension's background scripts run in, which is no window.
    bool is_extension_background_page() const { return m_is_extension_background_page; }
    // Whether the view is the popup of a WebExtension's toolbar button, which is sized to fit its content.
    bool is_extension_popup() const { return m_is_extension_popup; }
    Optional<u64> extension_sidebar_window() const { return m_extension_sidebar_window; }
    // Whether WebDriver sees the view as a window: a view that another view owns, or a background page, it does not.
    bool is_exposed_to_webdriver() const { return !m_owner_view_id.has_value() && !m_is_extension_background_page && !m_extension_sidebar_window.has_value(); }
    // The view whose tab this view is part of, which is none for a view whose owner is gone or that has left its tab.
    Optional<ViewImplementation&> tab_view();
    // The owner's document that this view acts for, which limits what the view is allowed, until it leaves the tab.
    CanonicalDocument const* owner_document() const { return m_owner_document.ptr(); }
    void set_owner_document(Badge<PictureInPictureWindow>, CanonicalDocument const& document) { m_owner_document = document; }
    void did_leave_owners_tab(Badge<PictureInPictureWindow>);

    CanonicalTraversable& traversable() const;
    bool has_traversable() const { return m_top_level_traversable != nullptr; }
    // A page that comes to host any navigable of the tab gets the tab's settings: the spoofed User-Agent and
    // navigator compatibility mode, the preferred languages and color scheme, the window geometry, and the rest of
    // what the UI decides for the tab. A page that displays the tab gets its viewport and focus on top of that.
    virtual void prepare_page_for_navigable(WebContentPage&);
    void prepare_page_for_tab(WebContentPage&);
    // The page's process has the isolation key of the document by then, and has run none of its scripts.
    void did_choose_page_to_display_document(Badge<CanonicalNavigable>, WebContentPage&);
    void did_change_display_page(Badge<CanonicalNavigable>, RefPtr<WebContentPage> previous_page);
    void did_cancel_loading(Badge<CanonicalNavigable>, bool canceled_navigation);
    void did_stop_loading(Badge<CanonicalTraversable>, bool stopped_navigation);
    void did_change_ongoing_navigation(Badge<CanonicalNavigable>);
    void did_change_which_server_navigation_waits_for(Badge<NavigationLoader, NavigationParamsCreation>);
    void did_change_active_document(Badge<CanonicalTraversable>);
    void did_traverse_to_another_document(Badge<CanonicalTraversable>, Web::HTML::CrossProcessId previous_document_id);

    void set_text_fragment_indication_visibility(Badge<WebContentPage>, bool);
    // The URL of the tab's active document.
    URL::URL url() const;
    URL::URL const& displayed_url() const { return m_displayed_url; }

    void set_document_title(Badge<WebContentPage>, Utf16String title) { set_document_title(move(title)); }
    Utf16String const& title() const { return m_title; }

    void set_favicon(Badge<WebContentPage>, Optional<Gfx::Bitmap const&> favicon, Optional<URL::URL const&> icon_url, Web::HTML::FaviconChangeCause cause) { set_favicon(favicon, icon_url, cause); }
    ByteString favicon_url_for_extensions() const;

    String const& handle() const { return m_window_handle; }

    enum class DidShowFrame : u8 {
        No,
        Yes,
    };
    DidShowFrame server_did_paint(Badge<WebContentPage>, i32 bitmap_id, Gfx::IntSize size, Gfx::IntRect damage_rect, double device_pixel_ratio);
    // The Compositor showed the frame itself, in the remote layer of this view.
    void server_did_present_frame_in_remote_layer(Badge<WebContentPage>, Gfx::IntSize size, Gfx::IntRect damage_rect, double device_pixel_ratio);

    void set_window_position(Gfx::IntPoint);
    void set_window_size(Gfx::IntSize);
    void set_system_visibility_state(Web::HTML::VisibilityState);

    // A tab that the user doesn't see may be discarded: its pages close, so that the processes hosting them can let go
    // of their memory, and the tab stays in the tab strip to restore its current session history entry once the user
    // comes back to it.
    enum class DiscardReason : u8 {
        // The system is about to run out of memory.
        MemoryPressure,
        // The tab was hidden for long, without doing anything the user could notice.
        Inactivity,
        // An extension asked to unload a background tab, keeping its ID.
        Extension,
        // The user asked to unload the tab.
        UserRequest,
    };
    bool may_be_discarded(DiscardReason, AK::Duration minimum_time_hidden, MonotonicTime now) const;
    DiscardBlockers discard_blockers(DiscardReason, MonotonicTime now) const;
    // Whether discarding the view would let a process exit, which is how its memory comes back.
    bool discarding_ends_a_process() const;
    // If the user may unload this tab, the views of the other tabs that the process hosting its top-level document
    // hosts too, which the user unloads along with it, so that the process can exit. None, if something keeps the
    // process anyway, such as a tab that the user sees.
    Optional<Vector<u64>> other_tabs_to_unload_by_user(MonotonicTime now) const;
    void unload_by_user();
    void set_pinned(bool pinned);
    bool is_pinned() const { return m_pinned; }
    void set_auto_discardable(bool);
    bool is_auto_discardable() const { return m_auto_discardable; }
    void set_current_tab_of_window(bool current_tab_of_window);
    bool is_current_tab_of_window() const { return m_current_tab_of_window; }
    // When the user last stopped seeing the view, if they don't see it now.
    Optional<MonotonicTime> hidden_since() const { return m_hidden_since; }
    bool discard_requested() const { return m_discard_requested; }
    void request_discard(DiscardReason);
    void discard_for_extension(Function<void()> on_complete);
    bool has_discarded_document() const { return m_document_discarded; }
    // Whether the tab has neither a document nor an open page to load one in, as when it's discarded.
    bool has_lost_stand_in_page() const;
    bool is_discarded() const { return m_deferred_first_load.has_value() || has_discarded_document(); }
    [[nodiscard]] bool ensure_page_to_load_in();
    [[nodiscard]] bool prepare_for_navigation_by_another_page(Web::HTML::PreparedNavigationDescriptor const&, WebContentPage::NavigationInitiator const&);
    // The UI may keep a tab that the Hub asked it to discard, such as one with an unfinished edit of its address.
    void did_decline_discard(u64 generation);

    // Whether the view shows its frames from CPU memory for now, so that the Compositor shares them there rather than
    // in GPU memory that the view would have to read back for every frame.
    void set_presents_from_cpu_memory(bool);
    bool presents_from_cpu_memory() const { return m_presents_from_cpu_memory; }

    String const& echo_server_hostname() const { return m_echo_server_hostname; }
    void set_echo_server_hostname(String hostname) { m_echo_server_hostname = move(hostname); }

    // Whether a test turned on the disk cache for the navigations the UI process fetches for this view.
    bool disk_cache_enabled_for_navigations_for_testing() const { return m_disk_cache_enabled_for_navigations_for_testing; }
    void set_disk_cache_enabled_for_navigations_for_testing(bool enabled) { m_disk_cache_enabled_for_navigations_for_testing = enabled; }
    // The page host that the view belongs to, which shows the view's frames in its remote layer while it shows the view.
    PageHost* page_host() const { return m_page_host; }
    void set_page_host(Badge<PageHost>, PageHost* page_host) { m_page_host = page_host; }
    // None for a view that has no page to display yet.
    Optional<Web::CompositorContextId> compositor_context_id_of_display_page() const;
    // What the view shows, from the Compositor, scaled down to fit within the size given.
    void take_frame_snapshot(Function<void(Optional<Gfx::ShareableBitmap>)>);
    void update_ui_overlays();
    void set_compositor_layer_hidden(u64 layer_id, bool hidden);
    void set_selected_compositor_layers(Vector<u64> layer_ids);
    void set_hovered_compositor_layer(Optional<u64> layer_id);
    // Hides every layer the compositor tells of but these.
    void show_only_compositor_layers(Vector<u64> const& layer_ids);
    void show_all_compositor_layers();
    void tell_of_compositor_layers_with_owners_of_nodes();
    // What the developer tools ask of the layers, beside the window that shows those of every view.
    void listen_for_compositor_layers(DevTools::DevToolsDelegate::OnCompositorLayers);
    void stop_listening_for_compositor_layers();
    void set_compositor_layers_options(DevTools::DevToolsDelegate::CompositorLayersOptions);
    void take_compositor_layer_picture(u64 layer_id, u32 maximum_size, DevTools::DevToolsDelegate::OnCompositorLayerPicture);
    void reset_compositor_layer_raster_counts();
    // The view's page host has another remote layer, or started or stopped to show the view.
    virtual void did_change_how_page_host_shows_view() { }
    void set_has_system_focus(bool);
    void allow_scripts_to_close();

    // A background tab created with tabs.create({ discarded: true }) has an ID and a place in
    // the strip from the start, but the browser does not request its page until it is selected.
    void defer_first_load(URL::URL const&, String const& title);
    Optional<URL::URL> const& deferred_first_load() const { return m_deferred_first_load; }
    void load_if_deferred();
    void unload_page_to_disk();
    void add_page_to_snapshot_list(Function<void(bool was_added)> on_done);
    void load_page_snapshot(String const& name);

    void load_from_browser_ui(URL::URL const&, Web::Bindings::NavigationHistoryBehavior = Web::Bindings::NavigationHistoryBehavior::Auto);
    void load_for_extension(URL::URL const&, Web::Bindings::NavigationHistoryBehavior = Web::Bindings::NavigationHistoryBehavior::Auto);

    // Shown by about:certificate so only the user, never a web page, can answer it.
    struct CertificateWarning {
        URL::URL url;
        BrowsingSession::CertificateException certificate;
        // Resubmit after trust: the failed TLS handshake prevented the server from receiving this form.
        Optional<Web::HTML::POSTResource> form_submission;
        URL::Origin form_initiator_origin;
        // A form another site submitted isn't sent again: the browser's UI would send it as the user's own.
        bool form_is_not_resent { false };
    };
    void did_request_certificate_warning(Badge<WebContentPage>, Web::HTML::CrossProcessId document_state_id);
    Optional<CertificateWarning> const& certificate_warning() const { return m_certificate_warning; }
    void answer_certificate_warning(Badge<CertificateUI>, URL::URL const& url, StringView fingerprint, bool trust);
    void open_url_in_new_tab(URL::URL const&, Web::HTML::ActivateTab);
    void open_url_in_new_window(URL::URL const&, IsPrivate);
    // Opens a blank tab that an extension asked for from this view: one of the application's, or a view of this view's
    // own if the application has none, as in a headless browser.
    Optional<ViewImplementation&> open_blank_new_tab_for_extension(Web::HTML::ActivateTab, IsPrivate);
    void load(Web::HTML::PreparedNavigationDescriptor, WebContentPage::NavigationInitiator);
    void load(WebContentPage::NavigationFromPage);
    void open_navigation_in_new_tab(WebContentPage::NavigationFromPage, Web::HTML::ActivateTab);
    void open_navigation_in_new_window(WebContentPage::NavigationFromPage, IsPrivate);
    void set_next_history_visit_transition(HistoryVisitTransition transition) { m_history_visit_transition_for_next_load = transition; }
    void load_html(StringView);

    void reload(BypassCache = BypassCache::No, Optional<Web::HTML::CrossProcessId> only_document = {});
    // Does nothing once the tab shows another document.
    void run_command_for_document(Web::HTML::CrossProcessId document_id, DocumentCommand);
    void reload_for_webdriver_bidi(BypassCache, Utf16String navigation_id);
    void stop_loading();
    bool is_loading() const { return m_is_loading; }

    bool loads_page_after_crash() const;
    bool crash_overlay_active() const { return m_crash_state.has_value(); }
    String crash_overlay_failed_url() const;
    bool crash_overlay_is_for_memory_limit() const { return m_crash_state.has_value() && m_crash_state->exceeded_memory_limit; }
    Optional<ByteString> crash_report_name() const;
    Optional<String> crash_report_website() const;

    struct SessionHistoryTraversalItem {
        i32 step { 0 };
        URL::URL url;
    };
    static Web::UIEvents::KeyModifier history_traversal_key_modifier();
    void traverse_the_history_by_delta(int delta, Function<void()> on_ready = nullptr);
    void traverse_the_history_to_step(i32 step, Function<void()> on_ready = nullptr);
    [[nodiscard]] Vector<SessionHistoryTraversalItem> session_history_traversal_items(int direction) const;

    [[nodiscard]] SessionHistorySnapshot session_history_snapshot() const;
    [[nodiscard]] ErrorOr<void> restore_session_history_from_snapshot(SessionHistorySnapshot);
    // Gives the view a copy of another view's session history, and loads its current entry. Returns false, and changes
    // nothing, if no document was ever loaded for that entry.
    [[nodiscard]] bool copy_session_history_from(ViewImplementation const&);
    void copy_tab_state_from(u64 source_id, bool discarded);

    // The UI keeps the session history of a discarded tab. The Hub keeps what else the tab should have once it is
    // loaded again, until the UI restores or forgets it. The UI asks the Hub to keep it as it discards the tab.
    Optional<u64> keep_state_for_discarding(u64 generation);
    void restore_state_of_discarded_tab(u64 discarded_tab_state_id);
    static void forget_state_of_discarded_tab(u64 discarded_tab_state_id);

    // A view whose windows and tabs the application keeps tells it of each change to its session history.
    void set_reports_session_history(bool);

    void zoom_in();
    void zoom_out();
    void set_zoom(double zoom_level);
    void set_zoom_and_update_settings(double zoom_level);
    void set_zoom_is_per_tab(bool);
    bool zoom_is_per_tab() const { return m_zoom_is_per_tab; }
    void reset_zoom();
    double zoom_level() const { return m_zoom_level; }

    void set_device_pixel_ratio_for_testing(WebContentPage&, double device_pixel_ratio);
    double device_pixel_ratio() const { return m_device_pixel_ratio; }
    u64 viewport_generation() const { return m_viewport_generation; }

    Optional<u64> display_id() const { return m_display_id; }
    double maximum_frames_per_second() const { return m_maximum_frames_per_second; }
    Optional<float> high_dynamic_range_headroom() const { return m_high_dynamic_range_headroom; }
    // Sends the display metadata to every page hosting documents of the tab.
    void set_display_metadata(Optional<u64> display_id, double maximum_frames_per_second, Optional<float> high_dynamic_range_headroom);
    void set_frame_rate_capped(bool);

    struct ScreenRects {
        Vector<Web::DevicePixelRect> rects;
        // The available rects leave out what the system keeps for itself, such as a menu bar or a dock.
        Vector<Web::DevicePixelRect> available_rects;
        u32 main_screen_index { 0 };
    };
    // Sends the screens that screen_rects() reports to every page hosting documents of the tab.
    void update_screen_rects();
    void set_scales_frames_to_fit(bool);
    bool scales_frames_to_fit() const { return m_scales_frames_to_fit; }
    void enable_picture_in_picture_controls();
    void enqueue_input_event(Web::InputEvent);
    // A view that does not accept input drops the events it gets, such as one that the user cannot see yet.
    bool accepts_input() const { return m_accepts_input; }
    void set_accepts_input(bool accepts_input) { m_accepts_input = accepts_input; }
    // The page reporting on an event must be the one handling it.
    void did_finish_handling_input_event(Badge<WebContentPage>, WebContentPage const& reporting_page, u64 event_id, Web::EventResult event_result, Optional<Web::HTML::CrossProcessId> scrolling_navigable_id);
    void did_forward_input_event(Badge<WebContentPage>, WebContentPage const& reporting_page, u64 event_id, WebContentPage& endpoint);
    void did_forward_pinch_event(Badge<WebContentPage>, WebContentPage const& reporting_page, Web::PinchEvent const&, WebContentPage& endpoint);
    // Whether the page has yet to finish handling input that gives it user activation.
    bool is_delivering_user_activation_to(WebContentPage const&) const;
    bool take_paste_shortcut_handled_by(Badge<WebContentPage>, WebContentPage const&);
    bool is_running_clipboard_command_on(WebContentPage const&) const;
    void did_run_clipboard_command(Badge<WebContentPage>, WebContentPage const&);

    void did_insert_clipboard_item_written_by(URL::Origin, Web::Clipboard::SystemClipboardItem);
    bool is_clipboard_data_written_by(Web::Clipboard::SystemClipboardItem const&, URL::Origin const&) const;

    void request_paste_confirmation(URL::Origin const& reading_origin, Function<void(bool)> on_answer);
    // Answers the next popup once this many reads wait on it, since the reads arrive over another connection.
    void set_paste_confirmation_answer_for_testing(bool paste, u32 reads);
    // Consumes the activation of the earliest input giving the page activation that the page has yet to finish
    // handling, which leaves the input queued behind it the activation it gives.
    void consume_user_activation_of_input_in_flight_to(Badge<WebContentPage>, WebContentPage const&);
    // Consumes the activation of the input the page is handling, if that input gives activation.
    void consume_user_activation_of_input_handled_by(Badge<WebContentPage>, WebContentPage const&);
    // Opening a link in a new tab takes one key or mouse press the view delivered.
    bool take_input_to_open_link_in_new_tab(Badge<WebContentPage>, WebContentPage const&);
    void did_lose_input_event_endpoint(Badge<WebContentPage>, WebContentPage&, WebContentProcessLost);
    void did_consume_input_event_in_compositor(Badge<WebContentPage>, u64 event_id);
    void did_update_compositor_layers(Badge<WebContentPage>, Compositing::CompositorLayersDescription const&);
    void did_not_dispatch_input_event_through_compositor(Badge<WebContentPage>, u64 event_id);
    void did_dispatch_input_event_through_compositor(Badge<WebContentPage>, u64 event_id, bool performed_default_action);
    void discard_input_events_routed_through_lost_compositor(Badge<Application>);
    void handle_external_url(Badge<WebContentPage>, URL::URL, URL::Origin, bool has_transient_activation);
    void did_request_cursor_change(Badge<WebContentPage>, Gfx::Cursor);
    void did_enter_tooltip_area(Badge<WebContentPage>, ByteString title);
    void did_leave_tooltip_area(Badge<WebContentPage>);
    void did_change_picture_in_picture_player_controls_visibility(Badge<WebContentPage>, bool shown);
    bool picture_in_picture_controls_are_shown_for_testing() const { return picture_in_picture_controls_are_shown(); }
    bool picture_in_picture_player_controls_are_shown_for_testing() const { return m_picture_in_picture_player_controls_shown; }
    Gfx::Cursor const& page_cursor_for_testing() const { return m_page_cursor; }
    Optional<ByteString> const& page_tooltip_for_testing() const { return m_page_tooltip; }
    Optional<double> displayed_frame_device_pixel_ratio_for_testing() const
    {
        return m_backing_stores->displayed_frame().map([](auto const& frame) { return frame.device_pixel_ratio; });
    }

    String current_host_for_settings() const;

    void preferred_color_scheme_changed();
    bool websites_prefer_dark();
    // Sends the interface theme to the pages showing the browser's own pages, which follow it.
    void update_interface_color_scheme();
    void preferred_contrast_changed();
    void preferred_motion_changed();
    // Sends what every page holding part of the tab needs, even one that only represents the tab in its process.
    void send_tab_state(WebContentPage&);
    void send_system_theme_to_page(WebContentPage&);
    // Sends the theme to every page hosting documents of the tab, including the pages of out-of-process iframes.
    void update_system_theme(Core::AnonymousBuffer const&);

    void invalidate_document_cookie_versions(HashTable<String> const& changed_domains);
    void notify_cookies_changed(ReadonlySpan<HTTP::Cookie::Cookie> page_cookies, ReadonlySpan<HTTP::Cookie::Cookie> host_cookies);
    void listen_for_host_cookie_changes(DevTools::DevToolsDelegate::OnHostCookieChange);
    void stop_listening_for_host_cookie_changes();
    void notify_indexed_database_changed(JsonObject);

    // Tells DevTools what happened to a RequestServer request of a navigation the UI process fetches for the view,
    // under the id the view allocated for it.
    u64 allocate_ui_process_network_request_id() { return m_next_ui_process_network_request_id++; }
    bool has_devtools_client() const { return m_devtools_connected; }
    static bool is_ui_process_network_request_id(u64 request_id) { return request_id >= s_first_ui_process_network_request_id; }
    void did_receive_network_activity(u64 request_id, Web::Fetch::Engine::Event::TransportActivity const&);
    u64 add_indexed_database_change_listener(DevTools::DevToolsDelegate::OnIndexedDatabaseChange);
    void remove_indexed_database_change_listener(u64 listener_id);
    ErrorOr<Core::SharedVersionIndex> ensure_document_cookie_version_index(Badge<WebContentPage>, String const&);
    Optional<Core::SharedVersion> document_cookie_version(URL::URL const&) const;

    void notify_storage_changed(DevTools::DevToolsDelegate::StorageChange);
    u64 add_storage_change_listener(DevTools::DevToolsDelegate::OnStorageChange);
    void remove_storage_change_listener(u64 listener_id);
    bool has_storage_change_listeners() const { return !m_storage_change_listeners.is_empty(); }

    void inspect_indexed_databases(Web::IndexedDB::InspectionRequest, String const& host, JsonValue names, JsonValue options, DevTools::DevToolsDelegate::OnIndexedDBInspectionComplete);

    NonnullRefPtr<Core::Promise<ByteString>> selected_text();
    bool look_up_selected_text_at(Gfx::IntPoint widget_position);
    // The editing commands do nothing once the focused navigable shows another document than only_document.
    void select_all(Optional<Web::HTML::CrossProcessId> only_document = {});
    void undo(Optional<Web::HTML::CrossProcessId> only_document = {});
    void redo(Optional<Web::HTML::CrossProcessId> only_document = {});
    void set_editing_history_state(bool can_undo, bool can_redo);
    bool can_undo() const { return m_can_undo; }
    bool can_redo() const { return m_can_redo; }
    void find_in_page(Utf16String const& query, CaseSensitivity = CaseSensitivity::CaseInsensitive);
    void find_in_page_next_match();
    void find_in_page_previous_match();
    void find_in_page_end();

    void get_source();
    bool can_view_source() const;
    void did_start_showing_page_source();

    bool can_report_website_issue() const;
    void report_website_issue();

    void inspect_dom_tree(Function<void(ErrorOr<JsonValue>)>);
    void answer_devtools_request(String const& request, DevTools::DevToolsDelegate::OnRequestAnswered);
    void inspect_storage(Web::StorageAPI::StorageEndpointType, DevTools::DevToolsDelegate::OnStorageItemsReceived);
    void inspect_accessibility_tree(DevTools::DevToolsDelegate::OnAccessibilityTreeInspectionComplete);
    void request_accessibility_tree();
    void perform_accessibility_action(i64 node_id, String action, WebView::AccessibilityActionValue value = {});
    void start_node_picker(DevTools::DevToolsDelegate::OnNodePickerEvent);
    void stop_node_picker();
    void clear_node_picker();
    bool is_node_picker_active() const { return m_node_picker_active; }
    void start_point_picker(DevTools::DevToolsDelegate::OnPointPickerEvent);
    void stop_point_picker();
    void node_picker_hover(Web::DevicePixelPoint);
    void node_picker_pick(Web::DevicePixelPoint);
    void node_picker_preview(Web::DevicePixelPoint);
    void node_picker_cancel();

    void inspect_dom_node(Web::UniqueNodeID node_id, DOMNodeProperties::Type, Optional<Web::CSS::PseudoElement> pseudo_element, JsonValue options, DevTools::DevToolsDelegate::OnDOMNodePropertiesReceived);
    void inspect_grid_layouts(Web::UniqueNodeID root_node_id, DevTools::DevToolsDelegate::OnGridLayoutsReceived);
    void inspect_current_grid(Web::UniqueNodeID node_id, DevTools::DevToolsDelegate::OnCurrentGridReceived);
    void inspect_current_flexbox(Web::UniqueNodeID node_id, bool only_look_at_parents, DevTools::DevToolsDelegate::OnCurrentFlexboxReceived);
    void retrieve_devtools_sources(DevTools::DevToolsDelegate::OnSourcesReceived);
    void request_devtools_source(Web::HTML::ScriptRegistryIdentifier const&, DevTools::DevToolsDelegate::OnSourceReceived);
    void attach_debugger(DevTools::DevToolsDelegate::OnDebuggerPaused, DevTools::DevToolsDelegate::OnDebuggerResumed);
    void configure_debugger(DebuggerConfiguration);
    void detach_debugger();
    void interrupt_debugger();
    void resume_debugger(DebuggerResumeMode);
    void did_pause_debugger(Badge<WebContentPage>, DebuggerPause);
    void did_resume_debugger(Badge<WebContentPage>);
    void update_debugger_blackboxing(Utf16String, Vector<DebuggerBlackboxRange>, DebuggerBlackboxingOperation);
    void set_debugger_breakpoint(DebuggerBreakpointLocation, DebuggerBreakpointOptions, DevTools::DevToolsDelegate::OnDebuggerBreakpointOperationComplete);
    void remove_debugger_breakpoint(DebuggerBreakpointLocation, DevTools::DevToolsDelegate::OnDebuggerBreakpointOperationComplete);
    void retrieve_debugger_environments(u64 frame_id, DevTools::DevToolsDelegate::OnDebuggerEnvironmentsReceived);
    void evaluate_javascript_in_debugger_frame(u64 frame_id, String const&, DevTools::DevToolsDelegate::OnDebuggerEvaluationComplete);
    void retrieve_debugger_object_properties(u64 object_id, DebuggerObjectScope, DevTools::DevToolsDelegate::OnDebuggerObjectPropertiesReceived);
    void retrieve_debugger_source_positions(Web::HTML::ScriptRegistryIdentifier, DevTools::DevToolsDelegate::OnDebuggerSourcePositionsReceived);
    void resolve_dom_node_url(Optional<Web::UniqueNodeID> node_id, String const& url, DevTools::DevToolsDelegate::OnResolvedURLReceived);
    void complete_js_console_input(String const& input, DevTools::DevToolsDelegate::OnConsoleInputCompleted);
    void clear_inspected_dom_node();

    void highlight_dom_node(Web::UniqueNodeID node_id, Optional<Web::CSS::PseudoElement> pseudo_element);
    void clear_highlighted_dom_node();
    void highlight_flexbox(Web::UniqueNodeID node_id, JsonValue options);
    void clear_flexbox_highlight(Web::UniqueNodeID node_id);
    void highlight_grid(Web::UniqueNodeID node_id, JsonValue options);
    void clear_grid_highlight(Web::UniqueNodeID node_id);

    void listen_for_dom_changes(Function<void(String)>);
    void stop_listening_for_dom_changes();
    void did_connect_devtools_client();
    void did_disconnect_devtools_client();
    void start_sending_console_output(bool messages, bool errors);
    void get_dom_node_inner_html(Web::UniqueNodeID node_id, DevTools::DevToolsDelegate::OnDOMNodeHTMLReceived);
    void get_dom_node_outer_html(Web::UniqueNodeID node_id, DevTools::DevToolsDelegate::OnDOMNodeHTMLReceived);
    void set_dom_node_outer_html(Web::UniqueNodeID node_id, String const& html, Function<void(IPC::ReplyOr<Optional<Web::UniqueNodeID>>)>);
    void set_dom_node_text(Web::UniqueNodeID node_id, String const& text, Function<void(IPC::ReplyOr<Optional<Web::UniqueNodeID>>)>);
    void set_dom_node_tag(Web::UniqueNodeID node_id, Utf16FlyString const& name, Function<void(IPC::ReplyOr<Optional<Web::UniqueNodeID>>)>);
    void add_dom_node_attributes(Web::UniqueNodeID node_id, ReadonlySpan<Attribute> attributes, Function<void(IPC::ReplyOr<Optional<Web::UniqueNodeID>>)>);
    void replace_dom_node_attribute(Web::UniqueNodeID node_id, Utf16FlyString const& name, ReadonlySpan<Attribute> replacement_attributes, Function<void(IPC::ReplyOr<Optional<Web::UniqueNodeID>>)>);
    void create_child_element(Web::UniqueNodeID node_id, Function<void(IPC::ReplyOr<Optional<Web::UniqueNodeID>>)>);
    void insert_dom_node_before(Web::UniqueNodeID node_id, Web::UniqueNodeID parent_node_id, Optional<Web::UniqueNodeID> sibling_node_id, Function<void(IPC::ReplyOr<Optional<Web::UniqueNodeID>>)>);
    void clone_dom_node(Web::UniqueNodeID node_id, Function<void(IPC::ReplyOr<Optional<Web::UniqueNodeID>>)>);
    void remove_dom_node(Web::UniqueNodeID node_id, Function<void(IPC::ReplyOr<Optional<Web::UniqueNodeID>>)>);

    void list_style_sheets(DevTools::DevToolsDelegate::OnStyleSheetsReceived);
    void request_style_sheet_source(Web::CSS::StyleSheetIdentifier const&, DevTools::DevToolsDelegate::OnStyleSheetSourceReceived);

    void did_block_resource(Badge<WebContentPage>, URL::URL const&, StringView kind);
    void reset_blocked_resources();
    void notify_content_blocking_changed();
    ContentBlockingSnapshot content_blocking_snapshot() const;

    void debug_request(ByteString const& request, ByteString const& argument = {});

    void run_javascript(String const&);
    void js_console_input(String const&, DevTools::DevToolsDelegate::OnScriptEvaluationComplete);
    void evaluate_console_input(String const& source, DevTools::DevToolsDelegate::OnConsoleInputEvaluated);
    void exit_fullscreen();
    void deny_fullscreen_window();
    // The user lets go of the pointer, as with the default unlock gesture.
    void exit_pointer_lock();
    // The UI has the pointer that the view asked it to lock, see on_pointer_lock_change.
    void did_capture_pointer();
    void request_pointer_lock(Badge<WebContentPage>, WebContentPage&, Web::HTML::CrossProcessId document_id, bool has_transient_activation, IPC::Reply<Web::PointerLockResponse>);
    void release_pointer_lock(Badge<WebContentPage>, WebContentPage&, bool released_by_document);

    void set_is_fullscreen(Web::ViewportIsFullscreen is_fullscreen);
    Web::ViewportIsFullscreen is_fullscreen() const { return m_is_fullscreen; }

    void alert_closed();
    void before_unload_closed(bool accepted);
    void confirm_closed(bool accepted);
    void prompt_closed(Optional<Utf16String> const& response);

    // Asks the user for the credentials that the server at the URL challenges a navigation in the view for. The UI
    // shows one request at a time. Returns nothing if there is no UI to ask with, and the steps do not run then.
    enum class NavigatesTopLevelTraversable : u8 {
        No,
        Yes,
    };
    // The user gave credentials for a request that this one waited behind, which may be those that this one needs.
    struct CredentialsOfAnotherRequest { };
    // Nothing if the user gave no credentials.
    using AuthenticationResult = Variant<Empty, AuthenticationStore::Credentials, CredentialsOfAnotherRequest>;
    using AuthenticationRequestId = u64;
    Optional<AuthenticationRequestId> request_authentication(URL::URL const&, NavigatesTopLevelTraversable, Function<void(AuthenticationResult)> on_complete);
    // The steps of a cancelled request do not run.
    void cancel_authentication_request(AuthenticationRequestId);
    void authentication_closed(AuthenticationRequestId, Optional<AuthenticationStore::Credentials>);
    // Nothing unless the page is covered, which it stays for as long as anything keeps this.
    RefPtr<PageCoverHold> page_cover_hold() const { return m_page_cover_hold.strong_ref(); }
    void color_picker_update(u64 picker_id, Optional<Color> picked_color, Web::HTML::ColorPickerUpdateState state);
    void date_picker_closed(Optional<Utf16String> picked_value);
    void file_picker_closed(Vector<Web::HTML::SelectedFile> selected_files);
    void select_dropdown_closed(Optional<u32> const& selected_item_id);

    void copy_selection(Optional<Web::HTML::CrossProcessId> only_document = {});
    void cut_selection(Optional<Web::HTML::CrossProcessId> only_document = {});
    void paste_from_clipboard(Web::Clipboard::PasteMode, Optional<Web::HTML::CrossProcessId> only_document = {});

    // Used by platform input methods to drive marked/preedit-text composition, and to query the on-screen caret
    // position for placing IME overlays.
    struct InputMethodState {
        // The most code units that a renderer reports on each side of the cursor.
        static constexpr size_t MAX_SURROUNDING_TEXT_LENGTH = 1024;

        bool is_enabled { false };
        // The focused field holds sensitive data, such as a password.
        bool is_sensitive { false };
        i32 cursor_position { 0 };
        i32 anchor_position { 0 };
        Utf16String text_before_cursor;
        Utf16String text_after_cursor;
        Optional<Web::DevicePixelRect> caret_rect;
        // The kind of virtual keyboard the focused field asks for.
        Web::HTML::InputMode input_mode { Web::HTML::InputMode::Text };
    };

    void set_marked_text_from_input_method(Utf16String const& text);
    void commit_text_from_input_method(Utf16String const& text, i32 replacement_start = 0, i32 replacement_length = 0);
    void unmark_text_from_input_method();
    InputMethodState const& input_method_state() const { return m_input_method_state; }
    void set_input_method_state(Badge<WebContentPage>, InputMethodState);

    Web::HTML::MuteState page_mute_state() const { return m_mute_state; }
    // Absent if the mute state never changed, and empty if the user last changed it.
    Optional<String> const& last_mute_extension_id() const { return m_last_mute_extension_id; }
    void toggle_page_mute_state();
    void set_page_mute_state(Web::HTML::MuteState, String const& extension_id = {});

    // The tab plays audio while the AudioServer has recently heard any page of it.
    void update_audibility(Badge<WebContentPage>) { update_audibility(); }
    void did_release_page(Badge<CanonicalTraversable>);
    bool is_playing_audio() const { return m_tab_indicators.is_active(TabIndicator::PlayingAudio); }

    // The tab captures from a device while the helper that serves it holds a capture stream for any page of it.
    void update_capture(Badge<WebContentPage>, CaptureDevice device) { update_capture(device); }
    bool is_capturing(CaptureDevice device) const { return m_tab_indicators.is_active(tab_indicator_of(device)); }

    // The tab shares a display while a display capture session of its documents is live.
    void update_display_sharing(Badge<DisplayCaptureManager>);
    bool is_sharing_display() const { return m_tab_indicators.is_active(TabIndicator::SharingDisplay); }
    // What the tab shares, which its indicator goes on showing while it lingers.
    Vector<ScreenCapture::SourceDescription> const& shared_display_sources() const { return m_shared_display_sources; }
    // Stops what the tab shares, and the selection it waits for, as the user does in the UI.
    void stop_sharing_display();
    // Has the user of the tab choose a monitor or a window to share with the document of the origin, in the browser's
    // own picker, which the UI answers with nothing when the user cancels it, unless the choice is withdrawn first.
    void request_display_capture_choice(u64 choice_id, ScreenCapture::SelectionOptions, URL::Origin const& origin_of_asking_document);
    void answer_display_capture_choice(u64 choice_id, Optional<DisplayCaptureChoice> const&);
    void withdraw_display_capture_choice(u64 choice_id);
    // In tests, the next display capture request of the tab chooses its source in the browser's picker, which answers it
    // this way rather than asking.
    void set_next_display_capture_choice_for_testing(ScreenCapture::BrowserPickerAnswerForTesting answer) { m_next_display_capture_choice_for_testing = answer; }
    bool has_next_display_capture_choice_for_testing() const { return m_next_display_capture_choice_for_testing.has_value(); }
    bool display_capture_choice_is_open_for_testing() const { return m_open_display_capture_choice_for_testing.has_value(); }
    void reset_display_capture_choice_for_testing();

    // What the tab does that the user would notice stopping, which keeps it from being discarded unless the user unloads
    // it.
    DiscardBlockers discard_blockers_of_activity(MonotonicTime now) const;
    // Whether the tab was asked to close since it was last shown.
    bool was_asked_to_close() const { return m_was_asked_to_close; }
    void end_extension_discard();

    bool tab_indicator_visible(TabIndicator indicator) const { return m_tab_indicators.is_visible(indicator); }
    Vector<TabIndicator> visible_tab_indicators() const { return m_tab_indicators.visible_indicators(); }
    Vector<bool> const& playing_audio_indicator_transitions() const { return m_playing_audio_indicator_transitions; }
    void did_change_screen_wake_lock_state(Badge<WebContentPage>, Web::ScreenWakeLockState);

    void did_reset_state_for_testing(Badge<WebContentPage>, Web::HTML::SessionHistoryEntryDescriptor);
    bool capture_session_history_snapshot_for_testing(Badge<WebContentPage>);
    bool restore_captured_session_history_snapshot_for_testing(Badge<WebContentPage>);
    void record_reported_session_history_for_testing(Badge<WebContentPage>);
    String reported_session_history_for_testing(Badge<WebContentPage>) const;
    void did_start_webdriver_navigation();
    void load_for_webdriver_navigation(URL::URL const&);
    String ui_process_session_history_for_testing(Badge<WebContentPage>) const;
    JsonValue webdriver_session_history() const;
    void wait_for_webdriver_navigation_completion(Optional<u64> page_load_timeout, Function<void(Web::WebDriver::Response)>);
    void run_webdriver_content_command(u64 command_id, Web::WebDriver::SessionBrowsingContext, String const& name, JsonValue payload, Vector<String> arguments);
    // https://w3c.github.io/webdriver-bidi/#commands
    void run_webdriver_bidi_content_command(u64 command_id, Web::HTML::CrossProcessId navigable_id, String const& method, JsonValue params);
    void run_webdriver_commands_waiting_for_a_document(Badge<CanonicalTraversable>);
    void did_set_webdriver_current_browsing_context(Badge<WebContentPage>, WebContentPage const&, u64 command_id, Web::HTML::CrossProcessId navigable_id);
    void enqueue_webdriver_mouse_event(Badge<WebContentPage>, Web::MouseEvent, Function<void()> on_handled);
    void enqueue_pinch_event_for_testing(Badge<WebContentPage>, Web::PinchEvent);
    void did_lose_page(Badge<CanonicalTraversable>, WebContentPage&, WebContentProcessLost);
    void move_pending_webdriver_commands_to_new_host(Badge<CanonicalNavigable>, Web::HTML::CrossProcessId navigable_id, WebContentPage& old_host, WebContentPage& new_host);
    void set_webdriver_current_browsing_context_to_top_level();
    // NB: None is the top-level traversable.
    Optional<Web::HTML::CrossProcessId> const& webdriver_current_navigable_id() const { return m_webdriver_current_navigable_id; }
    void switch_webdriver_to_parent_frame(Function<void(Web::WebDriver::Response)> on_complete);
    void did_close_browsing_context(Badge<WebContentPage>);
    void close_discarded_tab_for_webdriver(Function<void(Web::WebDriver::Response)>);
    void run_webdriver_user_prompt_handling(Function<void(Web::WebDriver::Response)> on_complete);
    void did_open_user_prompt(Badge<WebContentPage>);

    // NB: Under WebDriver, a renderer has some of the browser's powers only while it runs a command that needs them.
    bool is_running_webdriver_command_to_select_file(WebContentPage const&, u64 command_id, StringView path) const;
    Optional<URL::URL> url_of_webdriver_cookie_command_running_in(WebContentClient const&) const;
    bool is_running_webdriver_input_command_in(WebContentPage const&) const;
    bool is_running_webdriver_window_command_in(WebContentPage const&) const;
    static Optional<ViewImplementation&> find_view_by_handle(StringView);
    void did_change_background_color(Badge<WebContentPage>, Gfx::Color);
    Gfx::Color page_background_color() const { return m_page_background_color; }

    PageBackingStores const& backing_stores() const { return *m_backing_stores; }
    void did_allocate_backing_stores(Badge<WebContentPage>, Vector<i32> bitmap_ids, Vector<Gfx::SharedImage> backing_stores);
    void did_add_backing_stores(Badge<WebContentPage>, Vector<i32> bitmap_ids, Vector<Gfx::SharedImage> backing_stores);
    void did_retire_backing_stores(Badge<WebContentPage>, ReadonlySpan<i32> bitmap_ids);
    void install_backing_stores(Vector<i32> bitmap_ids, Vector<Gfx::SharedImage> backing_stores);

    enum class ScreenshotType {
        Visible,
        Full,
    };
    NonnullRefPtr<Core::Promise<LexicalPath>> take_screenshot(ScreenshotType);
    void take_and_save_screenshot(ScreenshotType);
    void save_screenshot(Gfx::Bitmap const&);
    NonnullRefPtr<Core::Promise<LexicalPath>> take_dom_node_screenshot(Web::UniqueNodeID);
    virtual void did_receive_screenshot(Badge<ViewImplementation>, Gfx::ShareableBitmap const&);

    NonnullRefPtr<Core::Promise<String>> request_internal_page_info(PageInfoType);

    ErrorOr<LexicalPath> dump_gc_graph();

    void request_close();
    void request_close_preflight(Function<void(bool)> on_complete);
    Function<void()> prepare_for_close_without_prompting();
    void force_close();
    void prepare_for_immediate_close();
    void close_tab_for_testing();
    bool needs_beforeunload_check() const;
    bool had_user_edits() const;

    struct NavigationListener {
        Function<void(URL::URL const&)> on_load_start;
        Function<void(URL::URL const&)> on_load_finish;
    };
    u64 add_navigation_listener(NavigationListener);
    void remove_navigation_listener(u64 listener_id);

    Function<void()> on_ready_to_paint;
    Function<void(TabPerformanceStats const&)> on_performance_stats;
    Function<void(Compositing::CompositorLayersDescription const&)> on_compositor_layers_change;
    Function<String(Web::HTML::ActivateTab, Web::HTML::WebViewHints, CanonicalTraversable&)> on_new_web_view;
    Function<void()> on_activate_tab;
    // Makes the tab the current tab of its window, and brings the window to the front.
    Function<void()> on_activate_tab_and_window;
    Function<void()> on_close;
    // The size in CSS pixels that the content of an extension's popup asks for, which nothing has checked.
    Function<void(Gfx::IntSize, Web::DevicePixelSize viewport_size)> on_preferred_size_change;
    // A document in an extension's popup paints something, or content, for the first time.
    Function<void(Web::HTML::CrossProcessId document_id, bool is_contentful, u64 frame_generation)> on_first_paint;
    Function<void()> on_frame_presented;
    Function<void(URL::URL const&)> on_link_hover;
    Function<void()> on_link_unhover;
    Function<void(Utf16String const&)> on_title_change;
    Function<void(URL::URL const&)> on_url_change;
    Function<void()> on_load_start;
    Function<void(URL::URL const&)> on_load_finish;
    Function<void(bool)> on_loading_state_change;
    Function<void()> on_top_level_navigation_commit;
    Function<void()> on_browser_history_traversal_complete;
    Function<void(u64 request_id, ExtensionMenu const&)> on_refresh_extension_menu;
    Function<void(DictionaryLookup const&, Gfx::IntPoint)> on_request_dictionary_lookup;
    Function<void(Optional<Gfx::Bitmap const&>, Optional<URL::URL const&> icon_url)> on_favicon_change;
    Function<void(Gfx::Cursor const&)> on_cursor_change;
    Function<void()> on_input_method_state_change;
    Function<void(ByteString const&)> on_enter_tooltip_area;
    Function<void()> on_leave_tooltip_area;
    Function<void(ContentBlockingSnapshot const&)> on_content_blocking_change;
    Function<void(URL::Origin const& origin, Utf16String const& message)> on_request_alert;
    // The page whose dialog or picker is open is gone, so nothing waits for an answer.
    Function<void()> on_withdraw_dialog;
    Function<void()> on_withdraw_color_picker;
    Function<void()> on_withdraw_date_picker;
    Function<void()> on_withdraw_file_picker;
    Function<void(String const& source, Function<void(bool)> on_complete)> on_request_before_unload;
    Function<void(URL::Origin const& origin, Utf16String const& message)> on_request_confirm;
    Function<void(URL::Origin const& origin, Utf16String const& message, Utf16String const& default_)> on_request_prompt;
    Function<void(Utf16String const& message)> on_request_set_prompt_text;
    Function<void(AuthenticationRequestId, URL::URL const&, NavigatesTopLevelTraversable)> on_request_authentication;
    Function<void(AuthenticationRequestId)> on_cancel_authentication_request;
    Function<void(bool is_covered)> on_page_cover_change;
    Function<void()> on_before_browser_initiated_navigation;
    Function<void(Web::InputEvent const&)> on_history_traversal_from_input;
    Function<void(URL::URL const&, URL::Origin const&, ExternalURLHandler const&, Function<void(bool)>)> on_request_external_url_confirmation;
    Function<void()> on_request_accept_dialog;
    Function<void()> on_request_website_issue_report;
    Function<void()> on_request_screenshot;
    Function<void()> on_request_dismiss_dialog;
    Function<void(u64 sequence, EncodedAccessibilityTree)> on_accessibility_tree_received;
    Function<void(u64 base_sequence, u64 sequence, EncodedAccessibilityTreeDelta)> on_accessibility_tree_changed;
    Function<void(i64)> on_accessibility_focus_changed;
    Function<void(String)> on_dom_changes_received;
    Function<void(Web::HTML::ScriptRegistryDescription)> on_devtools_source_available;
    DevTools::DevToolsDelegate::OnDebuggerPaused on_debugger_paused;
    DevTools::DevToolsDelegate::OnDebuggerResumed on_debugger_resumed;
    Function<void(ConsoleOutput)> on_console_message;
    Function<void(u64 request_id, URL::URL const&, ByteString const&, Vector<HTTP::Header> const&, ByteBuffer, Optional<String>, String, bool, Web::Fetch::Infrastructure::RequestPriority)> on_network_request_started;
    Function<void(u64 request_id, u32 status_code, Optional<String> const&, Vector<HTTP::Header> const&, Requests::CacheState)> on_network_response_headers_received;
    Function<void(u64 request_id, ByteBuffer)> on_network_response_body_received;
    Function<void(u64 request_id, u64 body_size, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError> const&)> on_network_request_finished;
    Function<void()> on_restore_window;
    Function<void(Gfx::IntPoint)> on_reposition_window;
    Function<void(Gfx::IntSize)> on_resize_window;
    Function<void()> on_maximize_window;
    Function<void()> on_minimize_window;
    Function<void()> on_fullscreen_window;
    Function<void()> on_exit_fullscreen_window;
    // The UI locks the pointer and answers with did_capture_pointer(), or with exit_pointer_lock() if it cannot, and lets
    // go of the pointer as the lock ends. The host of the document that locks the pointer, which the UI names to the
    // user, is empty for an opaque origin.
    Function<void(bool locked, String const& host)> on_pointer_lock_change;
    Function<void(u64 picker_id, Color current_color)> on_request_color_picker;
    Function<void(Utf16String const& input_type, Utf16String const& value, Utf16String const& minimum, Utf16String const& maximum)> on_request_date_picker;
    Function<void(WebContentPage& requesting_page, u64 request_id, Web::HTML::CrossProcessId document_id, IPC::Reply<WebView::GeolocationPositionData, Optional<u16>>)> on_request_geolocation_position;
    Function<void(WebContentPage& requesting_page, u64 request_id, Web::HTML::CrossProcessId document_id)> on_start_geolocation_position_watch;
    Function<void(WebContentPage& requesting_page, u64 request_id)> on_stop_geolocation_position_watch;
    Function<void(PermissionPromptRequest const&, PermissionPromptCallback)> on_request_permission;
    Function<void()> on_cancel_permission_prompts;
    Function<void(Function<void(bool)>)> on_request_paste_confirmation;
    Function<void()> on_cancel_paste_confirmation;
    // See request_display_capture_choice() and withdraw_display_capture_choice().
    Function<void(u64 choice_id, ScreenCapture::SelectionOptions, URL::Origin const& origin_of_asking_document)> on_request_display_capture_choice;
    Function<void(u64 choice_id)> on_withdraw_display_capture_choice;
    // Asks the user to choose among the options of a WebAuthn ceremony for the Relying Party: the accounts of the
    // passkeys to sign in with, or the authenticators to create a passkey on. The answer is the index of one, or
    // nothing when the user chooses none. With no accounts, there is no passkey for the Relying Party, which the
    // user is told before the answer of nothing.
    Function<void(PasskeyChoiceKind, String const& rp_id, Vector<Utf16String> const& options, PasskeyChoiceCallback)> on_request_passkey_choice;
    // Tells the user to connect and touch a security key, until the prompt is dismissed. The answer comes only when
    // the user cancels. With a QR code, which has a byte for each module of its square, the user can scan the code
    // with a phone instead.
    Function<void(SecurityKeyPromptKind, String const& rp_id, ReadonlyBytes qr_code, Function<void()> on_cancel)> on_request_security_key_prompt;
    // Tells the user in that prompt how far the ceremony is with a phone.
    Function<void(PhonePromptState)> on_update_phone_prompt;
    // Takes away what the user is being shown or asked for a WebAuthn ceremony, when it went on or ended without the
    // user. A question that is open then has no answer. A message stays.
    Function<void()> on_dismiss_passkey_prompt;
    // Asks the user for the PIN that the reason names, of their security key or of the passkeys that the browser
    // keeps. The answer is nothing when the user gives none.
    Function<void(PinPromptReason, String const& rp_id, Function<void(Optional<String>)> on_pin)> on_request_pin;
    Function<void(PasskeyMessage, String const& rp_id)> on_show_passkey_message;
    Function<void(TabIndicator, bool visible)> on_tab_indicator_change;
    Function<void(Web::HTML::FileFilter const& accepted_file_types, Web::HTML::AllowMultipleFiles)> on_request_file_picker;
    Function<void(Gfx::IntPoint position, Utf16String const& message)> on_show_validation_message;
    Function<void(Gfx::IntRect select_rect, float item_font_size, Vector<Web::HTML::SelectItem> items)> on_request_select_dropdown;
    Function<void(Gfx::IntRect select_rect, float item_font_size, Vector<Web::HTML::SelectItem> items)> on_update_select_dropdown;
    Function<void()> on_close_select_dropdown;
    Function<void(Web::KeyEvent const&)> on_finish_handling_key_event;
    Function<void(Web::MouseEvent const&, Web::EventResult)> on_finish_handling_mouse_event;
    Function<void(Compositing::PictureInPictureControl)> on_picture_in_picture_control_activated;
    Function<void(Web::DragEvent const&)> on_finish_handling_drag_event;
    Function<void(String const&)> on_test_finish;
    Function<void(double milliseconds)> on_set_test_timeout;
    Function<void(JsonValue)> on_reference_test_metadata;
    Function<void(size_t current_match_index, Optional<size_t> const& total_match_count)> on_find_in_page;
    Function<void(Gfx::Color)> on_theme_color_change;
    Function<void(Gfx::Color)> on_page_background_color_change;
    Function<void(Web::ScreenWakeLockState)> on_screen_wake_lock_state_changed;
    enum class WebContentCrashReason {
        ProcessCrash,
        RejectedIPC,
        ExceededMemoryLimit,
        CouldNotLoadSavedPage,
    };
    Function<void(WebContentCrashReason)> on_web_content_crashed;
    Function<void(bool)> on_crash_overlay_state_change;
    Function<void()> on_crash_report_saved;
    Function<void()> on_web_content_process_change_for_cross_site_navigation;

    void did_request_page_context_menu(Badge<WebContentPage>, WebContentPage& requesting_page, Gfx::IntPoint content_position, Web::ContextMenuForInputEventsTarget for_input_events_target, Optional<Utf16String> misspelled_word, Optional<u64> text_fragment_generation_id);
    void activate_spelling_menu_action_for_testing(Badge<WebContentPage>, WebContentPage& requesting_page, Web::SpellingMenuActionForTesting, u32 guess_index);

    void did_request_spell_check(Badge<WebContentPage>, Utf16String text, IPC::Reply<Vector<Web::SpellingError>>);
    void did_request_writing_suggestion(Badge<WebContentPage>, Utf16String text, u32 caret_offset, IPC::Reply<Optional<Web::WritingSuggestion>>);
    void did_request_text_replacement(Badge<WebContentPage>, Utf16String text, IPC::Reply<Optional<Web::TextReplacement>>);
    void reset_spell_checking();
    void did_request_link_context_menu(Badge<WebContentPage>, WebContentPage& requesting_page, Gfx::IntPoint content_position, WebContentPage::NavigationFromPage, Optional<ByteString> download_filename, Utf16String const& selected_text, Optional<u64> text_fragment_generation_id);
    void did_request_image_context_menu(Badge<WebContentPage>, WebContentPage& requesting_page, Gfx::IntPoint content_position, WebContentPage::NavigationFromPage, bool image_can_be_copied, Optional<WebContentPage::NavigationFromPage> link_navigation, Optional<ByteString> link_download_filename, Optional<String> image_mime_type, Web::HTML::ResourceRequestSettings const&);
    void did_request_media_context_menu(Badge<WebContentPage>, WebContentPage& requesting_page, Gfx::IntPoint content_position, Web::MediaContextMenu, Optional<WebContentPage::NavigationFromPage>, Web::HTML::ResourceRequestSettings const&);

    void did_request_color_picker(Badge<WebContentPage>, WebContentPage& requesting_page, u64 request_id, Color current_color);
    void did_withdraw_color_picker(Badge<WebContentPage>, WebContentPage&);
    void did_request_date_picker(Badge<WebContentPage>, WebContentPage& requesting_page, Utf16String input_type, Utf16String value, Utf16String minimum, Utf16String maximum, IPC::Reply<Optional<Utf16String>>);
    void did_request_file_picker(Badge<WebContentPage>, WebContentPage& requesting_page, Web::HTML::FileFilter const& accepted_file_types, Web::HTML::AllowMultipleFiles, IPC::Reply<Vector<Web::HTML::SelectedFile>>);
    void did_request_select_dropdown(Badge<WebContentPage>, WebContentPage& requesting_page, Gfx::IntRect select_rect, float item_font_size, Vector<Web::HTML::SelectItem> items, IPC::Reply<Optional<u32>>);
    void did_update_select_dropdown(Badge<WebContentPage>, WebContentPage& requesting_page, Gfx::IntRect select_rect, float item_font_size, Vector<Web::HTML::SelectItem> items);

    // Something the UI shows about this view may have changed, like whether it can undo or show its source.
    virtual void did_change_state() { }

    // The browsing context has closed. The frontend may still own the view until it handles on_close.
    virtual void did_unregister_view_id() { }

    // Whether the UI can discard the view, and how it is asked to.
    virtual bool supports_discarding() const { return false; }
    virtual void did_request_discard(u64) { }

    virtual void did_change_session_history(SessionHistorySnapshot const&, URL::URL const&) { }

    // The application keeps browsing history: this view visited a page, or learned the title of one it visited.
    virtual void did_visit_page(URL::URL const&, Optional<String> const&, HistoryVisitTransition) { }
    virtual void did_change_visited_page_title(URL::URL const&, String const&) { }

    bool can_navigate_back() const { return m_can_navigate_back; }
    bool can_navigate_forward() const { return m_can_navigate_forward; }

    // What the application offers in a context menu, it asks the view to do.
    void inspect_context_menu_element();
    // Only one client can listen. An element that the user chose while none did goes to the next one, if the tab still
    // shows the page by then.
    void listen_for_inspect_element_requests(DevTools::DevToolsDelegate::OnInspectElementRequest);
    void stop_listening_for_inspect_element_requests();
    void replace_context_menu_misspelling(Utf16String const&);
    void ignore_misspelling(Utf16String const&);
    void learn_misspelling(Utf16String const&);
    void do_context_menu_navigation_action(u64 context_menu_id, ContextMenuNavigationTarget, ContextMenuNavigationAction);
    void do_context_menu_media_action(Web::MediaContextMenuAction);
    void copy_context_menu_image();
    void set_context_menu_media_playback_rate(double);

    PageTranslation& page_translation() { return *m_page_translation; }
    PageKeeper& page_keeper() { return *m_page_keeper; }

    WebContentPage& page() const;

    virtual Web::DevicePixelSize viewport_size() const = 0;
    virtual Gfx::IntPoint to_content_position(Gfx::IntPoint widget_position) const = 0;
    virtual Gfx::IntPoint to_widget_position(Gfx::IntPoint content_position) const = 0;

protected:
    // Asks the Compositor for a screenshot that the page is then sent the request for, and that did_receive_screenshot()
    // is called with.
    Compositing::ScreenshotRequestId request_screenshot_of_page();

    virtual void did_request_context_menu(ContextMenuRequest) { }
    virtual void did_make_link_to_highlight(Optional<URL::URL>) { }

    void traverse_the_history_by_delta_impl(int delta, Function<void()> on_ready);
    void will_apply_history_traversal_step(Web::HTML::CrossProcessId operation_id);
    void did_apply_top_level_history_traversal_step(Web::HTML::CrossProcessId operation_id);
    void did_finish_history_traversal(Web::HTML::CrossProcessId operation_id);
    void did_commit_history_step();
    void did_resume_history_traversal(size_t previous_step_index);

    virtual Web::Clipboard::SystemClipboardItem clipboard_item() const;
    virtual void read_clipboard_item(Function<void(Web::Clipboard::SystemClipboardItem)>) const;
    virtual void insert_clipboard_item(Web::Clipboard::SystemClipboardItem);

    virtual void did_accept_presented_backing_store(i32, Gfx::IntRect) { }
    virtual void did_present_frame_in_remote_layer(Gfx::IntSize, double device_pixel_ratio) { (void)device_pixel_ratio; }
    // Lets the Compositor paint into a backing store again. A view whose frames something else still reads may wait
    // for that to finish first.
    virtual void release_backing_store(i32 bitmap_id);
    static Gfx::IntRect rect_fitting_frame(Gfx::IntSize frame_size, Gfx::IntSize target_size);

    static constexpr auto ZOOM_STEP = 0.1;

    virtual Core::AnonymousBuffer system_theme() { return {}; }
    virtual Optional<ScreenRects> screen_rects() const { return {}; }
    void update_compositor_display_metadata(WebContentPage&);

    explicit ViewImplementation(IsPrivate = IsPrivate::No);

    void set_owner_view(ViewImplementation& owner_view);

    void did_update_url();
    void settle_permission_prompt(PermissionPromptRequest const&, Web::Permissions::PromptOutcome);
    void report_permission_presence();
    void update_location_in_use();
    void ignore_pending_permission_prompts();
    void settle_paste_confirmation(u64 id, bool accepted);
    void cancel_paste_confirmation();
    void answer_paste_confirmation_if_ready_for_testing();
    void set_document_title(Utf16String);
    void set_title(Utf16String);
    void set_favicon(Optional<Gfx::Bitmap const&>, Optional<URL::URL const&> icon_url = {}, Web::HTML::FaviconChangeCause = Web::HTML::FaviconChangeCause::Page);
    bool shows_background_activity() const;
    void save_history_for_discard();
    void did_save_history_for_discard();
    void run_after_queued_history_steps(Function<void()>);
    void run_after_queued_history_steps_of_discard(Function<void()>);
    void finish_discard_request();
    void end_discard_request();
    Optional<u64> commit_discard();
    void discard_document();
    void stop_counting_as_owned_view();
    void start_being_hidden();
    void for_each_process_that_discarding_ends(Function<void(WebContentClient&)> const&) const;
    Optional<URL::URL const&> browser_ui_load_url() const;
    void update_displayed_url();
    // Nothing draws in a new tab, nor in a crashed one until another document is active in it.
    bool page_can_draw() const;
    void start_browser_ui_load_timer();
    void stop_showing_overdue_load();
    void did_start_navigation();
    void did_finish_navigation();
    void did_end_uncommitted_navigation(StringView reason);
    void set_loading_state(bool);
    void complete_webdriver_navigation_completion(u64 request_id, Web::WebDriver::Response);
    void set_webdriver_current_browsing_context(CanonicalNavigable const&);
    enum class WebDriverNavigationCompletionSource : u8 {
        CrashRecovery,
        Load,
        HistoryTraversal,
    };
    void begin_webdriver_navigation(WebDriverNavigationCompletionSource, Optional<Web::HTML::CrossProcessId> history_operation_id = {});
    void complete_webdriver_navigation();
    void complete_webdriver_history_traversal(Web::HTML::CrossProcessId operation_id);
    void update_navigation_action_state();
    void did_not_apply_reload();
    void did_not_activate_history_traversal_load();
    void notify_load_finish();
    void notify_session_history_changed();
    void dump_session_history(StringView reason) const;
    void recover_current_session_history_entry_with_history_operation();
    void reconstruct_current_session_history_entry_with_history_operation(StringView reason);
    NonnullRefPtr<Core::Promise<Empty>> reset_state_for_testing();

    virtual void update_zoom();

    // The view to show a tab or window opened from this view in, or null for the application to open one of its own.
    virtual ViewImplementation* create_view_for_new_tab_or_window(IsPrivate) { return nullptr; }
    void apply_zoom_for_current_host();
    void send_force_dark_to_embedded_page(WebContentPage&) const;
    void send_force_dark_to_embedded_pages() const;

    void handle_resize();
    void send_viewport_to_page(WebContentPage&);
    void cancel_page_requests();
    void end_requests_after_window_close();
    void send_debugger_state_to_page(WebContentPage&);
    void set_debugger_paused(bool);
    bool handle_picture_in_picture_controls_mouse_event(Web::MouseEvent const&);
    void set_picture_in_picture_controls_shown(bool);
    bool picture_in_picture_controls_are_shown() const { return m_picture_in_picture_controls_shown || m_picture_in_picture_player_controls_shown; }
    struct UIOverlayPosition {
        Gfx::IntPoint position;
        Gfx::IntSize viewport_size;
        double device_pixel_ratio { 1.0 };
    };
    UIOverlayPosition ui_overlay_position(Web::DevicePixelPoint) const;
    template<typename Action, typename ButtonsForViewport>
    Optional<Action> handle_ui_overlay_mouse_event(Compositing::OverlayPointerState<Action>&, Web::MouseEvent const&, ButtonsForViewport const&);
    bool is_ui_overlay_hovered() const { return m_debugger_overlay_pointer_state.hovered_action().has_value() || m_picture_in_picture_controls_pointer_state.hovered_action().has_value(); }
    void apply_cursor();
    void apply_tooltip();
    void set_page_background_color_to_system_canvas(bool dark);
    void set_page_background_color(Gfx::Color);
    Gfx::Color preferred_canvas_background_color() const;
    Web::CSS::PreferredColorScheme preferred_color_scheme_for_page(WebContentPage const&) const;

    ErrorOr<void> initialize_tab(Web::HTML::VisibilityState, Optional<CanonicalTraversable&> = {});
    void display_traversable(CanonicalTraversable&, Web::HTML::VisibilityState);
    void display_page_changed(RefPtr<WebContentPage> previous_page);
    void cancel_all_native_geolocation_requests();
    void geolocation_settings_changed();
    void send_geolocation_emulated_position(WebContentPage&);
    WebContentPage& focused_navigable_host() const;
    void reset_page_media_state();
    void apply_page_mute_state();
    void update_audibility();
    void update_capture(CaptureDevice);

    void load(Web::HTML::PreparedNavigationDescriptor, WebContentPage::NavigationInitiator, ShowPendingURL);
    void clear_deferred_first_load();
    Optional<NavigationToRetry> navigation_to_retry_for(CanonicalNavigation const&) const;
    void retry_navigation(NavigationToRetry, Web::Bindings::NavigationHistoryBehavior);

    struct CrashState;
    void discard_input_for_web_content_process_crash();
    CrashState crash_state_for_web_content_process_crash() const;
    void did_lose_web_content_process(WebContentCrashReason, CrashState);
    void handle_lost_web_content_process();
    void handle_web_content_process_crash(WebContentCrashReason, CrashState);
    void did_save_crash_report(ByteString report_name);
    [[nodiscard]] bool respawn_web_content_process_after_crash();
    [[nodiscard]] bool create_page_for_lost_document();
    [[nodiscard]] bool ensure_open_page();
    [[nodiscard]] bool prepare_for_navigation();
    void prepare_for_navigation_after_crash(Web::HTML::PreparedNavigationDescriptor const&, WebContentPage::NavigationInitiator const&, ShowPendingURL);
    void set_crash_state(Optional<CrashState>);

    virtual void languages_changed() override;
    virtual void content_settings_changed() override;
    virtual void browsing_behavior_changed() override;
    virtual void autoplay_settings_changed() override;
    virtual void permission_settings_changed(Web::Permissions::PermissionName name) override;
    virtual void global_privacy_control_changed() override;
    virtual void config_variable_changed(ConfigVariableID) override;

    struct PendingContextMenu;
    void send_context_menu_request(ContextMenuRequest, Gfx::IntPoint content_position, Optional<String> const& selected_text = {}, Optional<Web::PageId> selection_page = {});
    void handle_external_url(URL::URL, URL::Origin, bool has_transient_activation);
    void handle_external_url_from_user_input(URL::URL const&);
    void complete_external_url_request();
    void process_next_external_url_request();
    void request_text_fragment_url(Optional<u64> generation_id);
    void request_context_menu_dictionary_lookup(Function<void(Optional<DictionaryLookup> const&)> on_complete);
    NonnullRefPtr<Core::Promise<Optional<DictionaryLookup>>> request_dictionary_lookup(Optional<Web::DevicePixelPoint>);
    void finish_closing_browsing_context();
    void leave_browser();
    void unregister_view();

    String m_window_handle;
    NonnullOwnPtr<PageBackingStores> m_backing_stores { make<PageBackingStores>() };
    bool m_pinch_gesture_was_canceled { false };
    bool m_presents_from_cpu_memory { false };
    PageHost* m_page_host { nullptr };

    // Set once an assistive technology asked for the page tree; every display page the view shows from then on gets
    // asked for its tree too.
    bool m_accessibility_tree_requested { false };

    IsPrivate m_is_private { IsPrivate::No };
    NonnullRefPtr<BrowsingSession> m_session;

    // A load the browser's UI carries out, for the user or for a page. While it is the ongoing navigation, a crash of the
    // tab's process is taken for a failure to load its URL. The page in the tab can keep the load from completing, so if
    // that takes longer than the timer allows, not counting the time spent waiting for a server of the site that the address
    // bar shows, the address bar shows the page's own URL again.
    struct BrowserUILoad {
        Utf16String navigation_id;
        URL::URL url;
        ShowPendingURL show_pending_url;
        bool has_begun { false };
        bool is_overdue { false };
    };
    Optional<BrowserUILoad> m_browser_ui_load;
    RefPtr<Core::Timer> m_browser_ui_load_timer;
    Optional<URL::URL> m_deferred_first_load;
    URL::URL m_displayed_url { URL::about_blank() };
    bool m_text_fragment_indication_is_visible { false };
    String m_echo_server_hostname;
    bool m_disk_cache_enabled_for_navigations_for_testing { false };
    // RequestServer request ids count up from 0 for each client, and DevTools sends ids as i64, so the requests the UI
    // process reports to DevTools take ids from 2^62 up.
    static constexpr u64 s_first_ui_process_network_request_id = Web::HTML::first_ui_process_network_request_id;
    u64 m_next_ui_process_network_request_id { s_first_ui_process_network_request_id };
    Utf16String m_title;
    bool m_has_document_title { false };

    struct CrashState {
        URL::URL failed_url;
        Optional<NavigationToRetry> navigation_to_retry;
        bool recovery_started { false };
        ByteString report_name {};
        bool exceeded_memory_limit { false };
    };
    Optional<CrashState> m_crash_state;

    struct LostWebContentProcess {
        WebContentCrashReason reason;
        CrashState crash_state;
    };
    Optional<LostWebContentProcess> m_lost_web_content_process;

    double m_zoom_level { 1.0 };
    // An extension can keep the document's zoom independent of other tabs on its host.
    bool m_zoom_is_per_tab { false };
    // The zoom of the host of the view when the view last took it. The view takes it again only once it changes, so that
    // a change to the settings of another host does not undo a zoom that the host does not keep, as for a file page.
    Optional<double> m_zoom_level_of_host;
    double m_device_pixel_ratio { 1.0 };
    Web::DevicePixelSize m_last_sent_viewport_size;
    double m_last_sent_device_pixel_ratio { 1.0 };
    u64 m_viewport_generation { 0 };
    Optional<u64> m_display_id;
    double m_maximum_frames_per_second { 60.0 };
    Optional<float> m_high_dynamic_range_headroom;
    bool m_frame_rate_capped { false };
    bool m_scales_frames_to_fit { false };

    enum class PromptForPath : u8 {
        No,
        Yes,
    };
    void download_hyperlink(WebContentPage::NavigationFromPage, Optional<ByteString> proposed_filename, PromptForPath);
    void save_resource(WebContentPage::NavigationFromPage, Web::Fetch::Infrastructure::Request::Destination, Web::HTML::ResourceRequestSettings const&, Optional<String> const& image_mime_type, PromptForPath);

    u64 m_context_menu_request_id { 0 };
    RefPtr<WebContentPage> m_media_context_menu_page;
    RefPtr<WebContentPage> m_image_context_menu_page;
    OwnPtr<PendingContextMenu> m_pending_context_menu;

    SpellChecker::DocumentTag spell_document_tag();
    Optional<SpellChecker::DocumentTag> m_spell_document_tag;

    bool m_can_navigate_back { false };
    bool m_can_navigate_forward { false };

    OwnPtr<PageTranslation> m_page_translation;
    OwnPtr<PageKeeper> m_page_keeper;

    void prepare_inspect_element(Gfx::IntPoint content_position);
    bool can_inspect_element() const;
    void request_inspecting_element(Web::UniqueNodeID);
    void forget_inspected_element();
    bool m_inspect_element_hit_test_pending { false };
    Optional<Web::UniqueNodeID> m_inspect_element_node_id;
    bool m_inspect_element_activated_before_hit_test { false };
    // What the user chose while no developer tools inspected the tab.
    Optional<Web::UniqueNodeID> m_element_to_inspect_with_next_client;
    DevTools::DevToolsDelegate::OnInspectElementRequest m_on_inspect_element_request;

    struct MiddleButtonScroll {
        u64 input_event_id;
        Web::HTML::CrossProcessId navigable_id;
        WeakPtr<CanonicalDocument> document;
    };
    Optional<MiddleButtonScroll> m_middle_button_scroll;

    struct PendingInputEvent {
        Web::InputEvent event;

        // The page handling the event, which is not the view's own page when another process hosts the focused
        // navigable. A lost page never finishes the events it held.
        NonnullRefPtr<WebContentPage> endpoint;

        // The view's own page when the event was delivered.
        NonnullRefPtr<WebContentPage> tab_page;

        // Set once a page forwarded the event to a child frame another process hosts.
        bool forwarded_to_child_frame { false };

        // Unset while the event waits for the compositor to decide where an earlier key event goes.
        bool sent { false };

        // Set while the compositor decides whether it consumes the event, forwards it or hands it back. A compositor
        // that dies forwards none of the events still marked this way.
        bool routed_through_compositor { false };

        // Set while an answer of the compositor is still to come for a trip through it that WebContent already finished.
        bool expects_stale_compositor_answer { false };

        // Set once a key event a page dropped went on to the page the focus had moved to meanwhile.
        bool redirected_after_focus_moved { false };
        i8 history_delta { 0 };

        // The key's own ID, or the preceding key for input handed back by the compositor.
        u64 keyboard_dispatch_id { 0 };

        // Later input waits for the compositor's scrolling decision.
        bool awaits_compositor_dispatch() const { return routed_through_compositor && event.has<Web::KeyEvent>(); }

        // When the view delivered an event that gives user activation, until something consumes that activation.
        Optional<MonotonicTime> user_activation_time {};

        // When the view delivered a paste shortcut, until the page reads the clipboard for it.
        Optional<MonotonicTime> paste_shortcut_time {};
        WeakPtr<CanonicalDocument> shortcut_document {};

        // The document the tab showed when the view delivered the event.
        Optional<Web::HTML::CrossProcessId> document_id {};
        MonotonicTime delivered_at { MonotonicTime::now() };
    };
    Vector<PendingInputEvent> m_pending_input_events;

    // The Copy and Cut commands that a page has yet to run, which may write the clipboard until it has.
    struct ClipboardCommandInFlight {
        NonnullRefPtr<WebContentPage> host;
        MonotonicTime sent_at;
    };
    Vector<ClipboardCommandInFlight> m_clipboard_commands_in_flight;
    void begin_clipboard_command(WebContentPage&);

    struct ClipboardWrite {
        URL::Origin writer;
        Web::Clipboard::SystemClipboardItem item;
    };
    Optional<ClipboardWrite> m_last_clipboard_write_by_a_page;
    bool shows_document(Optional<Web::HTML::CrossProcessId> const&) const;
    Optional<Web::HTML::CrossProcessId> id_of_focused_document() const;
    void finish_input_event(PendingInputEvent&, Web::EventResult);
    void send_queued_input_events();
    enum class FinishDroppedInput : bool {
        No,
        Yes,
    };
    void drop_input_events_if(Function<bool(PendingInputEvent const&)> const& should_drop, FinishDroppedInput);
    void send_input_event(size_t index);
    bool may_scroll_for_key_event_in_compositor(size_t index) const;
    Optional<size_t> index_of_input_in_flight_giving_user_activation_to(WebContentPage const&) const;

    // The key and mouse presses the view delivered that have yet to open a link in a new tab.
    struct InputToOpenLinkInNewTab {
        u64 event_id { 0 };
        MonotonicTime delivered_at;
    };
    Vector<InputToOpenLinkInNewTab> m_inputs_to_open_links_in_new_tabs;
    u64 m_next_input_event_id { 1 };
    u64 m_first_history_input_id { 1 };
    Optional<Web::HTML::CrossProcessId> m_history_input_document_id;
    size_t m_history_input_step_index { 0 };
    bool m_debugger_is_attached { false };
    // What the next page of the tab needs to know before its first script, for as long as the debugger is attached.
    struct DebuggerBreakpoint {
        DebuggerBreakpointLocation location;
        DebuggerBreakpointOptions options;
    };
    Optional<DebuggerConfiguration> m_debugger_configuration;
    Vector<DebuggerBreakpoint> m_debugger_breakpoints;
    HashMap<Utf16String, DebuggerBlackboxState> m_debugger_blackboxing;
    bool m_debugger_paused { false };
    // The page was paused when the tab was asked to leave it. It must run to do so, and not pause again until then.
    bool m_is_leaving_paused_page { false };
    void leave_paused_page();
    Compositing::OverlayPointerState<Compositing::PausedDebuggerOverlayAction> m_debugger_overlay_pointer_state;
    bool m_has_picture_in_picture_controls { false };
    Vector<u64> m_ids_of_hidden_compositor_layers;
    Vector<u64> m_ids_of_selected_compositor_layers;
    Optional<u64> m_id_of_hovered_compositor_layer;
    u64 m_compositor_layer_raster_count_reset_generation { 0 };
    Optional<Compositing::CompositorLayersDescription> m_latest_compositor_layers;
    // The elements whose boxes own the nodes of the visual context tree that the compositor layers name, as the page
    // described them for the tree of one structural epoch, by node, and the nodes asked of the page and not described.
    struct OwnersOfVisualContextNodes {
        u64 structural_epoch { 0 };
        HashMap<Web::CompositorLayerNode, Web::CompositorLayerNodeOwner> owner_by_node;
        HashTable<Web::CompositorLayerNode> nodes_asked;
    };
    OwnersOfVisualContextNodes m_owners_of_visual_context_nodes;
    DevTools::DevToolsDelegate::OnCompositorLayers m_on_compositor_layers_for_devtools;
    DevTools::DevToolsDelegate::CompositorLayersOptions m_compositor_layers_options_of_devtools;
    bool m_picture_in_picture_controls_shown { false };
    bool m_picture_in_picture_player_controls_shown { false };
    Compositing::OverlayPointerState<Compositing::PictureInPictureControl> m_picture_in_picture_controls_pointer_state;
    RefPtr<Core::Timer> m_picture_in_picture_controls_hide_timer;
    Gfx::Cursor m_page_cursor { Gfx::StandardCursor::Arrow };
    Optional<ByteString> m_page_tooltip;

    struct PendingExternalURLRequest {
        URL::URL url;
        URL::Origin initiator_origin;
    };
    Queue<PendingExternalURLRequest> m_pending_external_url_requests;
    ExternalURLRequestPolicy m_external_url_request_policy;
    // How many text replacement requests the page may still make: one for each character that can end a word the user
    // typed, so a page can't ask about text the user didn't type.
    size_t m_text_replacement_requests_allowed { 0 };
    void allow_text_replacement_request_for(u32 typed_code_point);
    bool m_external_url_confirmation_pending { false };

    RefPtr<Core::Timer> m_backing_store_shrink_timer;

    Gfx::Color m_page_background_color { 255, 255, 255 };
    Gfx::Color m_system_canvas_background_color { 255, 255, 255 };
    // The geometry of the window the view sits in, as the UI last reported it. Every page the tab comes to be
    // hosted by is told it, so a page created after the window was last resized or moved answers outerWidth,
    // outerHeight, screenX and screenY like the pages before it.
    Optional<Gfx::IntPoint> m_window_position;
    Optional<Gfx::IntSize> m_window_size;

    HistoryVisitTransition m_history_visit_transition_for_current_load { HistoryVisitTransition::Link };
    HistoryVisitTransition m_history_visit_transition_for_next_load { HistoryVisitTransition::Link };

    bool m_can_undo { false };
    bool m_can_redo { false };
    // Tells the processes that host pages of the tab.
    void did_change_activity();
    bool m_was_asked_to_close { false };
    RefPtr<Core::Timer> m_unload_timer;

    bool m_is_loading { false };
    // WebDriver's observation of the top-level navigation completion state. The navigation itself is the
    // canonical traversable's ongoing navigation record.
    struct WebDriverNavigationObservation {
        WebDriverNavigationCompletionSource completion_source;
        Optional<Web::HTML::CrossProcessId> history_operation_id;
        bool history_operation_completed { false };
        bool load_completed { false };
    };
    Optional<WebDriverNavigationObservation> m_webdriver_navigation_observation;
    Optional<NavigationToRetry> m_last_stopped_navigation;

    Optional<CertificateWarning> m_certificate_warning;
    Optional<Web::HTML::CrossProcessId> m_error_document_to_retry_after_certificate_settings_change;
    Optional<BrowsingSession::CertificateException> m_declined_certificate;

    struct AuthenticationRequest {
        AuthenticationRequestId id { 0 };
        URL::URL url;
        NavigatesTopLevelTraversable navigates_top_level_traversable { NavigatesTopLevelTraversable::No };
        Function<void(AuthenticationResult)> on_complete;
    };
    void show_the_next_authentication_request();
    void cover_the_page_for_the_shown_authentication_request(URL::URL const&);

    // The requests in the order they were made. The UI shows the first one.
    Vector<AuthenticationRequest> m_authentication_requests;
    Optional<AuthenticationRequestId> m_shown_authentication_request;
    AuthenticationRequestId m_next_authentication_request_id { 1 };
    WeakPtr<PageCoverHold> m_page_cover_hold;
    Optional<URL::URL> m_url_of_the_navigation_that_covers_the_page;
    RefPtr<PageCoverHold> m_page_cover_hold_of_the_shown_authentication_request;

    // A view that shows the source of a page offers no source of its own to view: Each view of the source of a source
    // page would wrap the one before in another layer of markup, without end. The source is the document of one
    // document state, which a fragment navigation keeps and history traversal brings back.
    bool m_page_source_pending { false };
    Optional<Web::HTML::CrossProcessId> m_page_source_document_state;

    size_t m_crash_count = 0;

    RefPtr<Core::Promise<LexicalPath>> m_pending_screenshot;
    Optional<Compositing::ScreenshotRequestId> m_pending_screenshot_request_id;

    u64 m_next_close_preflight_request_id { 0 };
    struct PendingClosePreflightRequest {
        Web::PageId page_id;
        Function<void(bool)> on_complete;
    };
    HashMap<u64, PendingClosePreflightRequest> m_pending_close_preflight_requests;
    enum class WebDriverProtocol : u8 {
        Classic,
        BiDi,
    };
    // A renderer may act on behalf of a command only while it runs there. The reply owns this record.
    struct RunningWebDriverCommand {
        AK_ALLOC_WITH_KMALLOC;

        u64 id;
        NonnullRefPtr<WebContentPage> page;
        String name;
        Optional<Web::HTML::CrossProcessId> navigable_id;
        WebDriverProtocol protocol { WebDriverProtocol::Classic };
        // The paths an Element Send Keys command names, which the renderer may open to select them as files.
        Vector<ByteString> files_to_select {};
        // A command whose page went away while it waited for a navigation, which its new page only waits for.
        bool only_waits_for_navigation { false };
        // The URL of the document a cookie command is for, whose cookies alone the renderer may reach.
        Optional<URL::URL> cookie_document_url {};
        IntrusiveListNode<RunningWebDriverCommand> node {};

        ~RunningWebDriverCommand()
        {
            if (node.is_in_list())
                node.remove();
        }
    };
    IntrusiveList<&RunningWebDriverCommand::node> m_running_webdriver_commands;
    Vector<u64> m_webdriver_commands_awaiting_crash;
    void send_webdriver_content_command(NonnullOwnPtr<RunningWebDriverCommand>, JsonValue, Vector<String>, Optional<Compositing::ScreenshotRequestId>);
    struct WebDriverCommandWaitingForADocument {
        Optional<Web::HTML::CrossProcessId> navigable_id;
        String name;
        JsonValue payload;
        Vector<String> arguments;
        WebDriverProtocol protocol { WebDriverProtocol::Classic };
    };
    HashMap<u64, WebDriverCommandWaitingForADocument> m_webdriver_commands_waiting_for_a_document;
    void run_webdriver_content_command(u64 command_id, Optional<Web::HTML::CrossProcessId> navigable_id, String const& name, JsonValue payload, Vector<String> arguments, WebDriverProtocol = WebDriverProtocol::Classic);
    struct QueuedWebDriverInputCommand {
        u64 command_id;
        WebDriverCommandWaitingForADocument command;
    };
    Vector<QueuedWebDriverInputCommand> m_webdriver_input_commands;
    JsonValue m_webdriver_input_state;
    bool m_webdriver_input_command_running { false };
    bool m_webdriver_input_state_was_lost { false };
    void discard_webdriver_input_commands(bool process_crashed = false);
    void dispatch_webdriver_content_command(u64, Optional<Web::HTML::CrossProcessId>, String const&, JsonValue, Vector<String>, WebDriverProtocol);
    void complete_webdriver_input_command(u64, Web::WebDriver::Response);
    void dispatch_next_webdriver_input_command();
    static bool webdriver_content_command_outlives_its_page(StringView name);
    bool complete_webdriver_content_command_after_navigation(RunningWebDriverCommand const&);

    // https://w3c.github.io/webdriver/#dfn-current-browsing-context
    // NB: The current top-level browsing context is the current browsing context when this is unset.
    Optional<Web::HTML::CrossProcessId> m_webdriver_current_navigable_id;
    // https://w3c.github.io/webdriver/#dfn-current-parent-browsing-context
    Optional<Web::HTML::CrossProcessId> m_webdriver_current_parent_navigable_id;

    TabIndicators m_tab_indicators;
    Vector<bool> m_playing_audio_indicator_transitions;
    Vector<ScreenCapture::SourceDescription> m_shared_display_sources;
    Optional<ScreenCapture::BrowserPickerAnswerForTesting> m_next_display_capture_choice_for_testing;
    Optional<u64> m_open_display_capture_choice_for_testing;
    Web::ScreenWakeLockState m_screen_wake_lock_state { Web::ScreenWakeLockState::Released };

    Web::HTML::MuteState m_mute_state { Web::HTML::MuteState::Unmuted };
    Optional<String> m_last_mute_extension_id;

    CanonicalTraversable* m_top_level_traversable { nullptr };
    bool m_reports_session_history { false };
    struct ReportedSessionHistory {
        SessionHistorySnapshot history;
        URL::URL url;
    };
    Optional<ReportedSessionHistory> m_reported_session_history_for_testing;
    bool m_records_reported_session_history_for_testing { false };
    Optional<SessionHistorySnapshot> m_captured_session_history_snapshot_for_testing;
    RefPtr<Core::Promise<Empty>> m_pending_test_state_reset;
    RefPtr<Core::Promise<Empty>> m_pending_test_state_reset_queue_promise;

    struct WebDriverNavigationCompletionRequest {
        AK_ALLOC_WITH_KMALLOC;

        Function<void(Web::WebDriver::Response)> on_complete;
        RefPtr<Core::Timer> timer;
    };
    u64 m_next_webdriver_navigation_completion_request_id { 0 };
    HashMap<u64, OwnPtr<WebDriverNavigationCompletionRequest>> m_pending_webdriver_navigation_completion_requests;

    // Most recent input-method state pushed by WebContent. Used for platform IME callbacks without a sync IPC.
    InputMethodState m_input_method_state;

    // https://w3c.github.io/pointerlock/
    // NB: The tab has one locked pointer, which the page of one of its documents holds. The view alone decides who holds
    //     it: a renderer locks the pointer only once the view grants it, and the view takes the lock away first, then
    //     tells the renderer.
    struct PointerLockHolder {
        NonnullRefPtr<WebContentPage> page;
        NonnullRefPtr<CanonicalDocument> document;
        // The navigable whose container another page holds, under which the page hosts the document. The renderer takes
        // the locked pointer's mouse events for it. None where the page hosts the document under the tab's top-level
        // traversable.
        Optional<Web::HTML::CrossProcessId> root_navigable_id;
        // The page has the lock once the UI has the pointer.
        Optional<IPC::Reply<Web::PointerLockResponse>> pending_reply;
    };
    enum class PointerLockEnd : u8 {
        ReleasedByDocument,
        Released,
        TakenByUser,
    };
    void end_pointer_lock(PointerLockEnd);
    Optional<PointerLockHolder> m_pointer_lock_holder;
    // Whether the view took the press of Escape that ended a pointer lock, whose release the page does not hear of.
    bool m_swallows_escape_key_up { false };
    Web::ViewportIsFullscreen m_is_fullscreen { Web::ViewportIsFullscreen::No };

    RefPtr<WebContentPage> m_color_picker_page;
    // The ID that the page gave its request, and the one that the UI answers with, which no two pickers of the view share.
    u64 m_color_picker_request_id { 0 };
    u64 m_color_picker_id { 0 };
    RefPtr<WebContentPage> m_date_picker_page;
    Optional<IPC::Reply<Optional<Utf16String>>> m_date_picker_reply;
    RefPtr<WebContentPage> m_file_picker_page;
    Optional<IPC::Reply<Vector<Web::HTML::SelectedFile>>> m_file_picker_reply;
    RefPtr<WebContentPage> m_select_dropdown_page;
    Optional<IPC::Reply<Optional<u32>>> m_select_dropdown_reply;
    void withdraw_color_picker();
    void withdraw_date_picker();
    void withdraw_file_picker();
    void close_select_dropdown();

    static constexpr size_t MAX_SPELLING_GUESSES = 5;
    void update_context_menu_misspelling(Optional<Utf16String> misspelled_word, Function<void()> on_complete);

    Optional<Utf16String> m_context_menu_misspelled_word;
    Vector<Utf16String> m_spelling_guesses;
    RefPtr<WebContentPage> m_spelling_context_menu_page;

    struct GeolocationRequest {
        Core::GeolocationProvider::RequestId provider_id;
        IPC::Reply<WebView::GeolocationPositionData, Optional<u16>> reply;
    };
    HashMap<GeolocationRequestKey, GeolocationRequest> m_geolocation_requests;
    HashMap<GeolocationRequestKey, Core::GeolocationProvider::WatchId> m_geolocation_watch_ids;
    HashMap<GeolocationRequestKey, Web::HTML::CrossProcessId> m_geolocation_request_documents;
    Vector<Web::Permissions::PermissionName> m_permissions_requested_by_page;

    struct PendingPermissionPrompt {
        PermissionPromptRequest request;
        Vector<PermissionPromptCallback> waiters;
        bool shown { false };
    };
    Vector<PendingPermissionPrompt> m_pending_permission_prompts;

    struct PendingPasteConfirmation {
        u64 id { 0 };
        URL::Origin reading_origin;
        Vector<Function<void(bool)>> waiters;
    };
    Optional<PendingPasteConfirmation> m_pending_paste_confirmation;
    u64 m_next_paste_confirmation_id { 1 };
    struct PasteConfirmationAnswerForTesting {
        bool paste { false };
        u32 reads { 1 };
    };
    Optional<PasteConfirmationAnswerForTesting> m_paste_confirmation_answer_for_testing;

    struct PermissionPromptOutcomeForTesting {
        Web::Permissions::PromptOutcome outcome;
        bool held { false };
    };
    HashMap<Web::Permissions::PermissionName, PermissionPromptOutcomeForTesting> m_next_permission_prompt_outcomes_for_testing;
    Optional<PermissionPromptRequest> m_held_permission_prompt_for_testing;
    Web::Permissions::PromptOutcome m_held_permission_prompt_outcome_for_testing { Web::Permissions::PromptOutcome::Cancelled };
    Optional<u32> m_held_permission_prompt_release_waiters_for_testing;
    void release_held_permission_prompt_if_ready_for_testing();

    CaptureAuthorizer& capture_authorizer() const;
    bool has_shown_capture_denied_notice(CaptureDevice, URL::Origin const& top_level_origin) const;
    OwnPtr<CaptureAuthorizerForTesting> m_capture_authorizer_for_testing;
    HashMap<CaptureDevice, Vector<URL::Origin>> m_sites_shown_capture_denied_notice;
    HashMap<CaptureDevice, u64> m_capture_denied_notices_shown;

    Core::AnonymousBuffer m_document_cookie_version_buffer;
    HashMap<String, Core::SharedVersionIndex> m_document_cookie_version_indices;
    DevTools::DevToolsDelegate::OnHostCookieChange m_on_host_cookie_change;
    HashMap<u64, DevTools::DevToolsDelegate::OnIndexedDatabaseChange> m_indexed_database_change_listeners;
    u64 m_next_indexed_database_change_listener_id { 1 };

    HashMap<u64, DevTools::DevToolsDelegate::OnStorageChange> m_storage_change_listeners;
    u64 m_next_storage_change_listener_id { 1 };

    IPC::ReplyScope m_page_requests;
    IPC::ReplyScope m_accessibility_press_requests;
    IPC::ReplyScope m_debugger_requests;

    // FIXME: Reconcile this ID with `page_id`. The latter is only unique per WebContent connection, whereas the view ID
    //        is required to be globally unique for Firefox DevTools.
    u64 m_view_id { 0 };
    Optional<u64> m_owner_view_id;
    bool m_is_extension_background_page { false };
    bool m_is_extension_popup { false };
    Optional<u64> m_extension_sidebar_window;
    bool m_accepts_input { true };
    // NB: Counted so that whether this view owns another is known without looking at every view.
    size_t m_owned_view_count { 0 };
    bool m_counts_as_owned_view { false };
    WeakPtr<CanonicalDocument const> m_owner_document;

    HashMap<u64, NavigationListener> m_navigation_listeners;
    u64 m_next_navigation_listener_id { 1 };

    Vector<BlockedResource> m_blocked_resources;

    using NodePickerEventType = DevTools::DevToolsDelegate::NodePickerEvent::Type;
    void request_node_picker_hit_test(NodePickerEventType, Web::DevicePixelPoint);
    void did_receive_node_picker_hit_test(NodePickerEventType, Web::UniqueNodeID);

    bool m_node_picker_active { false };
    Optional<Web::UniqueNodeID> m_node_picker_hovered_node_id;
    u64 m_inspect_element_generation { 0 };
    u64 m_node_picker_generation { 0 };
    DevTools::DevToolsDelegate::OnNodePickerEvent m_on_node_picker_event;
    DevTools::DevToolsDelegate::OnPointPickerEvent m_on_point_picker_event;

    bool m_devtools_connected { false };
    bool m_devtools_takes_console_messages { false };
    bool m_devtools_takes_console_errors { false };

    // NB: A view starts out hidden, until the UI shows it.
    Optional<MonotonicTime> m_hidden_since { MonotonicTime::now() };
    Optional<MonotonicTime> m_stopped_playing_audio_time;
    Optional<MonotonicTime> m_finished_loading_time;
    bool m_changed_title_while_hidden { false };
    bool m_changed_favicon_while_hidden { false };
    RefPtr<Gfx::Bitmap const> m_favicon;
    Optional<URL::URL> m_favicon_url;
    mutable Optional<ByteString> m_encoded_resource_favicon;
    bool m_pinned { false };
    bool m_auto_discardable { true };
    // NB: The current tab of a minimized window is hidden, but the user sees it again as soon as they bring the window
    //     back.
    bool m_current_tab_of_window { false };
    // The UI was asked to discard the view, so it isn't asked again until the user has seen it.
    bool m_discard_requested { false };
    Function<void()> m_on_extension_discard_complete;
    bool m_document_discarded { false };
    bool m_waiting_to_restore_discarded_document { false };
    DiscardReason m_discard_reason { DiscardReason::Inactivity };
    u64 m_discard_generation { 0 };
    Vector<Web::HTML::CrossProcessId> m_documents_to_discard;
    size_t m_pending_history_saves { 0 };
    bool m_history_save_failed { false };
    RefPtr<Core::Timer> m_discard_timer;
};

}

template<>
struct AK::Traits<WebView::GeolocationRequestKey> : public AK::DefaultTraits<WebView::GeolocationRequestKey> {
    static unsigned hash(WebView::GeolocationRequestKey const& key)
    {
        return pair_int_hash(ptr_hash(key.page.ptr()), u64_hash(key.request_id));
    }
};
