/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Weakable.h>

#include <AK/NonnullOwnPtr.h>
#include <AK/Queue.h>
#include <Hub/View.h>
#include <LibIPC/ReplyScope.h>
#include <LibWebView/BookmarkStore.h>
#include <LibWebView/ContextMenuRequest.h>
#include <LibWebView/HistoryStore.h>
#include <LibWebView/WebCompatReport.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/SessionStore.h>

#include <QObject>

class QAction;
class QMenu;
class QWidget;

namespace Ladybird {

// The UI's side of a tab's view. The view itself lives in the Hub. This holds what the UI needs to show it, and offers
// the rest of the UI the calls and callbacks that it takes to use the view.
class RemoteView : public WebView::BookmarkStoreObserver
    , public Weakable<RemoteView> {
public:
    using InputMethodState = WebView::ViewImplementation::InputMethodState;
    using NavigationListener = WebView::ViewImplementation::NavigationListener;
    using ScreenRects = WebView::ViewImplementation::ScreenRects;
    using ScreenshotType = WebView::ViewImplementation::ScreenshotType;
    struct SessionHistoryTraversalMenuItem {
        i32 step { 0 };
        String title;
        String url;
        Optional<ByteBuffer> favicon_png;
    };

    // Shows the view that the Hub has made, if any, or else makes a new one.
    RemoteView(QWidget&, Optional<u64> view_id, Hub::View::InitialState);
    virtual ~RemoteView();

    static RemoteView* find(u64 view_id);
    static void for_each(Function<void(RemoteView&)> const&);

    u64 extension_menu_request_id { 0 };
    Function<void(WebView::ExtensionMenu const&)> on_refresh_extension_menu;
    virtual void did_request_context_menu(WebView::ContextMenuRequest const&) = 0;
    void did_make_link_to_highlight(Optional<URL::URL>);

    void set_state(Hub::ViewState);
    void set_initial_state(Hub::ViewState state) { set_state(move(state)); }

    void did_update_zoom() { update_zoom(); }

    // The step of the session history that is this far from the current one, if there is one.
    Optional<i32> history_step_at_delta(int delta) const;

    WebView::WebCompatReport::Page describe_page() const;
    NonnullRefPtr<Core::Promise<String>> request_page_dumps();
    void did_start_navigation_load(URL::URL const&);
    void did_finish_navigation_load(URL::URL const&);

    void did_finish_handling_key_event(u64 input_id, Web::KeyEvent);
    void did_finish_handling_mouse_event(u64 input_id, Web::MouseEvent, Web::EventResult);
    void did_finish_handling_drag_event(u64 input_id, Web::DragEvent);
    void did_traverse_history_from_input(u64 input_id);
    void release_input(u64 input_id) { m_input_in_hub.remove(input_id); }

    WebView::IsPrivate is_private() const { return m_is_private; }
    URL::Origin permission_origin() const { return *m_state.permission_origin; }
    Vector<WebView::SitePermissionRow> site_permission_rows() const { return m_state.site_permission_rows; }
    void set_site_permission(URL::Origin const& origin, Web::Permissions::PermissionName name, Optional<WebView::PermissionDecision> decision) { HubConnection::the().async_view_set_site_permission(view_id(), origin, name, decision); }
    void reset_site_permissions(URL::Origin const& origin) { HubConnection::the().async_view_reset_site_permissions(view_id(), origin); }
    void did_show_permission_prompt(WebView::PermissionPromptRequest const& request) { HubConnection::the().async_view_did_show_permission_prompt(view_id(), request); }
    void did_choose_permission_prompt_device(WebView::PermissionPromptRequest const& request, ByteString const& device_id) { HubConnection::the().async_view_did_choose_permission_prompt_device(view_id(), request, device_id); }
    u64 view_id() const { return m_view_id; }
    Optional<u64> tab_successor() const { return m_tab_successor; }
    void set_tab_successor(Optional<u64> successor_id) { m_tab_successor = successor_id; }
    pid_t web_content_pid() const { return m_state.web_content_pid; }
    URL::URL url() const { return m_state.url; }
    Optional<URL::URL> const& deferred_first_load() const { return m_state.deferred_first_load; }
    Optional<URL::URL> const& extension_document_url() const { return m_state.extension_document_url; }
    URL::URL const& displayed_url() const { return m_state.displayed_url; }
    Utf16String const& title() const { return m_state.title; }
    Optional<String> const& favicon_hash() const { return m_favicon_hash; }
    bool favicon_is_root() const { return m_favicon_is_root; }
    void did_change_favicon(Optional<Gfx::Bitmap const&>, Optional<URL::URL const&> icon_url = {}, ReadonlySpan<URL::URL> redirect_sources = {});
    void did_visit_page(URL::URL const&, Optional<String> const& title, WebView::HistoryVisitTransition);
    void did_change_visited_page_title(URL::URL const&, String const& title);
    void did_finish_loading(URL::URL const&);
    String const& handle() const { return m_state.handle; }
    void set_window_position(Gfx::IntPoint position) { HubConnection::the().async_view_set_window_position(view_id(), position); }
    void set_window_size(Gfx::IntSize size) { HubConnection::the().async_view_set_window_size(view_id(), size); }
    void set_system_visibility_state(Web::HTML::VisibilityState visibility_state) { HubConnection::the().async_view_set_system_visibility_state(view_id(), move(visibility_state)); }
    void allow_scripts_to_close();
    bool allows_scripts_to_close() const { return m_allow_scripts_to_close; }
    void set_pinned(bool pinned);
    void set_current_tab_of_window(bool);
    void set_presents_from_cpu_memory(bool presents_from_cpu_memory) { HubConnection::the().async_view_set_presents_from_cpu_memory(view_id(), presents_from_cpu_memory); }
    void set_wants_frame_notifications(bool wants_frame_notifications) { HubConnection::the().async_view_set_wants_frame_notifications(view_id(), wants_frame_notifications); }
    // What the view shows, from the Compositor, scaled down to fit within the size given.
    void take_frame_snapshot(Function<void(Optional<Gfx::ShareableBitmap>)>);
    void set_has_system_focus(bool has_system_focus) { HubConnection::the().async_view_set_has_system_focus(view_id(), has_system_focus); }
    void load(URL::URL const& url, Web::Bindings::NavigationHistoryBehavior navigation_history_behavior = Web::Bindings::NavigationHistoryBehavior::Auto);
    void load_from_user_input(URL::URL const&);
    void open_external_url_from_address_bar(URL::URL const&, Function<void()> on_handler_unavailable);
    void cancel_external_url_from_address_bar() { ++m_address_bar_request_id; }
    void open_url_in_new_tab(URL::URL const&, Web::HTML::ActivateTab);
    void open_url_in_new_window(URL::URL const&, WebView::IsPrivate);
    void load(Web::HTML::PreparedNavigationDescriptor navigation);
    void set_next_history_visit_transition(WebView::HistoryVisitTransition transition) { HubConnection::the().async_view_set_next_history_visit_transition(view_id(), move(transition)); }
    void reload(WebView::BypassCache bypass_cache = WebView::BypassCache::No);
    void stop_loading() { HubConnection::the().async_view_stop_loading(view_id()); }
    bool is_loading() const { return m_state.is_loading; }
    bool crash_overlay_active() const { return m_state.crash_overlay_active; }
    String crash_overlay_failed_url() const { return m_state.crash_overlay_failed_url; }
    bool crash_overlay_is_for_memory_limit() const { return m_state.crash_overlay_is_for_memory_limit; }
    Optional<ByteString> crash_report_name() const { return m_state.crash_report_name; }
    Optional<String> crash_report_website() const { return m_state.crash_report_website; }
    void traverse_the_history_to_step(i32 step);
    void traverse_the_history_by_delta(i32 delta);
    bool can_navigate_back() const { return m_state.can_navigate_back; }
    bool can_navigate_forward() const { return m_state.can_navigate_forward; }
    Vector<WebView::HistoryEntry> recent_history_entries(size_t limit) const;
    Optional<SessionTabId> session_tab_id() const { return m_session_tab_id; }
    void set_session_tab_id(SessionTabId session_tab_id)
    {
        m_session_tab_id = session_tab_id;
        HubConnection::the().async_view_set_reports_session_history(view_id(), true);
    }
    void clear_session_tab_id()
    {
        m_session_tab_id = {};
        HubConnection::the().async_view_set_reports_session_history(view_id(), false);
    }
    void did_change_session_history(WebView::SessionHistorySnapshot, URL::URL);
    void zoom_in() { HubConnection::the().async_view_zoom_in(view_id()); }
    void zoom_out() { HubConnection::the().async_view_zoom_out(view_id()); }
    void reset_zoom() { HubConnection::the().async_view_reset_zoom(view_id()); }
    double zoom_level() const { return m_state.zoom_level; }
    double device_pixel_ratio() const { return m_device_pixel_ratio; }
    Optional<u64> display_id() const { return m_display_id; }
    // The display the view is on started a refresh at this time, and starts one every interval from then on.
    void did_refresh_display(MonotonicTime refresh_time, AK::Duration refresh_interval);
    void set_display_metadata(Optional<u64> display_id, double maximum_frames_per_second, Optional<float> high_dynamic_range_headroom)
    {
        m_display_id = display_id;
        HubConnection::the().async_view_set_display_metadata(view_id(), display_id, maximum_frames_per_second, high_dynamic_range_headroom);
    }
    void update_screen_rects();
    void set_scales_frames_to_fit(bool scales_frames_to_fit)
    {
        m_scales_frames_to_fit = scales_frames_to_fit;
        HubConnection::the().async_view_set_scales_frames_to_fit(view_id(), scales_frames_to_fit);
    }
    void enable_picture_in_picture_controls() { HubConnection::the().async_view_enable_picture_in_picture_controls(view_id()); }
    void enqueue_input_event(Web::InputEvent);
    String current_host_for_settings() const { return m_state.host_for_settings; }
    void update_interface_color_scheme() { HubConnection::the().async_view_update_interface_color_scheme(view_id()); }
    void update_system_theme(Core::AnonymousBuffer const& theme) { HubConnection::the().async_view_set_system_theme(view_id(), theme); }

    NonnullRefPtr<Core::Promise<ByteString>> selected_text();
    void run_command_for_document(Web::HTML::CrossProcessId document_id, WebView::DocumentCommand);
    void copy_selection() const { HubConnection::the().async_view_copy_selection(view_id()); }
    void cut_selection() const { HubConnection::the().async_view_cut_selection(view_id()); }
    void paste(Web::Clipboard::PasteMode mode) const { HubConnection::the().async_view_paste(view_id(), mode); }
    void select_all() const { HubConnection::the().async_view_select_all(view_id()); }
    bool look_up_selected_text_at(Gfx::IntPoint widget_position);

    void find_in_page(Utf16String const& query, CaseSensitivity case_sensitivity = CaseSensitivity::CaseInsensitive) { HubConnection::the().async_view_find_in_page(view_id(), query, move(case_sensitivity)); }
    void find_in_page_next_match() { HubConnection::the().async_view_find_in_page_next_match(view_id()); }
    void find_in_page_previous_match() { HubConnection::the().async_view_find_in_page_previous_match(view_id()); }
    void find_in_page_end() { HubConnection::the().async_view_find_in_page_end(view_id()); }
    bool can_report_website_issue() const { return m_state.can_report_website_issue; }
    bool can_undo() const { return m_state.can_undo; }
    bool can_redo() const { return m_state.can_redo; }
    bool can_view_source() const { return m_state.can_view_source; }
    void view_source() { HubConnection::the().async_view_get_source(view_id()); }
    void report_website_issue() { HubConnection::the().async_view_report_website_issue(view_id()); }
    void request_accessibility_tree() { HubConnection::the().async_view_request_accessibility_tree(view_id()); }
    void perform_accessibility_action(i64 node_id, String action, WebView::AccessibilityActionValue value = {}) { HubConnection::the().async_view_perform_accessibility_action(view_id(), node_id, move(action), move(value)); }
    void clear_node_picker() { HubConnection::the().async_view_clear_node_picker(view_id()); }
    bool is_node_picker_active() const { return m_state.is_node_picker_active; }
    void node_picker_hover(Web::DevicePixelPoint device_pixel_point) { HubConnection::the().async_view_node_picker_hover(view_id(), move(device_pixel_point)); }
    void node_picker_pick(Web::DevicePixelPoint device_pixel_point) { HubConnection::the().async_view_node_picker_pick(view_id(), move(device_pixel_point)); }
    void node_picker_preview(Web::DevicePixelPoint device_pixel_point) { HubConnection::the().async_view_node_picker_preview(view_id(), move(device_pixel_point)); }
    void node_picker_cancel() { HubConnection::the().async_view_node_picker_cancel(view_id()); }
    WebView::ContentBlockingSnapshot content_blocking_snapshot() const { return m_state.content_blocking_snapshot; }
    void color_picker_update(u64 picker_id, Optional<Color> picked_color, Web::HTML::ColorPickerUpdateState state) { HubConnection::the().async_view_color_picker_update(view_id(), picker_id, move(picked_color), move(state)); }
    void set_marked_text_from_input_method(Utf16String const& text) { HubConnection::the().async_view_set_marked_text_from_input_method(view_id(), text); }
    void commit_text_from_input_method(Utf16String const& text, i32 replacement_start = 0, i32 replacement_length = 0) { HubConnection::the().async_view_commit_text_from_input_method(view_id(), text, replacement_start, replacement_length); }
    InputMethodState const& input_method_state() const { return m_state.input_method_state; }
    Web::HTML::MuteState page_mute_state() const { return m_state.page_mute_state; }
    void toggle_page_mute_state() { HubConnection::the().async_view_toggle_page_mute_state(view_id()); }
    bool tab_indicator_visible(WebView::TabIndicator indicator) const { return m_state.visible_tab_indicators.contains_slow(indicator); }
    Vector<ScreenCapture::SourceDescription> const& shared_display_sources() const { return m_state.shared_display_sources; }
    // What the indicator of the tab's sharing says, and its tool tip, which names each source by its label.
    QString display_sharing_text() const;
    QString display_sharing_tool_tip() const;
    void stop_sharing_display() { HubConnection::the().async_view_stop_sharing_display(view_id()); }
    Gfx::Color page_background_color() const { return m_state.page_background_color; }
    WebView::PageBackingStores const& backing_stores() const { return m_backing_stores; }
    void take_and_save_screenshot(ScreenshotType screenshot_type) { HubConnection::the().async_view_take_and_save_screenshot(view_id(), move(screenshot_type)); }
    void save_screenshot(Gfx::Bitmap const& bitmap) { HubConnection::the().async_view_save_screenshot(view_id(), bitmap.to_shareable_bitmap()); }
    void request_close() { HubConnection::the().async_view_request_close(view_id()); }
    void request_close_preflight(Function<void(bool)> on_complete);
    bool needs_beforeunload_check() const;
    auto close_preflight_state() const { return HubConnection::the().view_close_preflight_state(view_id()); }
    bool confirm_extension_close();
    u64 add_navigation_listener(NavigationListener);
    void set_compositor_layer_hidden(u64 layer_id, bool hidden);
    void set_selected_compositor_layers(Vector<u64> layer_ids);
    void set_hovered_compositor_layer(Optional<u64> layer_id);
    void show_only_compositor_layers(Vector<u64> layer_ids);
    void show_all_compositor_layers();
    void reset_compositor_layer_raster_counts();
    void remove_navigation_listener(u64 listener_id) { m_navigation_listeners.remove(listener_id); }
    QAction& navigate_back_action() { return *m_navigate_back_action; }
    QAction& navigate_forward_action() { return *m_navigate_forward_action; }
    QAction& toggle_bookmark_action() { return *m_toggle_bookmark_action; }
    void update_bookmark_action();
    QAction& reset_zoom_action() { return *m_reset_zoom_action; }
    QAction& copy_link_to_highlight_action() { return *m_copy_link_to_highlight_action; }
    QAction& translate_action() { return *m_translate_action; }
    void populate_translation_menu(QMenu&) const;
    void update_action_icons();

    Vector<WebView::ViewImplementation::SessionHistoryTraversalItem> session_history_traversal_items(int direction) const;
    Vector<SessionHistoryTraversalMenuItem> session_history_traversal_menu_items(int direction) const;
    // None if the history is too big to send.
    Optional<WebView::SessionHistorySnapshot> session_history_snapshot() const;
    ErrorOr<void> restore_session_history_from_snapshot(WebView::SessionHistorySnapshot);
    Optional<u64> keep_state_for_discarding(u64 generation);
    void restore_state_of_discarded_tab(u64 discarded_tab_state_id);
    void decline_discard(u64 generation) { HubConnection::the().async_view_decline_discard(view_id(), generation); }
    // If the user may unload the tab, the views of the other tabs they unload along with it, so that its process can
    // exit.
    Optional<Vector<u64>> other_tabs_to_unload_with();
    void unload_by_user() { HubConnection::the().async_view_unload_by_user(view_id()); }
    // NB: A tab may go away after the connection to the Hub, which takes the state along with it then.
    static void forget_state_of_discarded_tab(u64 discarded_tab_state_id)
    {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_forget_state_of_discarded_tab(discarded_tab_state_id);
    }
    static void release_held_navigation(Utf16String const& navigation_id)
    {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_release_held_navigation(navigation_id);
    }
    void exit_fullscreen() { HubConnection::the().async_view_exit_fullscreen(view_id()); }
    void deny_fullscreen_window() { HubConnection::the().async_view_deny_fullscreen_window(view_id()); }
    void exit_pointer_lock() { HubConnection::the().async_view_exit_pointer_lock(view_id()); }
    void did_capture_pointer() { HubConnection::the().async_view_did_capture_pointer(view_id()); }
    void set_is_fullscreen(Web::ViewportIsFullscreen is_fullscreen) { HubConnection::the().async_view_set_is_fullscreen(view_id(), is_fullscreen); }
    Function<void()> prepare_for_close_without_prompting();
    void prepare_for_immediate_close();

    bool scales_frames_to_fit() const { return m_scales_frames_to_fit; }

    void did_install_backing_stores(u64 page_id, Vector<i32> bitmap_ids, Vector<Gfx::SharedImage> backing_stores);
    void did_add_backing_stores(Vector<i32> bitmap_ids, Vector<Gfx::SharedImage> backing_stores)
    {
        if (auto result = m_backing_stores.add(move(bitmap_ids), move(backing_stores)); result.is_error())
            warnln("Could not add backing stores: {}", result.error());
    }
    void did_retire_backing_stores(ReadonlySpan<i32> bitmap_ids)
    {
        m_backing_stores.retire(bitmap_ids);
        let_go_of_backing_stores();
    }
    void did_present_backing_store(u64 page_id, i32 bitmap_id, Gfx::IntSize, double device_pixel_ratio);
    void did_accept_backing_store(i32 bitmap_id, Gfx::IntRect damage_rect);
    void did_keep_front_backing_store_as_backup()
    {
        m_backing_stores.keep_front_as_backup();
        let_go_of_backing_stores();
    }
    void did_clear_backup_backing_store()
    {
        m_backing_stores.clear_backup();
        let_go_of_backing_stores();
    }
    void did_clear_backing_stores()
    {
        m_backing_stores.clear();
        let_go_of_backing_stores();
    }
    void did_present_frame_in_remote_layer(Gfx::IntSize, double device_pixel_ratio);

    // Hands a backing store back to the page that presented it, which can have outlived the view.
    static void release_backing_store_to_page(u64 page_id, i32 bitmap_id);

    // The page that presented the backing stores that the view holds.
    u64 backing_stores_page_id() const { return m_backing_stores_page_id; }

protected:
    virtual void did_accept_presented_backing_store(i32, Gfx::IntRect) { }
    virtual void release_backing_store(u64 page_id, i32 bitmap_id) { release_backing_store_to_page(page_id, bitmap_id); }
    // Some of the backing stores that the view held are gone, so whatever was made from them can go as well.
    virtual void let_go_of_backing_stores() { }

    void set_page_background_color_to_system_canvas(bool dark) { HubConnection::the().async_view_set_page_background_color_to_system_canvas(view_id(), dark); }
    void set_device_pixel_ratio_and_viewport(double device_pixel_ratio, Web::DevicePixelSize);
    virtual Optional<ScreenRects> screen_rects() const = 0;
    virtual void update_zoom() { }
    virtual void did_open_view() { }
    static Gfx::IntRect rect_fitting_frame(Gfx::IntSize frame_size, Gfx::IntSize target_size) { return Hub::View::rect_fitting_frame(frame_size, target_size); }

private:
    virtual void bookmarks_changed() override { update_bookmark_action(); }

    bool open_view(Hub::View::InitialState);
    void retry_opening_view();

    void update_view_actions();
    void create_translation_actions();
    void update_translation_actions();
    void update_bookmark_icon(bool is_bookmarked);
    void update_translation_icon();

    QWidget& m_widget;
    QObject m_action_owner;
    QAction* m_navigate_back_action { nullptr };
    QAction* m_navigate_forward_action { nullptr };
    QAction* m_toggle_bookmark_action { nullptr };
    QAction* m_reset_zoom_action { nullptr };
    QAction* m_copy_link_to_highlight_action { nullptr };
    Optional<URL::URL> m_link_to_highlight;
    QAction* m_translate_action { nullptr };
    // One of each per target language, in the order of the state's translation targets.
    Vector<QAction*> m_translate_to_actions;
    Vector<QAction*> m_download_languages_actions;
    QAction* m_show_original_action { nullptr };
    QAction* m_prefer_higher_quality_action { nullptr };
    QAction* m_edit_preferred_languages_action { nullptr };

    // 0 names no view: The Hub couldn't open the tab's page, so it keeps what it's asked for until Reload opens one.
    u64 m_view_id { 0 };
    Optional<u64> m_tab_successor;
    Optional<Hub::View::InitialState> m_initial_state_to_open_view_with;
    struct DeferredLoad {
        URL::URL url;
        Web::Bindings::NavigationHistoryBehavior navigation_history_behavior;
    };
    void release_navigation_once_opened();
    Optional<Variant<DeferredLoad, Web::HTML::PreparedNavigationDescriptor>> m_navigation_once_opened;
    bool m_allow_scripts_to_close { false };
    bool m_pinned { false };
    bool m_current_tab_of_window { false };
    Optional<u64> m_discarded_tab_state_id_once_opened;
    Optional<WebView::SessionHistorySnapshot> m_session_history_snapshot_once_opened;
    WebView::IsPrivate m_is_private { WebView::IsPrivate::No };
    double m_device_pixel_ratio { 1.0 };
    Optional<u64> m_display_id;
    Optional<SessionTabId> m_session_tab_id;
    Optional<String> m_favicon_hash;
    bool m_favicon_is_root { false };

    // The external URLs that the user asked for, one at a time, so that their prompts do not overlap.
    struct PendingExternalURL {
        URL::URL url;
        // NB: The page the user asked from, which the prompt names even if the view goes on to another page meanwhile.
        URL::Origin initiator_origin;
        Function<void()> on_handler_unavailable {};
        // Only a request from the address bar has one, as the user's next navigation of the tab cancels it.
        Optional<u64> address_bar_request_id {};
    };
    bool is_canceled(PendingExternalURL const& request) const { return request.address_bar_request_id.has_value() && request.address_bar_request_id != m_address_bar_request_id; }
    void open_external_url_from_user_input(URL::URL const&);
    void open_next_external_url();
    void open_external_url_with_handler(PendingExternalURL, RefPtr<WebView::ExternalURLHandler>);
    void finish_external_url();
    Queue<PendingExternalURL> m_pending_external_urls;
    bool m_external_url_pending { false };
    u64 m_address_bar_request_id { 0 };
    u64 m_first_input_id_after_address_bar_request { 0 };
    bool m_scales_frames_to_fit { false };
    Hub::ViewState m_state;
    HashMap<u64, NavigationListener> m_navigation_listeners;
    IPC::ReplyScope m_replies;
    u64 m_next_navigation_listener_id { 1 };
    WebView::PageBackingStores m_backing_stores;
    u64 m_backing_stores_page_id { 0 };

    // What only the UI can hold of the input events that the Hub has yet to finish with.
    HashMap<u64, OwnPtr<Web::BrowserInputData>> m_input_in_hub;
    u64 m_next_input_id { 1 };

public:
    decltype(Hub::View::on_load_finish) on_load_finish;
    Function<void()> on_load_from_user_input;
    decltype(Hub::View::on_ready_to_paint) on_ready_to_paint;
    decltype(Hub::View::on_performance_stats) on_performance_stats;
    decltype(Hub::View::on_compositor_layers_change) on_compositor_layers_change;
    Function<void(Web::HTML::ActivateTab, Web::HTML::WebViewHints, u64 view_id)> on_open_new_view;
    decltype(Hub::View::on_activate_tab) on_activate_tab;
    decltype(Hub::View::on_activate_tab_and_window) on_activate_tab_and_window;
    decltype(Hub::View::on_close) on_close;
    // The Hub asks to discard the tab of the view, which the tab may decline.
    Function<void(u64)> on_discard;
    decltype(Hub::View::on_link_hover) on_link_hover;
    decltype(Hub::View::on_link_unhover) on_link_unhover;
    decltype(Hub::View::on_title_change) on_title_change;
    decltype(Hub::View::on_url_change) on_url_change;
    decltype(Hub::View::on_loading_state_change) on_loading_state_change;
    Function<void(bool commits_load)> on_top_level_navigation_commit;
    decltype(Hub::View::on_browser_history_traversal_complete) on_browser_history_traversal_complete;
    decltype(Hub::View::on_request_dictionary_lookup) on_request_dictionary_lookup;
    Function<void(Optional<Gfx::Bitmap const&>)> on_favicon_change;
    decltype(Hub::View::on_cursor_change) on_cursor_change;
    decltype(Hub::View::on_input_method_state_change) on_input_method_state_change;
    decltype(Hub::View::on_enter_tooltip_area) on_enter_tooltip_area;
    decltype(Hub::View::on_leave_tooltip_area) on_leave_tooltip_area;
    decltype(Hub::View::on_content_blocking_change) on_content_blocking_change;
    Function<void(URL::Origin, Utf16String, IPC::Reply<>)> on_request_alert;
    decltype(Hub::View::on_withdraw_dialog) on_withdraw_dialog;
    decltype(Hub::View::on_withdraw_color_picker) on_withdraw_color_picker;
    decltype(Hub::View::on_withdraw_date_picker) on_withdraw_date_picker;
    decltype(Hub::View::on_withdraw_file_picker) on_withdraw_file_picker;
    decltype(Hub::View::on_request_before_unload) on_request_before_unload;
    Function<void(URL::Origin, Utf16String, IPC::Reply<bool>)> on_request_confirm;
    Function<void(URL::Origin, Utf16String, Utf16String, IPC::Reply<Optional<Utf16String>>)> on_request_prompt;
    decltype(Hub::View::on_request_set_prompt_text) on_request_set_prompt_text;
    Function<void(URL::URL, bool, IPC::Reply<Optional<Utf16String>, Utf16String>)> on_request_authentication;
    decltype(Hub::View::on_page_cover_change) on_page_cover_change;
    decltype(Hub::View::on_before_browser_initiated_navigation) on_before_browser_initiated_navigation;
    Function<void(URL::URL const&, URL::Origin const&, String const& application_name, Function<void(bool)>)> on_request_external_url_confirmation;
    decltype(Hub::View::on_request_accept_dialog) on_request_accept_dialog;
    decltype(Hub::View::on_request_website_issue_report) on_request_website_issue_report;
    decltype(Hub::View::on_request_screenshot) on_request_screenshot;
    decltype(Hub::View::on_request_dismiss_dialog) on_request_dismiss_dialog;
    decltype(Hub::View::on_accessibility_tree_received) on_accessibility_tree_received;
    decltype(Hub::View::on_accessibility_tree_changed) on_accessibility_tree_changed;
    decltype(Hub::View::on_accessibility_focus_changed) on_accessibility_focus_changed;
    decltype(Hub::View::on_restore_window) on_restore_window;
    decltype(Hub::View::on_reposition_window) on_reposition_window;
    decltype(Hub::View::on_resize_window) on_resize_window;
    decltype(Hub::View::on_maximize_window) on_maximize_window;
    decltype(Hub::View::on_minimize_window) on_minimize_window;
    decltype(Hub::View::on_fullscreen_window) on_fullscreen_window;
    decltype(Hub::View::on_exit_fullscreen_window) on_exit_fullscreen_window;
    decltype(Hub::View::on_pointer_lock_change) on_pointer_lock_change;
    decltype(Hub::View::on_request_color_picker) on_request_color_picker;
    Function<void(Utf16String, Utf16String, Utf16String, Utf16String, IPC::Reply<Optional<Utf16String>>)> on_request_date_picker;
    decltype(Hub::View::on_request_permission) on_request_permission;
    Function<void(WebView::PermissionPromptRequest const&)> on_cancel_permission_prompt;
    Function<void(IPC::Reply<bool>)> on_request_paste_confirmation;
    // Has the user choose a monitor or a window to share with the document of the origin in the browser's own picker,
    // and replies with what the user chose, or with nothing once the user cancels.
    Function<void(ScreenCapture::SelectionOptions, URL::Origin const& origin_of_asking_document, IPC::Reply<Optional<WebView::DisplayCaptureChoice>>)> on_request_display_capture_choice;
    decltype(Hub::View::on_request_passkey_choice) on_request_passkey_choice;
    decltype(Hub::View::on_request_security_key_prompt) on_request_security_key_prompt;
    decltype(Hub::View::on_update_phone_prompt) on_update_phone_prompt;
    decltype(Hub::View::on_dismiss_passkey_prompt) on_dismiss_passkey_prompt;
    decltype(Hub::View::on_request_pin) on_request_pin;
    decltype(Hub::View::on_show_passkey_message) on_show_passkey_message;
    decltype(Hub::View::on_tab_indicator_change) on_tab_indicator_change;
    Function<void(Hub::ViewState const& previous_state)> on_state_change;
    Function<void(Web::HTML::FileFilter, Web::HTML::AllowMultipleFiles, IPC::Reply<Vector<Web::HTML::SelectedFile>>)> on_request_file_picker;
    decltype(Hub::View::on_show_validation_message) on_show_validation_message;
    Function<void(Gfx::IntRect, float, Vector<Web::HTML::SelectItem>, IPC::Reply<Optional<u32>>)> on_request_select_dropdown;
    decltype(Hub::View::on_update_select_dropdown) on_update_select_dropdown;
    decltype(Hub::View::on_finish_handling_key_event) on_finish_handling_key_event;
    decltype(Hub::View::on_finish_handling_mouse_event) on_finish_handling_mouse_event;
    decltype(Hub::View::on_picture_in_picture_control_activated) on_picture_in_picture_control_activated;
    decltype(Hub::View::on_finish_handling_drag_event) on_finish_handling_drag_event;
    decltype(Hub::View::on_find_in_page) on_find_in_page;
    decltype(Hub::View::on_page_background_color_change) on_page_background_color_change;
    decltype(Hub::View::on_screen_wake_lock_state_changed) on_screen_wake_lock_state_changed;
    decltype(Hub::View::on_web_content_crashed) on_web_content_crashed;
    decltype(Hub::View::on_crash_overlay_state_change) on_crash_overlay_state_change;
    decltype(Hub::View::on_crash_report_saved) on_crash_report_saved;
};

}
