/*
 * Copyright (c) 2020-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2022, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2023-2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Assertions.h>
#include <AK/ByteBuffer.h>
#include <AK/Function.h>
#include <AK/JsonValue.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Queue.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <LibAudio/Forward.h>
#include <LibAudio/PlaybackGroupId.h>
#include <LibCamera/Forward.h>
#include <LibCompositing/Types.h>
#include <LibCore/Forward.h>
#include <LibGC/Root.h>
#include <LibGC/Weak.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/Cursor.h>
#include <LibGfx/Forward.h>
#include <LibGfx/Palette.h>
#include <LibGfx/Point.h>
#include <LibGfx/Rect.h>
#include <LibGfx/ShareableBitmap.h>
#include <LibGfx/Size.h>
#include <LibHTTP/Cookie/Cookie.h>
#include <LibHTTP/Forward.h>
#include <LibHTTP/HSTS/ParsedHSTSPolicy.h>
#include <LibHTTP/Header.h>
#include <LibIPC/Forward.h>
#include <LibIPC/TransportHandle.h>
#include <LibRequests/CacheState.h>
#include <LibRequests/NetworkError.h>
#include <LibRequests/RequestTimingInfo.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWeb/Bindings/AgentType.h>
#include <LibWeb/Bindings/Navigation.h>
#include <LibWeb/DOM/RequestFullscreenError.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/Geolocation/Geolocation.h>
#include <LibWeb/Geolocation/GeolocationCoordinates.h>
#include <LibWeb/HTML/DedicatedWorkerThreadLink.h>
#include <LibWeb/HTML/NavigationSourceSnapshot.h>
#include <LibWeb/HTML/PreparedNavigationDescriptor.h>
#include <LibWeb/HTML/SameDocumentNavigationEntry.h>
#include <LibWeb/HTML/Scripting/ScriptRegistry.h>
#include <LibWeb/HTML/SessionHistoryEntry.h>
#include <LibWeb/HTML/StructuredSerialize.h>
#include <LibWeb/HTML/TokenizedFeatures.h>
#include <LibWeb/HTML/UserNavigationInvolvement.h>
#include <LibWeb/HTML/WebViewHints.h>
#include <LibWeb/Loader/FileRequest.h>
#include <LibWeb/MediaClient/Forward.h>
#include <LibWeb/Page/PageCursor.h>
#include <LibWeb/Page/PageHoverLink.h>
#include <LibWeb/Page/ScreenWakeLockHandle.h>
#include <LibWeb/Painting/ChromeMetrics.h>
#include <LibWebCommon/CSS/PreferredColorScheme.h>
#include <LibWebCommon/CSS/PreferredContrast.h>
#include <LibWebCommon/CSS/PreferredMotion.h>
#include <LibWebCommon/ContentSecurityPolicy/RemoteViolationDirective.h>
#include <LibWebCommon/FileAPI/SerializedBlobURLEntry.h>
#include <LibWebCommon/FileSystem/FileSystemRequest.h>
#include <LibWebCommon/Fullscreen/FullscreenRequestType.h>
#include <LibWebCommon/Gamepad/GamepadSnapshot.h>
#include <LibWebCommon/HTML/ActivateTab.h>
#include <LibWebCommon/HTML/ColorPickerUpdateState.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/FaviconChangeCause.h>
#include <LibWebCommon/HTML/FileFilter.h>
#include <LibWebCommon/HTML/FocusTrigger.h>
#include <LibWebCommon/HTML/HistoryHandlingBehavior.h>
#include <LibWebCommon/HTML/HistoryOperation.h>
#include <LibWebCommon/HTML/POSTResource.h>
#include <LibWebCommon/HTML/PostedMessageDescriptor.h>
#include <LibWebCommon/HTML/ReplicatedNavigableState.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebCommon/HTML/SelectItem.h>
#include <LibWebCommon/HTML/UserActivationConsumption.h>
#include <LibWebCommon/HTML/VisibilityState.h>
#include <LibWebCommon/HTML/WindowType.h>
#include <LibWebCommon/HTML/WorkerAgentForward.h>
#include <LibWebCommon/IndexedDB/TransactionChanges.h>
#include <LibWebCommon/Page/CompositorContextId.h>
#include <LibWebCommon/Page/ContextMenuForInputEventsTarget.h>
#include <LibWebCommon/Page/EventResult.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/Page/InputTrace.h>
#include <LibWebCommon/Page/MediaContextMenu.h>
#include <LibWebCommon/Page/NavigationTarget.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebCommon/Page/PendingDialog.h>
#include <LibWebCommon/Page/QueuedInputEvent.h>
#include <LibWebCommon/Page/SpellingError.h>
#include <LibWebCommon/Page/TextEditingCommand.h>
#include <LibWebCommon/Page/TextReplacement.h>
#include <LibWebCommon/Page/Translation.h>
#include <LibWebCommon/Page/ViewportIsFullscreen.h>
#include <LibWebCommon/Page/WritingSuggestion.h>
#include <LibWebCommon/Permissions/Permissions.h>
#include <LibWebCommon/PixelUnits.h>
#include <LibWebCommon/ServiceWorker/ServiceWorkerTypes.h>
#include <LibWebCommon/StorageAPI/StorageEndpoint.h>
#include <LibWebCommon/UIEvents/KeyCode.h>
#include <LibWebCommon/WebAuthentication/AuthenticatorMessages.h>
#include <LibWebCommon/WebExtensions/ExtensionViewType.h>
#include <LibWebCommon/WebView/StorageSetResult.h>

namespace Web {

// The misspelling a right-click landed on, which the context menu's guesses replace.
struct ContextMenuMisspelling {
    GC::Weak<DOM::Text> text;
    size_t start { 0 };
    size_t end { 0 };
    Utf16String word;
};

class PageClient;

namespace Bindings {

enum class MediaSessionAction : u8;

}

namespace Compositor {

class CompositorContextHandle;
class CompositorHost;

}

namespace MediaSession {

class ActiveMediaSessionTracker;
struct MediaSessionState;

}

enum class ScreenshotOrigin : u8 {
    Document,
    Viewport,
};

enum class HubWillReply : u8 {
    No,
    Yes,
};

class WEB_API Page final : public GC::Cell {
    GC_CELL(Page, GC::Cell);
    GC_DECLARE_ALLOCATOR(Page);

public:
    static GC::Ref<Page> create(GC::Ref<PageClient>);

    ~Page();

    PageClient& client() { return m_client; }
    PageClient const& client() const { return m_client; }
    void acquire_screen_wake_lock();
    void release_screen_wake_lock();
    bool is_screen_wake_lock_active() const { return m_active_screen_wake_lock_count > 0; }
    bool has_compositor_host() const;
    void ensure_compositor_host();
    void retire_page_compositor_context(OwnPtr<Compositor::CompositorContextHandle>);
    OwnPtr<Compositor::CompositorContextHandle> take_retired_page_compositor_context();
    void drop_retired_page_compositor_context();
    Compositor::CompositorHost& compositor_host();
    Compositor::CompositorHost const& compositor_host() const;

    void set_top_level_traversable(GC::Ref<HTML::Navigable>);
    GC::Ref<HTML::Navigable> top_level_traversable() const;
    bool has_top_level_traversable() const { return m_top_level_traversable != nullptr; }

    GC::Ref<HTML::LocalNavigable> local_traversable() const;
    bool has_local_traversable() const;
    GC::RootVector<GC::Ref<HTML::LocalNavigable>> local_roots() const;
    Vector<GC::Root<HTML::LocalNavigable>> hosted_navigables() const;
    GC::Ptr<HTML::Navigable> navigable_with_id(HTML::CrossProcessId) const;

    void hold_navigable_being_destroyed(Badge<HTML::NavigableContainer>, GC::Ref<HTML::Navigable>);
    void release_navigable_being_destroyed(Badge<HTML::NavigableContainer>, HTML::Navigable&);

    void create_remote_navigable_graph(Vector<HTML::RemoteNavigableDescriptor>);
    void insert_remote_navigable(HTML::RemoteNavigableDescriptor);
    void remove_remote_navigable(HTML::CrossProcessId);
    void update_remote_navigable(HTML::CrossProcessId, HTML::ReplicatedNavigableState);
    void content_navigable_completely_finished_loading(HTML::CrossProcessId);

    GC::Ref<HTML::LocalNavigable> begin_hosting(HTML::CrossProcessId, HTML::SessionHistoryEntryDescriptor const& current_history_entry);
    void set_browsing_context_group(u64 browsing_context_group_id);
    void adopt_hosted(HTML::LocalNavigable&);
    void discard_provisional_navigable(HTML::CrossProcessId);
    void stop_hosting(HTML::CrossProcessId, HTML::ReplicatedNavigableState);
    void stop_hosting(HTML::LocalNavigable&, HTML::ReplicatedNavigableState);

    HTML::VisibilityState system_visibility_state() const { return m_system_visibility_state; }
    void set_system_visibility_state(HTML::VisibilityState visibility_state) { m_system_visibility_state = visibility_state; }
    bool top_level_traversable_has_user_attention() const;
    void notify_document_about_user_activation(HTML::CrossProcessId document_id);
    void unfullscreen_descendant_documents(Vector<GC::Root<HTML::Navigable>> const&);
    enum class ElementIsRequestedElement : u8 {
        No,
        Yes,
    };
    GC::Ptr<HTML::LocalNavigable> fullscreen_element_and_its_containers(GC::Ref<DOM::Element>, Fullscreen::RequestType, ElementIsRequestedElement);

    void discard();
    bool has_been_discarded() const { return m_has_been_discarded; }

    HTML::HistoryExecutor& history_executor();

    PictureInPicture::PictureInPictureController& picture_in_picture_controller() const { return *m_picture_in_picture_controller; }

    GC::Ptr<HTML::Navigable> focused_navigable() const;
    GC::Ptr<HTML::LocalNavigable> hosted_focused_navigable() const;
    void set_focused_navigable(HTML::Navigable&);
    void system_focus_changed();
    void focused_navigable_changed_in_another_page(HTML::CrossProcessId);
    void navigable_document_destroyed(Badge<DOM::Document>, HTML::LocalNavigable&);

    void queue_screenshot_task(Compositing::ScreenshotRequestId, Optional<UniqueNodeID> node_id, ScreenshotOrigin = ScreenshotOrigin::Document);
    void process_screenshot_requests();

    CSSPixelPoint device_to_css_point(DevicePixelPoint) const;
    DevicePixelPoint css_to_device_point(CSSPixelPoint) const;
    DevicePixelRect css_to_device_rect(CSSPixelRect) const;
    CSSPixelRect device_to_css_rect(DevicePixelRect) const;
    CSSPixelSize device_to_css_size(DevicePixelSize) const;
    DevicePixelRect enclosing_device_rect(CSSPixelRect) const;
    ChromeMetrics chrome_metrics() const;

    EventResult handle_mouseup(HTML::LocalNavigable& root, DevicePixelPoint, DevicePixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, Optional<RemoteInputEventTarget>* remote_target);
    EventResult handle_mousedown(HTML::LocalNavigable& root, DevicePixelPoint, DevicePixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, int click_count, Optional<Web::ScrollbarDraggedByCompositor> const&, Optional<RemoteInputEventTarget>* remote_target, bool ends_middle_button_scroll = false);
    EventResult handle_mousemove(HTML::LocalNavigable& root, DevicePixelPoint, DevicePixelPoint screen_position, unsigned buttons, unsigned modifiers, Optional<RemoteInputEventTarget>* remote_target);
    EventResult handle_mouseleave(HTML::LocalNavigable& root);
    EventResult handle_mousecancel(HTML::LocalNavigable& root);
    EventResult handle_mousewheel(HTML::LocalNavigable& root, DevicePixelPoint, DevicePixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, double wheel_delta_x, double wheel_delta_y, double wheel_tick_120ths_x, double wheel_tick_120ths_y, Web::WheelDeltaPrecision, Web::ScrollGesturePhase, bool async_scroll_performed_default_action, Optional<AsyncScrollOperation>* async_scroll_operation, Optional<RemoteInputEventTarget>* remote_target, Optional<Web::WheelGestureMark>);
    EventResult handle_drag_and_drop_event(HTML::LocalNavigable& root, DragEvent::Type, DevicePixelPoint, DevicePixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, Vector<HTML::SelectedFile> files);
    EventResult handle_pinch_event(HTML::LocalNavigable& root, PinchEvent const&, Optional<RemoteInputEventTarget>* remote_target);

    EventResult handle_mouseup(DevicePixelPoint, DevicePixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers);
    EventResult handle_mousedown(DevicePixelPoint, DevicePixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, int click_count);
    EventResult handle_mousemove(DevicePixelPoint, DevicePixelPoint screen_position, unsigned buttons, unsigned modifiers);
    EventResult handle_mouseleave();
    EventResult handle_mousecancel();
    void set_mouse_event_tracking_navigable(Badge<EventHandler>, HTML::LocalNavigable&);
    bool select_word_for_dictionary_lookup(DevicePixelPoint);
    UniqueNodeID node_id_at_position(DevicePixelPoint);
    EventResult handle_mousewheel(DevicePixelPoint, DevicePixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, double wheel_delta_x, double wheel_delta_y, double wheel_tick_120ths_x, double wheel_tick_120ths_y, Web::WheelDeltaPrecision = Web::WheelDeltaPrecision::Discrete, Web::ScrollGesturePhase = Web::ScrollGesturePhase::None, bool async_scroll_performed_default_action = false, Optional<AsyncScrollOperation>* async_scroll_operation = nullptr);

    EventResult handle_drag_and_drop_event(DragEvent::Type, DevicePixelPoint, DevicePixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, Vector<HTML::SelectedFile> files);
    EventResult handle_pinch_event(DevicePixelPoint point, unsigned modifiers, double scale);

    EventResult handle_keydown(UIEvents::KeyCode, unsigned modifiers, u32 code_point, bool repeat, bool should_insert_text, bool async_scroll_performed_default_action = false, ReadonlySpan<TextEditingCommand> editing_commands = {}, bool native_editing_binding_resolved = false, Optional<u64> user_input_scroll_count_with_nothing_to_scroll = {}, UIEvents::KeyCode physical_key = UIEvents::KeyCode::Key_Invalid, UIEvents::KeyCode unmodified_key = UIEvents::KeyCode::Key_Invalid);
    EventResult handle_keyup(UIEvents::KeyCode, unsigned modifiers, u32 code_point, bool repeat, UIEvents::KeyCode physical_key = UIEvents::KeyCode::Key_Invalid, UIEvents::KeyCode unmodified_key = UIEvents::KeyCode::Key_Invalid);

    void handle_gamepad_connected(Gamepad::GamepadDescription const&);
    void handle_gamepad_updated(Gamepad::GamepadState const&);
    void handle_gamepad_disconnected(Gamepad::GamepadHandle);

    Gfx::Palette palette() const;
    CSSPixelRect web_exposed_screen_area() const;
    CSSPixelRect web_exposed_available_screen_area() const;
    CSS::PreferredColorScheme preferred_color_scheme() const;
    void set_preferred_color_scheme_override_for_testing(Optional<CSS::PreferredColorScheme> color_scheme) { m_preferred_color_scheme_override_for_testing = color_scheme; }
    CSS::PreferredContrast preferred_contrast() const;
    CSS::PreferredMotion preferred_motion() const;

    bool is_scripting_enabled() const { return m_is_scripting_enabled; }
    void set_is_scripting_enabled(bool b) { m_is_scripting_enabled = b; }

    // The browser keeps script from closing a top-level traversable that it opened for itself, such as the background
    // page of a WebExtension.
    bool top_level_traversable_is_closable_by_script() const { return m_top_level_traversable_is_closable_by_script; }
    void set_top_level_traversable_is_closable_by_script(bool closable) { m_top_level_traversable_is_closable_by_script = closable; }

    // The browser never renders some pages that it keeps open for itself, so their documents are hidden for good, and
    // have no rendering opportunities that would evaluate their media queries.
    bool is_never_rendered() const { return m_is_never_rendered; }
    void set_is_never_rendered(bool is_never_rendered) { m_is_never_rendered = is_never_rendered; }

    // The popup of a WebExtension's toolbar button is browser UI, which script of the popup can always close, and
    // which the browser sizes to fit its content, as the page tells it.
    bool is_extension_popup() const { return m_extension_view_type == WebExtensions::ExtensionViewType::Popup; }
    bool is_extension_sidebar() const { return m_extension_view_type == WebExtensions::ExtensionViewType::Sidebar; }

    // What the browser shows the page in, as the pages of an extension see it, the ID of the tab, if it is one, and the
    // ID of the window that it is in, or for a page in no tab, the window that it acts from, if there is one.
    WebExtensions::ExtensionViewType extension_view_type() const { return m_extension_view_type; }
    Optional<u64> extension_tab_id() const { return m_extension_tab_id; }
    Optional<u64> extension_window_id() const { return m_extension_window_id; }
    void set_extension_view(WebExtensions::ExtensionViewType type, Optional<u64> tab_id, Optional<u64> window_id)
    {
        m_extension_view_type = type;
        m_extension_tab_id = tab_id;
        m_extension_window_id = window_id;
    }

    bool should_block_pop_ups() const { return m_should_block_pop_ups; }
    void set_should_block_pop_ups(bool b) { m_should_block_pop_ups = b; }

    bool enable_autoscroll() const { return m_enable_autoscroll; }
    void set_enable_autoscroll(bool b) { m_enable_autoscroll = b; }

    bool enable_primary_paste() const { return m_enable_primary_paste; }
    void set_enable_primary_paste(bool b) { m_enable_primary_paste = b; }

    // Whether the UI process replaces self-signed certificate error pages with trust prompts.
    bool offers_to_trust_self_signed_certificates() const { return m_offers_to_trust_self_signed_certificates; }
    void set_offers_to_trust_self_signed_certificates(bool b) { m_offers_to_trust_self_signed_certificates = b; }
    // The same, for certificates that fail verification for any other reason.
    bool offers_to_trust_invalid_certificates() const { return m_offers_to_trust_invalid_certificates; }
    void set_offers_to_trust_invalid_certificates(bool b) { m_offers_to_trust_invalid_certificates = b; }

    u64 wheel_event_listener_state_generation() const { return m_wheel_event_listener_state_generation; }
    u64 keyboard_scroll_state_generation() const { return m_keyboard_scroll_state_generation; }
    void invalidate_compositor_wheel_event_listener_state(DOM::Document&);
    void invalidate_compositor_keyboard_scroll_state();
    void invalidate_compositor_keyboard_scroll_state_for_document(DOM::Document const&);
    void keyboard_scroll_event_path_changed(DOM::EventTarget const&);
    void keyboard_scroll_dom_tree_changed(DOM::Node const&);
    void keyboard_scroll_editability_changed(DOM::Document&);
    Compositing::KeyboardScrollState take_keyboard_scroll_state_for_compositor();
    bool needs_beforeunload_check() const { return m_needs_beforeunload_check; }
    void update_needs_beforeunload_check();
    bool had_user_edits() const { return m_had_user_edits; }
    void update_had_user_edits();

    bool is_webdriver_active() const { return m_is_webdriver_active; }
    void set_is_webdriver_active(bool b) { m_is_webdriver_active = b; }

    bool is_in_tooltip_area() const { return m_is_in_tooltip_area; }
    void set_is_in_tooltip_area(bool b) { m_is_in_tooltip_area = b; }

    GC::Ptr<HTML::LocalNavigable> hover_reporting_navigable() const { return m_hover_reporting_navigable.ptr(); }
    void set_hover_reporting_navigable(Badge<EventHandler>, GC::Ptr<HTML::LocalNavigable>);
    void set_middle_button_scrolling_navigable(Badge<EventHandler>, GC::Ptr<HTML::LocalNavigable>);
    GC::Ptr<HTML::LocalNavigable> middle_button_scrolling_navigable() const { return m_middle_button_scrolling_navigable.ptr(); }
    u64 middle_button_scroll_input_event_id() const { return m_middle_button_scroll_input_event_id; }
    void end_middle_button_scroll_for_press(u64 input_event_id);
    bool press_ends_a_middle_button_scroll() const { return m_press_ends_a_middle_button_scroll; }

    void did_lock_pointer(DOM::Document&);
    void did_unlock_pointer(DOM::Document&);
    // How far the locked pointer moved with the mouse event that is handled now.
    CSSPixelPoint& locked_pointer_movement(Badge<HTML::EventLoop>) { return m_locked_pointer_movement; }
    CSSPixelPoint locked_pointer_movement() const { return m_locked_pointer_movement; }
    // Whether the mouse event that is handled now is a click of the user that opens a link in a background tab.
    bool& is_handling_background_tab_click(Badge<HTML::EventLoop>) { return m_is_handling_background_tab_click; }
    bool is_handling_background_tab_click() const { return m_is_handling_background_tab_click; }

    Gfx::Cursor current_cursor() const { return m_cursor->current(); }
    PageCursor& cursor() { return *m_cursor; }
    PageHoverLink& hover_link() { return *m_hover_link; }

    DevicePixelPoint window_position() const { return m_window_position; }
    void set_window_position(DevicePixelPoint position) { m_window_position = position; }

    DevicePixelSize window_size() const { return m_window_size; }
    void set_window_size(DevicePixelSize size) { m_window_size = size; }

    void did_complete_window_rect_request(u64 completion_id);
    void set_window_rect_observer(GC::Ptr<GC::Function<void(DevicePixelRect, u64)>> window_rect_observer) { m_window_rect_observer = window_rect_observer; }

    void did_receive_network_activity(Fetch::Engine::Event::TransportActivity const&);

    void did_request_alert(Utf16String const& message);
    void alert_closed();

    bool did_request_before_unload(String const& source, HTML::EventLoop&);
    void before_unload_closed(bool accepted);

    bool did_request_confirm(Utf16String const& message);
    void confirm_closed(bool accepted);

    Optional<Utf16String> did_request_prompt(Utf16String const& message, Utf16String const& default_);
    void prompt_closed(Optional<Utf16String> response);

    using PendingDialog = Web::PendingDialog;
    void did_open_dialog_in_another_process(PendingDialog, Utf16String const& message);
    bool has_pending_dialog() const { return m_pending_dialog != PendingDialog::None; }
    PendingDialog pending_dialog() const { return m_pending_dialog; }
    Optional<Utf16String> const& pending_dialog_text() const { return m_pending_dialog_text; }
    void dismiss_dialog(GC::Ref<GC::Function<void()>> on_dialog_closed);
    void accept_dialog(GC::Ref<GC::Function<void()>> on_dialog_closed);

    void add_unloading_canceled_check(Badge<HTML::CheckUnloadingCanceledState>, GC::Ref<HTML::CheckUnloadingCanceledState>);
    void remove_unloading_canceled_check(Badge<HTML::CheckUnloadingCanceledState>, GC::Ref<HTML::CheckUnloadingCanceledState>);

    void did_request_color_picker(GC::Weak<HTML::HTMLInputElement> target, Color current_color);
    void color_picker_update(Optional<Color> picked_color, HTML::ColorPickerUpdateState state);

    void did_request_date_picker(GC::Weak<HTML::HTMLInputElement> target, Utf16String input_type, Utf16String value, Utf16String minimum, Utf16String maximum);
    void date_picker_closed(Optional<Utf16String> picked_value);

    void did_request_file_picker(GC::Weak<HTML::HTMLInputElement> target, HTML::FileFilter const& accepted_file_types, HTML::AllowMultipleFiles);
    void file_picker_closed(Span<HTML::SelectedFile> selected_files);

    bool did_request_select_dropdown(HTML::HTMLElement& target, Vector<HTML::SelectItem> items);
    void select_dropdown_closed(u64 request_id, Optional<u32> const& selected_item_id);
    u64 select_dropdown_request_id() const { return m_select_dropdown_request_id; }
    void close_select_dropdown_of(HTML::HTMLElement const&);
    Vector<HTML::SelectItem> const& select_dropdown_items() const { return m_select_dropdown_items; }
    CSSPixelRect last_select_dropdown_rect() const { return device_to_css_rect(m_last_select_dropdown_rect); }

    // NB: The data is missing if the page may not read the system clipboard.
    using ClipboardRequest = GC::Ref<GC::Function<void(Optional<Vector<Clipboard::SystemClipboardItem>>)>>;
    void request_clipboard_entries_for_paste(ClipboardRequest);
    void request_clipboard_entries(ClipboardRequest, HTML::CrossProcessId reading_document_id);
    void retrieved_clipboard_entries(u64 request_id, Optional<Vector<Clipboard::SystemClipboardItem>>);

    using SpellCheckRequest = GC::Ref<GC::Function<void(Vector<SpellingError>)>>;
    bool spell_checking_available() const { return m_spell_checking_available; }
    void set_spell_checking_available(bool available) { m_spell_checking_available = available; }
    void request_spell_check(Utf16String const& text, SpellCheckRequest);
    void did_check_spelling(u64 request_id, Vector<SpellingError>);
    bool has_pending_spell_checks() const { return !m_pending_spell_check_requests.is_empty(); }

    // For tests: Calls the callback once no document of the page has spellchecking queued or in flight.
    void when_spell_checking_settled(GC::Ref<GC::Function<void()>>);
    void notify_spell_check_progress();

    // Translating the page's documents: The UI process decides the languages, and translates each unit of text the
    // documents send it.
    TranslationLanguageSample translation_language_sample();
    void start_translation(String source_language, String target_language);
    void stop_translation();
    bool is_translating() const { return m_translation_target_language.has_value(); }
    void did_translate(TranslatedUnit);
    void did_completely_load_document(DOM::Document&);
    void start_document_translation(DOM::Document&);
    u64 allocate_translation_unit_id() { return m_next_translation_unit_id++; }
    // Sends the most urgent units of the page's documents, as many as may be in flight at once.
    void notify_translation_progress();

    // For tests: Translates the page as its translation menu would, and calls the callback once no document of the
    // page has text waiting to be translated or in flight.
    void request_translation_for_testing(String const& target_language);
    void when_translation_settled(GC::Ref<GC::Function<void()>>);

    using WritingSuggestionRequest = GC::Ref<GC::Function<void(Optional<WritingSuggestion>)>>;
    bool writing_suggestions_available() const { return m_writing_suggestions_available; }
    void set_writing_suggestions_available(bool available) { m_writing_suggestions_available = available; }
    void request_writing_suggestion(Utf16String const& text, u32 caret_offset, WritingSuggestionRequest);
    void did_get_writing_suggestion(u64 request_id, Optional<WritingSuggestion>);
    bool has_pending_writing_suggestions() const { return !m_pending_writing_suggestion_requests.is_empty(); }

    // For tests: Calls the callback once no document of the page has a writing suggestion request queued or in flight.
    void when_writing_suggestions_settled(GC::Ref<GC::Function<void()>>);
    void notify_writing_suggestion_progress();
    // For tests: Calls the callback when the next writing suggestion request goes to the UI process.
    void when_writing_suggestion_requested(GC::Ref<GC::Function<void()>>);

    using TextReplacementRequest = GC::Ref<GC::Function<void(Optional<TextReplacement>)>>;
    void request_text_replacement(Utf16String const& text, TextReplacementRequest);
    void did_find_text_replacement(u64 request_id, Optional<TextReplacement>);
    // For tests.
    void when_text_replacements_settled(GC::Ref<GC::Function<void()>>);
    // So an answer can find its word where an earlier replacement moved it.
    u64 text_replacement_serial() const { return m_text_replacement_serial; }
    void record_text_replacement(DOM::Text const&, size_t old_end, i64 delta);
    i64 text_replacement_shift_since(DOM::Text const&, u64 serial, size_t position) const;

    using GeolocationPositionResult = Variant<Geolocation::CoordinatesData, Geolocation::GeolocationPositionErrorCode>;
    using GeolocationPositionCallback = GC::Ref<GC::Function<void(GeolocationPositionResult)>>;
    enum class GeolocationRequestType : u8 {
        OneShot,
        Watch,
    };
    u64 request_geolocation_position(HTML::CrossProcessId requesting_document_id, GeolocationPositionCallback, GeolocationRequestType = GeolocationRequestType::OneShot);
    void cancel_geolocation_position_request(u64 request_id);
    void start_next_geolocation_position_request();
    void receive_geolocation_position(u64 request_id, GeolocationPositionResult);

    // The browser-process bridge for the Permissions spec's "ask the user for express permission" step.
    using PermissionPromptCallback = GC::Ref<GC::Function<void(Web::Permissions::EffectiveState)>>;
    // The requester names the device where it has said which camera (e.g.) it wants, which leaves the user no choice of one
    // to be offered.
    void request_permission(HTML::CrossProcessId requesting_document_id, Utf16String const& name, bool names_device, PermissionPromptCallback);
    void permission_request_completed(u64 request_id, Web::Permissions::EffectiveState);

    // The list of notifications (https://notifications.spec.whatwg.org/#list-of-notifications) this page has asked
    // the UI process to show, by the id that names each one across the bridge.
    u64 allocate_notification_id() { return m_next_notification_id++; }
    void register_showing_notification(u64 notification_id, GC::Ref<NotificationsAPI::Notification>);
    void unregister_notification(u64 notification_id);
    void notification_shown(u64 notification_id);
    void notification_show_failed(u64 notification_id);
    void notification_clicked(u64 notification_id);
    void notification_closed(u64 notification_id, bool by_user);
    // The document whose script created notifications is gone: Their objects can't get events any more, and the UI
    // process hears that, so a later click opens the site instead.
    void notifications_document_destroyed(DOM::Document const&);

    // The WebAuthn ceremonies that this page asked the browser process for, which holds the authenticators.
    using MakeCredentialCallback = GC::Ref<GC::Function<void(WebAuthentication::MakeCredentialResult const&)>>;
    u64 make_credential(HTML::CrossProcessId document_id, WebAuthentication::MakeCredentialRequest const&, MakeCredentialCallback);
    void make_credential_completed(u64 request_id, WebAuthentication::MakeCredentialResult const&);
    using GetAssertionCallback = GC::Ref<GC::Function<void(WebAuthentication::GetAssertionResult const&)>>;
    u64 get_assertion(HTML::CrossProcessId document_id, WebAuthentication::GetAssertionRequest const&, GetAssertionCallback);
    // The page gave up on the ceremony, such as when script aborted it.
    void cancel_web_authentication_request(u64 request_id);
    // NB: A document that goes away gets no answer, and the user is no longer asked for it.
    void cancel_web_authentication_requests_of_document(HTML::CrossProcessId document_id);
    void get_assertion_completed(u64 request_id, WebAuthentication::GetAssertionResult const&);

    // https://w3c.github.io/geolocation/#dfn-emulated-position-data
    // NB: The top-level traversable's, which the UI process tells every page representing it.
    Geolocation::EmulatedPositionData const& emulated_position_data() const { return m_emulated_position_data; }
    void set_emulated_position_data(Geolocation::EmulatedPositionData);
    void set_emulated_position_data(Geolocation::CoordinatesData);
    u64 register_emulated_position_data_observer(GC::Ref<GC::Function<void()>>);
    void unregister_emulated_position_data_observer(u64 observer_id);

    enum class PendingNonBlockingDialog {
        None,
        ColorPicker,
        DatePicker,
        FilePicker,
        Select,
    };

    void register_media_element(Badge<HTML::HTMLMediaElement>, UniqueNodeID media_id);
    void unregister_media_element(Badge<HTML::HTMLMediaElement>, UniqueNodeID media_id);
    void for_each_media_element(Function<void(HTML::HTMLMediaElement&)> const&);
    MediaSession::ActiveMediaSessionTracker& active_media_session_tracker() { return *m_active_media_session_tracker; }
    void handle_media_session_action(Bindings::MediaSessionAction, Optional<double> seek_offset = {}, Optional<double> seek_time = {}, Optional<bool> fast_seek = {});
    bool has_media_element_playing_audio(DOM::Document const&) const;
    Vector<GC::Root<HTML::HTMLVideoElement>> video_elements_of(DOM::Document const&);

    void sync_media_element_video_sink_ticking(ReadonlySpan<GC::Root<DOM::Document>> laid_out_documents);
    void restore_all_media_element_video_sinks();
    void detach_all_media_element_video_sinks_after_compositor_lost();

    void register_canvas_element(Badge<HTML::HTMLCanvasElement>, UniqueNodeID canvas_id);
    void unregister_canvas_element(Badge<HTML::HTMLCanvasElement>, UniqueNodeID canvas_id);
    void enqueue_offscreen_canvas_placeholder_commit(HTML::OffscreenCanvas&);

    void prepare_canvas_contexts_for_compositing();
    void restore_lost_webgl_contexts();
    void notify_all_canvas_elements_of_lost_backing_storage();
    void notify_all_webgl_contexts_lost();

    bool is_compositor_lost() const { return m_compositor_lost; }
    void did_lose_compositor();
    void did_reconnect_compositor();
    void when_compositor_reconnects(Function<void()>);
    void did_finish_reconnecting_compositor();

    // A screenshot the Browser asked for whose frame was named to the compositor is named again to one that replaces a
    // lost one, until the Browser has the screenshot or no longer wants it.
    void hold_screenshot_until_finished(Compositing::ScreenshotRequestId, Function<void(Page&)> name_frame_again);
    void screenshot_finished(Compositing::ScreenshotRequestId);
    // Tells the Browser that the screenshot it asked for won't be taken.
    void cancel_screenshot(Compositing::ScreenshotRequestId);

    struct ContextMenuRequest {
        enum class Kind : u8 {
            Page,
            Image,
            Link,
            Media,
        };
        Kind kind { Kind::Page };
        GC::Ref<DOM::Node> target;
        CSSPixelPoint position;
        Optional<Web::MediaContextMenu> media {};
        Optional<URL::URL> link_url {};
        Optional<String> image_mime_type {};
    };
    void record_context_menu_request(Badge<EventHandler>, ContextMenuRequest);
    void clear_context_menu_request() { m_context_menu_request.clear(); }
    void record_context_menu_misspelling(Badge<EventHandler>, Optional<ContextMenuMisspelling> misspelling) { m_context_menu_misspelling = move(misspelling); }
    void replace_context_menu_misspelling(Utf16String const& replacement);
    void accept_spelling_word(Utf16String const& word);
    bool is_accepted_spelling_word(Utf16View word) const;
    void forget_accepted_spelling_words() { m_accepted_spelling_words.clear(); }

    void request_spelling_menu_action_for_testing(SpellingMenuActionForTesting, u32 guess_index, GC::Ref<GC::Function<void(String)>> on_complete);
    void did_complete_spelling_menu_action_for_testing(String menu);
    Optional<ContextMenuRequest> take_context_menu_request();

    // The routing decisions this process makes for input events, which a test can trace.
    InputTraceRecorder& input_trace() { return m_input_trace; }

    // The image of the last image context menu, whose pixels its Copy Image action reads when it is chosen.
    void did_request_image_context_menu(UniqueNodeID image_id) { m_image_context_menu_element_id = image_id; }
    void copy_context_menu_image();

    using MediaContextMenu = Web::MediaContextMenu;
    void did_request_media_context_menu(UniqueNodeID media_id, HTML::CrossProcessId local_root_id, HTML::CrossProcessId navigable_id, CSSPixelPoint, ByteString const& target, unsigned modifiers, MediaContextMenu const&, Optional<HTML::PreparedNavigationDescriptor>);
    void toggle_media_play_state();
    void toggle_media_mute_state();
    void toggle_media_loop_state();
    void toggle_media_statistics_state();
    void toggle_media_fullscreen_state();
    void toggle_media_picture_in_picture_state();
    void toggle_media_controls_state();
    void set_media_playback_rate(double);
    void set_picture_in_picture_window_controls_in_use(bool);

    Optional<Utf16String> const& user_style() const { return m_user_style_sheet_source; }
    void set_user_style(Utf16String source);
    void invalidate_user_style();
    void invalidate_style_for_preference_change();

    // Whether force-dark applies to the local roots of a page that embeds out-of-process iframes of a tab, which takes it
    // from the UI process rather than from a local traversable of its own.
    bool force_dark_for_local_roots() const { return m_force_dark_for_local_roots; }
    void set_force_dark_for_local_roots(bool);

    bool content_blocking_enabled_for_url(Optional<URL::URL> const&) const;
    void set_content_blocking_policy(bool enabled, ReadonlySpan<String> disabled_sites);

    bool pdf_viewer_supported() const { return m_pdf_viewer_supported; }

    void clear_selection();

    struct FindInPageQuery {
        Utf16String string {};
        CaseSensitivity case_sensitivity { CaseSensitivity::CaseInsensitive };
        bool highlight_all_matches { false };
        bool dim_page { false };
    };
    struct FindInPageResult {
        size_t current_match_index { 0 };
        Optional<size_t> total_match_count {};
    };
    FindInPageResult find_in_page(FindInPageQuery const&);
    FindInPageResult find_in_page_next_match();
    FindInPageResult find_in_page_previous_match();
    void find_in_page_end();
    void clear_find_in_page_active_match();
    bool has_find_in_page_highlighted_matches() const;
    bool is_dimmed_for_find_in_page(DOM::Document const&) const;
    void stop_dimming_for_find_in_page();
    float find_in_page_dim_opacity(DOM::Document const&) const;
    bool is_fading_find_in_page_dim(DOM::Document const&) const;
    float find_in_page_current_match_scale(DOM::Document const&) const;

    bool listen_for_dom_mutations() const { return m_listen_for_dom_mutations; }
    void set_listen_for_dom_mutations(bool);

    // True once an assistive technology has asked for the accessibility tree. Gates whether focus changes and DOM
    // changes reach the UI, so that only assistive-technology users pay for the focus reports and whole-tree rebuilds.
    bool accessibility_interested() const { return m_accessibility_interested; }
    void set_accessibility_interested(bool);

    // Tells the page's documents whether something but their observers hears of their mutations, see
    // DOM::Document::has_mutation_listener().
    void update_documents_with_mutation_listeners();

    void enqueue_fullscreen_enter(GC::Ref<DOM::Element>, GC::Ref<DOM::Document>, DOM::RequestFullscreenError, GC::Ptr<WebIDL::Promise>, Fullscreen::RequestType);
    void enqueue_fullscreen_exit(GC::Ref<DOM::Document> doc, bool resize, GC::Ptr<WebIDL::Promise>, Optional<HTML::CrossProcessId> requesting_navigable_id = {});
    void process_pending_fullscreen_operations();
    void container_fullscreen_complete(HTML::CrossProcessId hosted_root_id);
    void container_unfullscreen_complete(HTML::CrossProcessId hosted_root_id);

    void set_viewport_is_fullscreen(ViewportIsFullscreen);
    void did_deny_fullscreen_window();

private:
    explicit Page(GC::Ref<PageClient>);
    virtual void visit_edges(Visitor&) override;
    virtual void finalize() override;

    void update_focused_navigable(GC::Ptr<HTML::Navigable>);

    GC::Ptr<HTML::HTMLMediaElement> media_context_menu_element();

    template<typename Callback>
    void for_each_canvas_element(Callback&& callback);

    Vector<GC::Root<DOM::Document>> documents_to_search() const;
    void discard_provisional_navigable_of(HTML::RemoteNavigable&);

    enum class SearchDirection {
        Forward,
        Backward,
    };
    FindInPageResult perform_find_in_page_query(FindInPageQuery const&, Optional<SearchDirection> = {});
    void update_find_in_page_active_match(Vector<GC::Root<DOM::Range>> const& matches);
    void update_find_in_page_highlighted_matches(Vector<GC::Root<DOM::Range>> const& matches, bool highlight_all_matches);
    void clear_find_in_page_highlighted_matches();
    void set_find_in_page_dimmed_document(GC::Ptr<DOM::Document>);
    void bounce_find_in_page_current_match(bool current_match_moved);
    void start_find_in_page_current_match_bounce();
    void fade_find_in_page_dim(DOM::Document&, float start_opacity);
    void clear_find_in_page_highlighted_matches_once_dim_has_faded();
    GC::Ptr<DOM::Range> find_in_page_active_match();
    void set_find_in_page_active_match(GC::Ptr<DOM::Range>);

    void on_pending_dialog_closed();
    void close_pending_dialog_of_discarded_page();
    void finish_discarding();

    GC::Ref<PageClient> m_client;

    GC::Weak<HTML::Navigable> m_focused_navigable;

    struct MousePointer {
        EventHandler& event_handler;
        CSSPixelPoint position;
        CSSPixelPoint screen_position;
    };
    MousePointer mouse_pointer(HTML::LocalNavigable& root, DevicePixelPoint position, DevicePixelPoint screen_position);

    // Mouse events are hit-tested independently, so a release can target an ancestor document after a press began in
    // a child navigable. Retain the interaction owner separately from focus to clear its non-DOM input state.
    GC::Weak<HTML::LocalNavigable> m_mouse_event_tracking_navigable;
    CSSPixelPoint m_locked_pointer_movement;
    bool m_is_handling_background_tab_click { false };
    // The navigable whose event handler reported the hovered link or tooltip the client shows, while it shows one. Only
    // that handler ends the hover when its document is replaced; another navigable's replacement (an iframe the pointer
    // once passed through, e.g.) leaves the report standing.
    GC::Weak<HTML::LocalNavigable> m_hover_reporting_navigable;

    // The navigable whose middle button scroll is running. It hears of every mouse event, wherever the pointer is.
    GC::Weak<HTML::LocalNavigable> m_middle_button_scrolling_navigable;
    u64 m_middle_button_scroll_input_event_id { 0 };
    bool m_press_ends_a_middle_button_scroll { false };

    GC::Ptr<HTML::Navigable> m_top_level_traversable;
    OwnPtr<Compositor::CompositorContextHandle> m_retired_page_compositor_context;
    Vector<GC::Ref<HTML::Navigable>> m_navigables_being_destroyed;
    bool m_has_been_discarded { false };
    size_t m_local_roots_left_to_discard { 0 };

    HTML::VisibilityState m_system_visibility_state { HTML::VisibilityState::Hidden };

    GC::Ref<HTML::HistoryExecutor> m_history_executor;
    GC::Ref<PictureInPicture::PictureInPictureController> m_picture_in_picture_controller;

    HashMap<Compositing::ScreenshotRequestId, Function<void(Page&)>> m_screenshots_held_until_finished;

    struct ScreenshotTask {
        Compositing::ScreenshotRequestId request_id;
        Optional<UniqueNodeID> node_id;
        ScreenshotOrigin origin { ScreenshotOrigin::Document };
    };
    Queue<ScreenshotTask> m_screenshot_tasks;

    bool m_is_scripting_enabled { true };
    bool m_top_level_traversable_is_closable_by_script { true };
    bool m_is_never_rendered { false };
    WebExtensions::ExtensionViewType m_extension_view_type { WebExtensions::ExtensionViewType::None };
    Optional<u64> m_extension_tab_id;
    Optional<u64> m_extension_window_id;
    bool m_should_block_pop_ups { true };
    bool m_enable_autoscroll { true };
    bool m_enable_primary_paste { true };
    bool m_offers_to_trust_self_signed_certificates { false };
    bool m_offers_to_trust_invalid_certificates { false };
    u64 m_wheel_event_listener_state_generation { 0 };
    u64 m_keyboard_scroll_state_generation { 0 };
    bool m_keyboard_scroll_state_is_current { false };
    bool m_keyboard_scroll_state_is_scrollable { false };
    bool m_keyboard_scroll_focus_is_editable { false };
    Vector<GC::Weak<DOM::EventTarget>> m_keyboard_scroll_event_path;
    GC::Weak<DOM::Node> m_keyboard_scroll_dom_target;
    bool m_needs_beforeunload_check { true };
    bool m_had_user_edits { false };

    // https://w3c.github.io/webdriver/#dfn-webdriver-active-flag
    // The webdriver-active flag is set to true when the user agent is under remote control. It is initially false.
    bool m_is_webdriver_active { false };

    bool m_is_in_tooltip_area { false };

    NonnullRefPtr<PageCursor> m_cursor { PageCursor::create() };
    NonnullRefPtr<PageHoverLink> m_hover_link { PageHoverLink::create() };

    DevicePixelPoint m_window_position {};
    DevicePixelSize m_window_size {};
    GC::Ptr<GC::Function<void(DevicePixelRect, u64)>> m_window_rect_observer;

    PendingDialog m_pending_dialog { PendingDialog::None };
    Optional<Utf16String> m_pending_dialog_text;
    Optional<Empty> m_pending_alert_response;
    Optional<bool> m_pending_before_unload_response;
    Optional<bool> m_pending_confirm_response;
    Optional<Optional<Utf16String>> m_pending_prompt_response;
    GC::Ptr<GC::Function<void()>> m_on_pending_dialog_closed;

    // The checks if unloading is canceled that are still running. They wait on tasks and dialogs that may never come
    // back, so this page keeps them alive until they finish, if need be by timing out.
    HashTable<GC::Ref<HTML::CheckUnloadingCanceledState>> m_unloading_canceled_checks;

    PendingNonBlockingDialog m_pending_non_blocking_dialog { PendingNonBlockingDialog::None };
    GC::Weak<HTML::HTMLElement> m_pending_non_blocking_dialog_target;
    Vector<HTML::SelectItem> m_select_dropdown_items;
    DevicePixelRect m_last_select_dropdown_rect;
    u64 m_select_dropdown_request_id { 0 };
    Optional<Utf16String> m_value_before_color_picker;
    Utf16String m_pending_date_picker_input_type;

    HashMap<u64, ClipboardRequest> m_pending_clipboard_requests;
    u64 m_next_clipboard_request_id { 0 };

    bool m_spell_checking_available { false };
    HashMap<u64, SpellCheckRequest> m_pending_spell_check_requests;
    u64 m_next_spell_check_request_id { 0 };
    Vector<GC::Ref<GC::Function<void()>>> m_spell_checking_settled_callbacks;

    Optional<String> m_translation_source_language;
    Optional<String> m_translation_target_language;
    u64 m_next_translation_unit_id { 1 };
    HashMap<u64, GC::Weak<DOM::Document>> m_translation_units_in_flight;
    Vector<GC::Ref<GC::Function<void()>>> m_translation_settled_callbacks;

    bool m_writing_suggestions_available { false };
    HashMap<u64, WritingSuggestionRequest> m_pending_writing_suggestion_requests;
    u64 m_next_writing_suggestion_request_id { 0 };
    Vector<GC::Ref<GC::Function<void()>>> m_writing_suggestions_settled_callbacks;
    Vector<GC::Ref<GC::Function<void()>>> m_writing_suggestion_requested_callbacks;
    HashMap<u64, TextReplacementRequest> m_pending_text_replacement_requests;
    u64 m_next_text_replacement_request_id { 0 };
    Vector<GC::Ref<GC::Function<void()>>> m_text_replacements_settled_callbacks;
    struct TextReplacementShift {
        GC::Weak<DOM::Text const> text;
        size_t old_end { 0 };
        i64 delta { 0 };
        u64 serial { 0 };
    };
    Vector<TextReplacementShift> m_text_replacement_shifts;
    u64 m_text_replacement_serial { 0 };

    struct PendingGeolocationRequest {
        GeolocationPositionCallback callback;
        GeolocationRequestType type;
        HTML::CrossProcessId requesting_document_id;
    };
    HashMap<u64, PendingGeolocationRequest> m_pending_geolocation_requests;
    u64 m_next_geolocation_request_id { 0 };
    Optional<u64> m_active_geolocation_request_id;

    HashMap<u64, PermissionPromptCallback> m_pending_permission_requests;
    u64 m_next_permission_request_id { 0 };

    HashMap<u64, GC::Ref<NotificationsAPI::Notification>> m_notifications_list;
    u64 m_next_notification_id { 0 };

    HashMap<u64, MakeCredentialCallback> m_pending_make_credential_requests;
    HashMap<u64, GetAssertionCallback> m_pending_get_assertion_requests;
    HashMap<u64, HTML::CrossProcessId> m_documents_of_web_authentication_requests;
    u64 m_next_web_authentication_request_id { 0 };

    // AD-HOC: Denied until the UI process sends the browser-wide setting, so a request cannot observe the test
    //         position in the short window before that arrives.
    Geolocation::EmulatedPositionData m_emulated_position_data { Geolocation::GeolocationPositionErrorCode::PermissionDenied };
    HashMap<u64, GC::Ref<GC::Function<void()>>> m_emulated_position_data_observers;
    u64 m_next_emulated_position_data_observer_id { 0 };

    Vector<UniqueNodeID> m_media_elements;
    NonnullOwnPtr<MediaSession::ActiveMediaSessionTracker> m_active_media_session_tracker;
    Vector<UniqueNodeID> m_canvas_elements;
    Vector<GC::Ref<HTML::OffscreenCanvas>> m_offscreen_canvases_pending_placeholder_commit;
    Optional<UniqueNodeID> m_media_context_menu_element_id;
    Optional<UniqueNodeID> m_image_context_menu_element_id;

    Optional<ContextMenuRequest> m_context_menu_request;
    InputTraceRecorder m_input_trace;
    Optional<ContextMenuMisspelling> m_context_menu_misspelling;
    HashTable<Utf16String> m_accepted_spelling_words;
    GC::Ptr<GC::Function<void(String)>> m_on_spelling_menu_action_for_testing;
    size_t m_active_screen_wake_lock_count { 0 };

    Optional<Utf16String> m_user_style_sheet_source;

    bool m_content_blocking_enabled { true };
    HashTable<String> m_content_blocking_disabled_sites;

    // https://html.spec.whatwg.org/multipage/system-state.html#pdf-viewer-supported
    // Each user agent has a PDF viewer supported boolean, whose value is implementation-defined (and might vary
    // according to user preferences).
    // NOTE: This value also impacts the navigation processing model.
    bool m_pdf_viewer_supported { true };

    size_t m_find_in_page_match_index { 0 };
    Optional<FindInPageQuery> m_last_find_in_page_query;
    URL::URL m_last_find_in_page_url;
    GC::Weak<DOM::Document> m_find_in_page_active_match_document;
    Vector<GC::Weak<DOM::Document>> m_find_in_page_highlighted_documents;
    GC::Weak<DOM::Document> m_find_in_page_dimmed_document;
    Optional<MonotonicTime> m_find_in_page_current_match_bounce_request_time;
    Optional<MonotonicTime> m_find_in_page_current_match_bounce_start_time;
    RefPtr<Core::Timer> m_find_in_page_current_match_bounce_timer;
    RefPtr<Core::Timer> m_find_in_page_current_match_deferred_bounce_timer;
    GC::Weak<DOM::Document> m_find_in_page_dim_fade_document;
    Optional<MonotonicTime> m_find_in_page_dim_fade_start_time;
    float m_find_in_page_dim_fade_start_opacity { 0 };
    RefPtr<Core::Timer> m_find_in_page_dim_fade_timer;
    bool m_find_in_page_clears_highlighted_matches_after_dim_fade { false };

    bool m_listen_for_dom_mutations { false };
    bool m_accessibility_interested { false };
    Optional<CSS::PreferredColorScheme> m_preferred_color_scheme_override_for_testing;
    bool m_force_dark_for_local_roots { false };

    // The chain of containers above a document leaves this process at a hosted root, and the process holding the
    // container above runs the steps for the rest of it.
    enum class ContainerChain : u8 {
        NotStarted,
        InAnotherProcess,
        Complete,
    };

    struct PendingFullscreenEnter {
        GC::Ref<DOM::Element> element;
        GC::Ref<DOM::Document> pending_doc;
        DOM::RequestFullscreenError error;
        GC::Ptr<WebIDL::Promise> promise;
        Fullscreen::RequestType request_type;
        ContainerChain container_chain { ContainerChain::NotStarted };
        Optional<HTML::CrossProcessId> hosted_root_id {};
    };

    struct PendingFullscreenExit {
        GC::Ref<DOM::Document> doc;
        bool resize;
        GC::Ptr<WebIDL::Promise> promise;
        Optional<HTML::CrossProcessId> requesting_navigable_id;
        ContainerChain container_chain { ContainerChain::NotStarted };
        Optional<HTML::CrossProcessId> hosted_root_id {};
    };

    using PendingFullscreenOperation = Variant<PendingFullscreenEnter, PendingFullscreenExit>;

    Queue<PendingFullscreenOperation> m_pending_fullscreen_operations;
    ViewportIsFullscreen m_viewport_is_fullscreen { ViewportIsFullscreen::No };
    bool m_fullscreen_ipc_sent_to_ui { false };
    bool m_processing_fullscreen_operations { false };

    bool m_compositor_lost { false };
    Vector<Function<void()>> m_waiting_for_compositor_reconnection;
};

class WEB_API PageClient : public GC::Cell {
    GC_CELL(PageClient, GC::Cell);

public:
    virtual PageId id() const = 0;
    virtual Page& page() = 0;
    virtual Page const& page() const = 0;
    virtual bool is_connection_open() const = 0;
    virtual bool has_focus() const { return true; }
    virtual void set_has_focus([[maybe_unused]] bool has_focus) { }
    virtual bool has_active_devtools_client() const { return false; }

    // The output of the DevTools consoles of the page's documents, see HTML/Scripting/DevToolsConsole.h.
    virtual void buffer_console_output(WebView::ConsoleOutput const&) { }
    virtual bool devtools_takes_console_messages() const { return false; }
    virtual bool devtools_takes_console_errors() const { return false; }
    virtual void did_output_js_console_message(WebView::ConsoleOutput const&) { }
    virtual void did_execute_js_console_input(WebView::DebuggerValue const&) { }

    virtual void request_navigation_start(HTML::LocalNavigable&, NavigationTarget, URL::URL const& url, Utf16String navigation_id, Optional<HTML::NavigationStartRequest>);
    virtual void request_navigation_of_navigable(HTML::Navigable&, HTML::Navigable&, DOM::Document const&, HTML::PreparedNavigationDescriptor) { VERIFY_NOT_REACHED(); }
    virtual void request_post_message_to_remote_navigable(HTML::RemoteNavigable&, HTML::PostedMessageDescriptor) { VERIFY_NOT_REACHED(); }
    virtual void request_close_of_remote_traversable(HTML::RemoteNavigable&, HTML::LocalNavigable const&, HTML::NavigationSourceSnapshot) { VERIFY_NOT_REACHED(); }
    virtual void request_focusing_steps_for_remote_navigable(HTML::RemoteNavigable&, HTML::FocusTrigger) { VERIFY_NOT_REACHED(); }
    virtual void request_sequential_focus_navigation_in_remote_navigable(HTML::RemoteNavigable&, bool) { VERIFY_NOT_REACHED(); }
    virtual void request_sequential_focus_navigation_in_remote_parent(HTML::LocalNavigable&, bool) { VERIFY_NOT_REACHED(); }
    virtual void request_window_focus_of_remote_navigable(HTML::RemoteNavigable&) { VERIFY_NOT_REACHED(); }
    virtual void request_set_opener_of_remote_navigable(HTML::RemoteNavigable&, HTML::Navigable const&) { VERIFY_NOT_REACHED(); }
    virtual void changing_navigable_history_job_reached_population(HTML::CrossProcessId operation_id, HTML::CrossProcessId navigable_id, HTML::NavigationSourceSnapshot);
    virtual void navigation_population_failed(HTML::CrossProcessId, Utf16String const&, HTML::ResponseBodyAdopted) { }
    virtual void navigation_stopped([[maybe_unused]] HTML::CrossProcessId navigable_id, [[maybe_unused]] Utf16String const& navigation_id) { }
    virtual void page_did_create_child_frame(HTML::CrossProcessId, DOM::Document const&, HTML::CrossProcessId, HTML::HostedNavigableState const&, HTML::PendingSessionHistoryEntryDescriptor const&, URL::Origin const&, HTML::EnvironmentId const&, HTML::CrossProcessId, HTML::CrossProcessId) { }
    virtual void page_did_change_hosted_navigable_state([[maybe_unused]] HTML::CrossProcessId navigable_id, [[maybe_unused]] HTML::HostedNavigableState const& state) { }
    virtual void page_did_set_opener_browsing_context([[maybe_unused]] HTML::CrossProcessId navigable_id, [[maybe_unused]] Optional<HTML::CrossProcessId> opener_navigable_id) { }
    virtual void page_did_completely_finish_loading([[maybe_unused]] HTML::CrossProcessId navigable_id, DOM::Document const&) { }
    virtual void page_did_dispatch_dom_content_loaded([[maybe_unused]] HTML::CrossProcessId navigable_id, DOM::Document const&) { }
    virtual void page_did_change_navigable_container_state([[maybe_unused]] HTML::CrossProcessId navigable_id, [[maybe_unused]] HTML::ReplicatedContainerState const& state) { }
    virtual void page_did_update_child_frame_viewport(HTML::CrossProcessId, [[maybe_unused]] DevicePixelRect viewport_rect, [[maybe_unused]] DevicePixelRect viewport_intersection) { }
    virtual void page_did_update_frame_stats_displayed(HTML::CrossProcessId, bool) { }
    virtual void page_did_destroy_child_frame(HTML::CrossProcessId) { }
    virtual String dump_site_isolation_process_tree_for_testing() { return {}; }
    virtual void crash_remote_frame_processes_for_testing() { }
    virtual void close_tab_for_testing() { }
    virtual void page_did_spoof_document_origin_for_testing(HTML::EnvironmentSettingsObject const&, URL::Origin const&) { }
    virtual void stop_loading_through_ui_process_for_testing() { }
    virtual void reload_through_ui_process_for_testing([[maybe_unused]] bool bypass_cache) { }
    virtual void traverse_history_by_delta_through_ui_process_for_testing(i32) { }
    virtual void send_bad_ipc_message_for_testing([[maybe_unused]] StringView kind, [[maybe_unused]] URL::URL const& active_document_url) { }
    virtual Gfx::Palette palette() const = 0;
    virtual DevicePixelRect screen_rect() const = 0;
    // The part of the screen that windows may occupy: the screen less the areas the system keeps for itself, such as
    // a menu bar or a dock. A client that doesn't know it reports the whole screen.
    virtual DevicePixelRect available_screen_rect() const { return screen_rect(); }
    virtual double zoom_level() const = 0;
    virtual double device_pixel_ratio() const = 0;
    virtual double device_pixels_per_css_pixel() const = 0;
    virtual double maximum_frames_per_second() const { return 60.0; }
    // Answers whether the dedicated worker of this client will hear of a display tick, or of a refusal to wait for one.
    virtual bool wait_for_display_tick() { return false; }
    virtual CSS::PreferredColorScheme preferred_color_scheme() const = 0;
    // Whether the screen the page is shown on can show colors brighter than SDR white.
    virtual bool screen_shows_high_dynamic_range() const { return false; }
    virtual CSS::PreferredContrast preferred_contrast() const = 0;
    virtual CSS::PreferredMotion preferred_motion() const = 0;
    virtual size_t screen_count() const = 0;
    virtual Queue<QueuedInputEvent>& input_event_queue() = 0;
    virtual void did_handle_input_event([[maybe_unused]] Web::PageId page_id, [[maybe_unused]] InputEvent const&) { }
    virtual void report_finished_handling_input_event(Web::PageId page_id, u64 event_id, EventResult event_was_handled) = 0;
    virtual void forward_hover_to_remote_navigable(HTML::CrossProcessId, Optional<CSSPixelPoint>, CSSPixelPoint, u32, u32) { }
    // The event lands on content another process hosts, which handles it and finishes it.
    virtual void forward_mouse_event_to_remote_navigable([[maybe_unused]] Web::PageId page_id, [[maybe_unused]] HTML::CrossProcessId navigable_id, [[maybe_unused]] Web::MouseEvent) { }
    virtual void forward_pinch_event_to_remote_navigable([[maybe_unused]] Web::PageId page_id, [[maybe_unused]] HTML::CrossProcessId navigable_id, [[maybe_unused]] Web::PinchEvent) { }
    virtual Web::CompositorContextId allocate_compositor_context_id(Web::PagePresentationRegistration page_presentation_registration)
    {
        if (page_presentation_registration == Web::PagePresentationRegistration::Yes)
            return Web::compositor_context_id_for_page(id());
        VERIFY_NOT_REACHED();
    }
    virtual HTML::CrossProcessId allocate_cross_process_id()
    {
        VERIFY_NOT_REACHED();
    }
    virtual HTML::CrossProcessId allocate_navigable_id() { return allocate_cross_process_id(); }
    virtual void request_frame() = 0;
    // A frame request on behalf of one document, for a client whose page shows many documents.
    virtual void request_frame_for(DOM::Document const&) { request_frame(); }
    virtual double rendering_frame_interval_in_milliseconds() const { return 1000.0 / 60.0; }
    virtual void rendering_opportunity([[maybe_unused]] i64 frame_time_nanoseconds, [[maybe_unused]] double frame_interval_milliseconds, [[maybe_unused]] double display_interval_milliseconds, [[maybe_unused]] Compositing::RenderingOpportunityFrameTime frame_time_kind) { }
    virtual void will_begin_rendering_update() { }
    virtual bool has_rendering_opportunity() const { return true; }
    virtual void did_finish_rendering_update() { }
    virtual void set_manual_rendering_opportunities([[maybe_unused]] bool enabled) { }
    virtual void inject_rendering_opportunity([[maybe_unused]] double frame_time, [[maybe_unused]] Optional<double> cadence, [[maybe_unused]] bool is_display_tick) { }
    virtual void page_did_change_title(Utf16String const&) { }
    virtual void page_did_update_editing_history_state(bool, bool) { }
    virtual void page_did_set_text_fragment_indication_visibility(bool) { }
    virtual void page_did_request_certificate_warning(URL::URL const&, HTML::CrossProcessId) { }
    virtual void page_did_request_resize_window(Gfx::IntSize, u64) { }
    virtual void page_did_request_reposition_window(Gfx::IntPoint, u64) { }
    virtual void page_did_request_restore_window() { }
    virtual void page_did_request_maximize_window(u64) { }
    virtual void page_did_request_minimize_window() { }
    virtual void page_did_request_fullscreen_window() { }
    virtual void page_did_request_exit_fullscreen() { }
    virtual void page_did_exit_picture_in_picture() { }
    virtual void page_did_change_picture_in_picture_video_size(Gfx::IntSize) { }
    virtual void page_did_stop_middle_button_scroll(u64) { }
    virtual void page_did_request_pointer_lock([[maybe_unused]] HTML::CrossProcessId document_id, [[maybe_unused]] bool has_transient_activation) { }
    virtual void page_did_release_pointer_lock([[maybe_unused]] bool released_by_document) { }
    virtual void page_did_change_picture_in_picture_player_controls_visibility(bool) { }
    virtual void page_did_change_active_document_in_top_level_browsing_context(Web::DOM::Document&) { }
    virtual void page_did_change_active_document_in_child_navigable(Web::DOM::Document&) { }
    virtual void page_did_finish_loading(HTML::CrossProcessId, HTML::CrossProcessId) { }
    virtual void page_did_request_hyperlink_download(HTML::SerializedEnvironmentSettingsObject const&, URL::URL const&, Optional<ByteString> const&, ReferrerPolicy::ReferrerPolicy) { }
    // The node an assistive technology should treat as focused: the focused element, or the document element once
    // nothing in the document is focused.
    virtual void page_did_change_accessibility_focus(Web::UniqueNodeID) { }
    virtual void page_did_request_context_menu([[maybe_unused]] HTML::CrossProcessId local_root_id, [[maybe_unused]] HTML::CrossProcessId navigable_id, CSSPixelPoint, ContextMenuForInputEventsTarget, [[maybe_unused]] Optional<Utf16String> misspelled_word, [[maybe_unused]] GC::Ptr<DOM::Range> selected_text_range) { }
    virtual void page_did_request_link_context_menu([[maybe_unused]] HTML::CrossProcessId local_root_id, [[maybe_unused]] HTML::CrossProcessId navigable_id, CSSPixelPoint, HTML::PreparedNavigationDescriptor, [[maybe_unused]] ByteString const& target, [[maybe_unused]] unsigned modifiers, [[maybe_unused]] GC::Ptr<DOM::Range> selected_text_range) { }
    virtual void page_did_request_image_context_menu([[maybe_unused]] HTML::CrossProcessId local_root_id, [[maybe_unused]] HTML::CrossProcessId navigable_id, CSSPixelPoint, HTML::PreparedNavigationDescriptor, [[maybe_unused]] ByteString const& target, [[maybe_unused]] unsigned modifiers, [[maybe_unused]] bool image_can_be_copied, [[maybe_unused]] Optional<HTML::PreparedNavigationDescriptor> link_navigation, [[maybe_unused]] Optional<String> image_mime_type) { }
    virtual void page_did_request_media_context_menu([[maybe_unused]] HTML::CrossProcessId local_root_id, [[maybe_unused]] HTML::CrossProcessId navigable_id, CSSPixelPoint, [[maybe_unused]] ByteString const& target, [[maybe_unused]] unsigned modifiers, Page::MediaContextMenu const&, Optional<HTML::PreparedNavigationDescriptor>) { }
    virtual void page_did_click_link(HTML::PreparedNavigationDescriptor, [[maybe_unused]] ByteString const& target, [[maybe_unused]] unsigned modifiers) { }
    virtual void page_did_middle_click_link(HTML::PreparedNavigationDescriptor, [[maybe_unused]] ByteString const& target, [[maybe_unused]] unsigned modifiers) { }
    virtual void page_did_enter_tooltip_area(ByteString const&) { }
    virtual void page_did_leave_tooltip_area() { }
    virtual void page_did_change_favicon(HTML::CrossProcessId, Optional<URL::URL> const&, Optional<Gfx::Bitmap const&>, HTML::FaviconChangeCause) { }
    virtual void page_did_change_media_session_state(Optional<MediaSession::MediaSessionState> const&) { }
    virtual void page_did_request_alert(Utf16String const&) { }
    virtual void page_did_request_before_unload(String const&) { }
    virtual void page_did_request_confirm(Utf16String const&) { }
    virtual void page_did_request_prompt(Utf16String const&, Utf16String const&) { }
    virtual void page_did_request_set_prompt_text(Utf16String const&) { }
    virtual void page_did_request_accept_dialog() { }
    virtual void page_did_request_dismiss_dialog() { }
    virtual Optional<Core::SharedVersion> page_did_request_document_cookie_version([[maybe_unused]] Core::SharedVersionIndex document_index) { return {}; }
    virtual void page_did_receive_document_cookie_version_buffer([[maybe_unused]] Core::AnonymousBuffer document_cookie_version_buffer) { }
    virtual void page_did_request_document_cookie_version_index(HTML::EnvironmentSettingsObject const&, [[maybe_unused]] UniqueNodeID document_id, [[maybe_unused]] String const& domain) { }
    virtual void page_did_receive_document_cookie_version_index([[maybe_unused]] UniqueNodeID document_id, [[maybe_unused]] Core::SharedVersionIndex document_index) { }
    virtual Vector<HTTP::Cookie::Cookie> page_did_request_all_cookies_webdriver(URL::URL const&, Optional<HTTP::Cookie::PartitionContext> const& = {}) { return {}; }
    // NB: The environment is that of the script asking. Only WebDriver, which uses HTTP cookie sources, asks without one.
    virtual Vector<HTTP::Cookie::Cookie> page_did_request_all_cookies_cookiestore(HTML::EnvironmentId const&, URL::URL const&) { return {}; }
    virtual Optional<HTTP::Cookie::Cookie> page_did_request_named_cookie(URL::URL const&, String const&) { return {}; }
    virtual HTTP::Cookie::VersionedCookie page_did_request_cookie(Optional<HTML::EnvironmentId> const&, URL::URL const&, HTTP::Cookie::Source) { return {}; }
    virtual void page_did_set_cookie(Optional<HTML::EnvironmentId> const&, URL::URL const&, HTTP::Cookie::ParsedCookie const&, HTTP::Cookie::Source) { }
    virtual void page_did_update_cookie(HTTP::Cookie::Cookie const&) { }
    virtual void page_did_expire_cookies_with_time_offset(AK::Duration) { }
    virtual void page_did_delete_all_cookies(URL::URL const&, GC::Ref<WebIDL::Promise>) { }
    virtual void page_did_lose_request_server_connection([[maybe_unused]] Optional<Utf16String> const& top_level_site) { }
    virtual void page_did_simulate_worker_request_server_connection_loss() { }
    virtual void page_did_request_service_worker_termination_for_testing([[maybe_unused]] ServiceWorker::ServiceWorkerId service_worker_id, [[maybe_unused]] bool kill_process) { }
    virtual void page_did_request_reload_of_stored_service_worker_registrations_for_testing() { }
    virtual void page_did_store_hsts_policy_for_testing(String const&, HTTP::HSTS::ParsedHSTSPolicy const&) { }
    virtual void page_did_request_clear_storage_for_testing(StorageAPI::StorageEndpointType, HTML::EnvironmentSettingsObject const&) { }
    virtual ByteString page_did_request_media_device_salt([[maybe_unused]] Web::HTML::EnvironmentId const& environment_id) { return {}; }
    virtual u64 page_did_request_storage_usage([[maybe_unused]] Web::HTML::EnvironmentId const& environment_id) { return {}; }

    virtual FileSystem::Response page_did_request_file_system_operation(HTML::EnvironmentSettingsObject const&, FileSystem::Request const&) { return FileSystem::Response::failure(FileSystem::Error::Failed); }

    virtual URL::BlobURLEntry::Token page_did_add_blob_url_entry(HTML::EnvironmentSettingsObject const&, [[maybe_unused]] Utf16String const& url, [[maybe_unused]] FileAPI::SerializedBlobURLEntry const& entry) { return 0; }
    virtual void page_did_remove_blob_url_entries(HTML::EnvironmentSettingsObject const&, [[maybe_unused]] Vector<Utf16String> const& urls) { }
    virtual void page_did_retain_blob_url_token([[maybe_unused]] HTML::CrossProcessId navigable_id, [[maybe_unused]] URL::BlobURLEntry::Token token) { }
    virtual Optional<FileAPI::SerializedBlobURLEntry> page_did_request_blob_url_entry([[maybe_unused]] Utf16String const& url, [[maybe_unused]] Optional<URL::BlobURLEntry::Token> token) { return {}; }
    virtual void page_did_update_indexed_database([[maybe_unused]] String const& url, [[maybe_unused]] IndexedDB::TransactionChanges const&) { }
    virtual void page_did_update_resource_count(i32) { }
    struct NewWebViewResult {
        GC::Ptr<Page> page;
        String window_handle;
        Optional<HTML::SessionHistoryEntryDescriptor> initial_history_entry;
        Optional<Web::HTML::EnvironmentId> initial_environment_id;
        Optional<HTML::CrossProcessId> initial_document_id;
        Optional<u64> browsing_context_group_id;
        HTML::WindowType window_type { HTML::WindowType::NewAndUnrestricted };
    };
    virtual NewWebViewResult page_did_request_new_web_view(HTML::ActivateTab, HTML::WebViewHints, [[maybe_unused]] HTML::CrossProcessId current_navigable_id, [[maybe_unused]] Utf16String const& name, [[maybe_unused]] HTML::TokenizedFeature::NoOpener no_opener, [[maybe_unused]] Optional<URL::URL> current_document_base_url) { return {}; }
    virtual void page_did_close() { }
    virtual void page_did_update_session_history_entry_navigation_api_state([[maybe_unused]] HTML::CrossProcessId navigable_id, [[maybe_unused]] HTML::SessionHistoryEntryIdentity const& entry_identity, [[maybe_unused]] HTML::StorageSerializationRecord const& navigation_api_state) { }
    virtual void page_did_update_session_history_entry_scroll_restoration_mode([[maybe_unused]] HTML::CrossProcessId navigable_id, [[maybe_unused]] HTML::SessionHistoryEntryIdentity const& entry_identity, [[maybe_unused]] HTML::ScrollRestorationMode scroll_restoration_mode) { }
    virtual void page_did_update_session_history_entry_document_state_navigable_target_name([[maybe_unused]] HTML::CrossProcessId navigable_id, [[maybe_unused]] HTML::SessionHistoryEntryIdentity const& entry_identity, [[maybe_unused]] Utf16String const& navigable_target_name) { }
    virtual void page_did_request_set_system_focus([[maybe_unused]] bool has_system_focus) { }
    virtual void page_did_change_focused_navigable([[maybe_unused]] HTML::CrossProcessId navigable_id) { }
    virtual void page_did_request_key_event_for_testing([[maybe_unused]] Web::KeyEvent event) { }
    virtual void page_did_request_spelling_menu_action_for_testing([[maybe_unused]] SpellingMenuActionForTesting action, [[maybe_unused]] u32 guess_index) { }
    virtual void page_did_request_webdriver_mouse_event([[maybe_unused]] HTML::CrossProcessId local_root_id, [[maybe_unused]] Web::MouseEvent event, GC::Ref<GC::Function<void()>> on_handled) { on_handled->function()(); }
    virtual void page_did_request_pinch_event_for_testing([[maybe_unused]] HTML::CrossProcessId local_root_id, [[maybe_unused]] Web::PinchEvent const& event) { }
    virtual void page_did_request_set_system_visibility_state([[maybe_unused]] HTML::VisibilityState visibility_state) { }
    virtual String page_did_request_ui_process_session_history_for_testing() { return "{}"_string; }
    virtual bool page_did_request_has_populated_document_for_testing([[maybe_unused]] HTML::CrossProcessId navigable_id) { return false; }
    virtual Optional<Web::MediaSession::MediaSessionState> page_did_request_now_playing_state_for_testing();
    virtual void page_did_trigger_now_playing_action_for_testing(Web::Bindings::MediaSessionAction, Optional<double>, Optional<double>, Optional<bool>) { }
    virtual bool page_did_request_tab_is_playing_audio_for_testing() { return false; }
    virtual bool page_did_request_tab_is_heard_playing_audio_for_testing() { return false; }
    virtual bool page_did_request_tab_is_using_microphone_for_testing() { return false; }
    virtual bool page_did_request_tab_is_capturing_audio_for_testing() { return false; }
    virtual bool page_did_request_tab_is_capturing_video_for_testing() { return false; }
    virtual void page_did_report_audio_capture_for_testing([[maybe_unused]] Web::PageId labelled_page_id, [[maybe_unused]] bool capturing) { }
    virtual void page_did_retire_picture_in_picture_window_for_testing() { }
    virtual Vector<bool> page_did_request_tab_audibility_transitions_for_testing() { return {}; }
    virtual bool page_did_request_capture_session_history_snapshot_for_testing() { return false; }
    virtual bool page_did_request_restore_session_history_snapshot_for_testing() { return false; }
    virtual bool page_did_request_record_reported_session_history_for_testing() { return false; }
    virtual String page_did_request_reported_session_history_for_testing() { return "{}"_string; }
    virtual void page_did_request_history_operation([[maybe_unused]] HTML::CrossProcessId operation_id, [[maybe_unused]] HistoryOperationParameters parameters) { }
    virtual void page_did_revoke_history_operation([[maybe_unused]] HTML::CrossProcessId operation_id) { }
    virtual void page_did_request_child_navigable_unload([[maybe_unused]] HTML::CrossProcessId navigable_id) { }
    virtual void page_did_request_remote_document_abort([[maybe_unused]] HTML::CrossProcessId navigable_id) { }
    virtual void page_did_request_remote_document_unfullscreen([[maybe_unused]] HTML::CrossProcessId navigable_id) { }
    virtual void page_did_request_container_fullscreen([[maybe_unused]] HTML::CrossProcessId navigable_id, [[maybe_unused]] HTML::CrossProcessId requesting_navigable_id, [[maybe_unused]] Fullscreen::RequestType request_type) { }
    virtual void page_did_request_container_unfullscreen([[maybe_unused]] HTML::CrossProcessId navigable_id) { }
    virtual void page_did_complete_container_unfullscreen([[maybe_unused]] HTML::CrossProcessId requesting_navigable_id) { }
    virtual void page_did_request_fully_exit_fullscreen() { }
    virtual void page_did_request_unload_check(HTML::CrossProcessId, GC::Ref<GC::Function<void(HTML::CheckIfUnloadingIsCanceledResult)>>) { VERIFY_NOT_REACHED(); }
    virtual void page_did_change_needs_beforeunload_check([[maybe_unused]] bool needs_beforeunload_check) { }
    virtual void page_did_change_had_user_edits([[maybe_unused]] bool had_user_edits) { }
    virtual void page_did_consume_user_activation([[maybe_unused]] HTML::UserActivationConsumption consumption) { }
    virtual void page_did_notify_about_user_activation([[maybe_unused]] HTML::CrossProcessId document_id) { }

    virtual void request_file(FileRequest) = 0;
    // Asks the Hub process for the file of a WebExtension that the URL names. Gives no data if there is no such file,
    // or if this process may not load it.
    using ExtensionResourceCallback = Function<void(Optional<ByteBuffer>, Vector<HTTP::Header>)>;
    // NB: The navigable of the Window that asks lets the browser decide which files of an extension it may load.
    // NB: The URL that redirected the request, if one did, keeps the request to what that URL's origin may load too.
    // NB: A request that has the origin of its URL, unlike the Window that asks, may get more of the files, if the
    //     browser lets a wrapper world of that Window have that origin.
    virtual void request_extension_resource(URL::URL const&, StringView /* method */, Optional<HTML::CrossProcessId> /* client_document_id */, bool /* has_origin_of_url_unlike_client */, Optional<URL::URL> const& /* document_url */, Optional<URL::URL> const& /* url_that_redirected */, StringView /* web_request_type */, ExtensionResourceCallback on_complete) { on_complete({}, {}); }
    // Sends a request that a page of the WebExtension whose pages this process hosts, or the content scripts of the
    // extension with the UUID in a document, made through its API to the Hub, which answers it with
    // WebExtensions::deliver_response().
    virtual void page_did_send_extension_api_request([[maybe_unused]] HTML::CrossProcessId document_id, [[maybe_unused]] Optional<String> content_script_extension_uuid, [[maybe_unused]] u64 request_id, [[maybe_unused]] String namespace_name, [[maybe_unused]] String function_name, [[maybe_unused]] String arguments_json) { }
    // Answers an event of the WebExtension API that the Hub gave a document of this process, which it waits for.
    virtual void page_did_control_extension_response_filter([[maybe_unused]] HTML::CrossProcessId document_id, [[maybe_unused]] u64 filter_id, [[maybe_unused]] u8 command, [[maybe_unused]] u64 argument, [[maybe_unused]] ReadonlyBytes data) { }
    virtual void page_did_reply_to_extension_event([[maybe_unused]] HTML::CrossProcessId document_id, [[maybe_unused]] Optional<String> content_script_extension_uuid, [[maybe_unused]] u64 token, [[maybe_unused]] bool has_listeners, [[maybe_unused]] bool has_response, [[maybe_unused]] Optional<String> response_json, [[maybe_unused]] Optional<String> error) { }

    // https://html.spec.whatwg.org/multipage/input.html#show-the-picker,-if-applicable
    virtual void page_did_request_color_picker([[maybe_unused]] Color current_color) { }
    virtual void page_did_request_date_picker([[maybe_unused]] Utf16String input_type, [[maybe_unused]] Utf16String value, [[maybe_unused]] Utf16String minimum, [[maybe_unused]] Utf16String maximum) { }
    virtual void page_did_request_file_picker([[maybe_unused]] HTML::FileFilter const& accepted_file_types, Web::HTML::AllowMultipleFiles) { }
    virtual void page_did_show_validation_message(HTML::CrossProcessId, CSSPixelPoint, Utf16String) { }
    virtual void page_did_close_select_dropdown() { }
    virtual void page_did_request_select_dropdown([[maybe_unused]] u64 request_id, [[maybe_unused]] HTML::CrossProcessId local_root_id, [[maybe_unused]] Web::DevicePixelRect select_rect, [[maybe_unused]] Web::CSSPixels item_font_size, [[maybe_unused]] Vector<Web::HTML::SelectItem> items) { }
    virtual void page_did_request_geolocation_position([[maybe_unused]] u64 request_id, [[maybe_unused]] HTML::CrossProcessId requesting_document_id) { }
    virtual void page_did_cancel_geolocation_position_request([[maybe_unused]] u64 request_id) { }
    virtual void page_did_start_geolocation_position_watch([[maybe_unused]] u64 request_id, [[maybe_unused]] HTML::CrossProcessId requesting_document_id) { }
    virtual void page_did_stop_geolocation_position_watch([[maybe_unused]] u64 request_id) { }
    virtual void page_did_request_permission([[maybe_unused]] u64 request_id, [[maybe_unused]] HTML::CrossProcessId requesting_document_id, [[maybe_unused]] Utf16String const& name, [[maybe_unused]] bool names_device) { }
    virtual Optional<Web::Permissions::PermissionSnapshot> page_did_request_permission_snapshot([[maybe_unused]] URL::Origin const& top_level_origin) { return {}; }
    virtual Optional<Web::Permissions::PermissionSnapshot> page_did_set_permission_for_testing([[maybe_unused]] HTML::CrossProcessId document_id, [[maybe_unused]] String const& name, [[maybe_unused]] String const& state) { return {}; }
    virtual void page_did_set_next_permission_prompt_outcome_for_testing([[maybe_unused]] String const& name, [[maybe_unused]] String const& outcome, [[maybe_unused]] bool held) { }
    virtual void page_did_set_paste_confirmation_answer_for_testing([[maybe_unused]] String const& answer, [[maybe_unused]] u32 reads) { }
    virtual void page_did_set_system_microphone_authorization_for_testing([[maybe_unused]] String const& authorization, [[maybe_unused]] String const& answer, [[maybe_unused]] bool held) { }
    virtual void page_did_release_system_microphone_answer_for_testing() { }
    virtual String page_did_request_microphone_state_for_testing() { return "{}"_string; }
    virtual void page_did_set_system_camera_authorization_for_testing([[maybe_unused]] String const& authorization, [[maybe_unused]] String const& answer, [[maybe_unused]] bool held) { }
    virtual void page_did_release_system_camera_answer_for_testing() { }
    virtual String page_did_request_camera_state_for_testing() { return "{}"_string; }
    // Calls back with why the browser refused to open the popup, or with the empty string once its page has loaded.
    virtual void page_did_request_open_extension_popup_for_testing([[maybe_unused]] String const& extension_id, GC::Ref<GC::Function<void(String)>> on_answer) { on_answer->function()("Not supported"_string); }
    virtual String page_did_request_extension_popup_state_for_testing() { return "null"_string; }
    // Calls back with the state of the popup once it is no longer the one given.
    virtual void page_did_request_extension_popup_state_change_for_testing([[maybe_unused]] String const& state, GC::Ref<GC::Function<void(String)>> on_answer) { on_answer->function()("null"_string); }
    // Has the browser load a test extension as a new extension, unload an extension, wait for the background page of
    // one to load, or tell whether a page asked for a prompt to unload, and calls back with its answer.
    virtual void page_did_request_extension_change_for_testing([[maybe_unused]] String const& action, [[maybe_unused]] String const& argument, GC::Ref<GC::Function<void(String)>> on_answer) { on_answer->function()("Not supported"_string); }
    virtual void page_did_release_held_permission_prompt_for_testing([[maybe_unused]] u32 waiters) { }
    virtual Optional<Web::Permissions::PermissionSnapshot> page_did_advance_permission_clock_for_testing([[maybe_unused]] u64 milliseconds) { return {}; }
    virtual void page_did_request_show_notification([[maybe_unused]] u64 notification_id, [[maybe_unused]] HTML::CrossProcessId document_id, [[maybe_unused]] NotificationsAPI::NotificationData const&, [[maybe_unused]] RefPtr<Gfx::Bitmap const> icon) { }
    virtual void page_did_request_close_notification([[maybe_unused]] u64 notification_id) { }
    virtual void page_did_abandon_notification([[maybe_unused]] u64 notification_id) { }
    virtual void page_did_handle_notification_click([[maybe_unused]] u64 notification_id, [[maybe_unused]] bool into_focus) { }
    virtual String page_did_request_notifications_state_for_testing() { return "{}"_string; }
    virtual void page_did_request_click_notification_for_testing([[maybe_unused]] u64 notification_id) { }
    virtual void page_did_request_click_notification_by_id_for_testing([[maybe_unused]] u64 browser_notification_id) { }
    virtual void page_did_request_dismiss_notification_for_testing([[maybe_unused]] u64 notification_id) { }
    virtual void page_did_request_hold_next_notification_show_for_testing() { }
    virtual void page_did_request_fail_held_notification_show_for_testing() { }

    virtual void page_did_request_make_credential([[maybe_unused]] u64 request_id, [[maybe_unused]] HTML::CrossProcessId document_id, [[maybe_unused]] WebAuthentication::MakeCredentialRequest const&) { }
    virtual void page_did_request_get_assertion([[maybe_unused]] u64 request_id, [[maybe_unused]] HTML::CrossProcessId document_id, [[maybe_unused]] WebAuthentication::GetAssertionRequest const&) { }
    virtual void page_did_cancel_web_authentication_request([[maybe_unused]] u64 request_id) { }
    virtual void page_did_focus_web_authentication_field([[maybe_unused]] HTML::CrossProcessId document_id) { }
    virtual bool page_did_request_is_user_verifying_platform_authenticator_available() { return false; }
    virtual String page_did_request_virtual_authenticator_command_for_testing([[maybe_unused]] String const& command, [[maybe_unused]] String const& parameters) { return "{}"_string; }

    virtual void page_did_finish_test([[maybe_unused]] Utf16String const& text) { }
    virtual void page_did_set_test_timeout([[maybe_unused]] double milliseconds) { }
    virtual void page_did_receive_reference_test_metadata(JsonValue) { }

    virtual void page_did_set_browser_zoom([[maybe_unused]] double factor) { }
    virtual void page_did_set_device_pixel_ratio_for_testing([[maybe_unused]] double ratio) { }

    virtual void page_did_change_theme_color(Gfx::Color) { }
    virtual void page_did_change_background_color(Gfx::Color) { }

    virtual void page_did_insert_clipboard_item(Clipboard::SystemClipboardItem const&, [[maybe_unused]] StringView presentation_style, [[maybe_unused]] Optional<HTML::CrossProcessId> writing_document_id) { }
    virtual void page_did_request_clipboard_entries_for_paste([[maybe_unused]] u64 request_id) { }
    virtual void page_did_request_clipboard_entries([[maybe_unused]] u64 request_id, [[maybe_unused]] HTML::CrossProcessId reading_document_id) { }
    virtual void page_did_request_copy_selection_for_testing() { }
    virtual void page_did_request_cut_selection_for_testing() { }
    virtual void page_did_request_paste_from_clipboard_for_testing() { }
    virtual void page_did_set_disk_cache_enabled_for_navigations_for_testing(bool) { }
    virtual void page_did_set_site_compatibility_data_for_testing(JsonValue const&) { }
    virtual void page_did_request_spell_check([[maybe_unused]] u64 request_id, [[maybe_unused]] Utf16String const& text) { }
    virtual void page_did_request_translation([[maybe_unused]] TranslationUnit const&) { }
    virtual void page_did_request_page_translation_for_testing([[maybe_unused]] String const& target_language) { }
    virtual void page_did_request_writing_suggestion([[maybe_unused]] u64 request_id, [[maybe_unused]] Utf16String const& text, [[maybe_unused]] u32 caret_offset) { }
    virtual void page_did_request_text_replacement([[maybe_unused]] u64 request_id, [[maybe_unused]] Utf16String const& text) { }
    virtual void page_did_request_primary_paste() { }
    virtual void page_did_complete_paste_action() { }
    // The focused area changed, or the focused text control changed in a way that the platform input method must know.
    virtual void page_did_change_input_method_context() { }
    virtual void page_did_update_primary_selection(Utf16String const&) { }

    // The group that every audio context plays its sound for this page in.
    virtual Audio::PlaybackGroupId audio_context_playback_group();
    // Every media element gets a separate playback manager, which plays the element's sound for this page.
    virtual MediaClient::OwnedRemotePlaybackManager create_media_playback_manager(MediaClient::PlaybackMode = MediaClient::PlaybackMode::Default);
    // A media element adopted from another page's document plays its sound for this page from then on.
    virtual void rebind_media_playback_manager(MediaClient::RemotePlaybackManager const&);
    // Every microphone track captures through its own, for this page.
    // Every camera track captures through a stream of its source's, for this page.
    virtual NonnullRefPtr<Core::Promise<NonnullRefPtr<Camera::CaptureStream>>> create_camera_capture_stream(StringView device_id, Camera::StreamRequest, Function<void(Camera::Frame const&)>);
    virtual NonnullRefPtr<Core::Promise<NonnullRefPtr<Audio::RecordStream>>> create_audio_record_stream(StringView device_id, Function<void(ReadonlyBytes, Audio::SampleSpecification const&, MonotonicTime captured_at)>);
    virtual void page_did_change_screen_wake_lock_state(ScreenWakeLockState) { }

    virtual void page_did_start_using_gamepads() { }
    virtual void page_did_play_gamepad_effect([[maybe_unused]] Gamepad::GamepadHandle handle, Gamepad::GamepadEffect const&) { }
    virtual void page_did_request_stop_gamepad_effects([[maybe_unused]] Gamepad::GamepadHandle handle) { }

    virtual Optional<Gamepad::VirtualGamepad> create_virtual_gamepad() { return {}; }
    virtual void set_virtual_gamepad_button([[maybe_unused]] Gamepad::GamepadHandle handle, [[maybe_unused]] i32 button, [[maybe_unused]] bool down) { }
    virtual void set_virtual_gamepad_axis([[maybe_unused]] Gamepad::GamepadHandle handle, [[maybe_unused]] i32 axis, [[maybe_unused]] i16 value) { }
    virtual void disconnect_virtual_gamepad([[maybe_unused]] Gamepad::GamepadHandle handle) { }
    virtual Gamepad::ReceivedRumbleEffects virtual_gamepad_received_rumble_effects([[maybe_unused]] Gamepad::GamepadHandle handle) { return {}; }
    virtual void pump_gamepad_events() { }
    virtual void reset_gamepad_access_for_testing() { }

    virtual void page_did_block_resource([[maybe_unused]] URL::URL const& url, [[maybe_unused]] StringView kind) { }
    virtual void page_did_start_network_request([[maybe_unused]] u64 request_id, [[maybe_unused]] URL::URL const& url, [[maybe_unused]] ByteString const& method, [[maybe_unused]] Vector<HTTP::Header> const& request_headers, [[maybe_unused]] ReadonlyBytes request_body, [[maybe_unused]] Optional<String> initiator_type, [[maybe_unused]] String const& referrer_policy, [[maybe_unused]] bool is_navigation_request, [[maybe_unused]] Fetch::Infrastructure::Request::Priority priority) { }
    virtual void page_did_receive_network_response_headers([[maybe_unused]] u64 request_id, [[maybe_unused]] u32 status_code, [[maybe_unused]] Optional<String> reason_phrase, [[maybe_unused]] Vector<HTTP::Header> const& response_headers, [[maybe_unused]] Requests::CacheState cache_state) { }
    virtual void page_did_receive_network_response_body([[maybe_unused]] u64 request_id, [[maybe_unused]] ReadonlyBytes data) { }
    virtual void page_did_finish_network_request([[maybe_unused]] u64 request_id, [[maybe_unused]] u64 body_size, [[maybe_unused]] Requests::RequestTimingInfo const& timing_info, [[maybe_unused]] Optional<Requests::NetworkError> const& network_error) { }
    virtual void page_did_report_worker_exception([[maybe_unused]] Utf16String const& message, [[maybe_unused]] Utf16String const& filename, [[maybe_unused]] u32 lineno, [[maybe_unused]] u32 colno) { }
    // A fetch whose client another process hosts violated the policy at policy_index in that client's CSP list.
    virtual void page_did_report_violation_of_remote_client([[maybe_unused]] u64 policy_index, [[maybe_unused]] String effective_directive, [[maybe_unused]] URL::URL resource) { }
    // A navigation whose source another process hosts violated the policy at policy_index in the source's CSP list.
    virtual void page_did_register_javascript_source([[maybe_unused]] DOM::Document&, [[maybe_unused]] HTML::ScriptRegistry::Description const&) { }
    virtual void page_did_post_broadcast_channel_message([[maybe_unused]] HTML::PostedBroadcastChannelMessage const& message) { }
    virtual void page_did_close_shared_worker() { }
    virtual void page_did_schedule_service_worker_job([[maybe_unused]] ServiceWorker::ServiceWorkerJobRequest const& request) { }
    virtual void page_did_request_service_worker_registration([[maybe_unused]] HTML::EnvironmentId const& environment_id, [[maybe_unused]] ServiceWorker::ServiceWorkerRequestId request_id, [[maybe_unused]] URL::URL const& client_url) { }
    virtual void page_did_request_service_worker_registrations([[maybe_unused]] HTML::EnvironmentId const& environment_id, [[maybe_unused]] ServiceWorker::ServiceWorkerRequestId request_id) { }
    virtual void page_did_dispatch_dom_content_loaded_for_service_worker_jobs([[maybe_unused]] HTML::EnvironmentId const& environment_id) { }
    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-execution-ready-flag
    virtual void page_did_set_execution_ready_flag([[maybe_unused]] HTML::EnvironmentId const& environment_id) { }
    virtual void page_did_request_service_worker_ready([[maybe_unused]] HTML::EnvironmentId const& environment_id, [[maybe_unused]] ServiceWorker::ServiceWorkerRequestId request_id, [[maybe_unused]] URL::URL const& creation_url) { }
    virtual void page_did_call_service_worker_skip_waiting([[maybe_unused]] ServiceWorker::ServiceWorkerRequestId request_id) { }
    virtual void page_did_import_service_worker_script([[maybe_unused]] ServiceWorker::ServiceWorkerScriptResource const& script) { }
    virtual void page_did_use_service_worker_script([[maybe_unused]] URL::URL const& url) { }
    virtual void page_did_fetch_imported_service_worker_script_from_network() { }
    virtual void page_did_post_message_to_service_worker([[maybe_unused]] ServiceWorker::ServiceWorkerClientSnapshot source, [[maybe_unused]] ServiceWorker::ServiceWorkerId service_worker_id, [[maybe_unused]] HTML::SerializedTransferRecord message) { }
    virtual void page_did_post_message_to_service_worker_client([[maybe_unused]] String client_id, [[maybe_unused]] HTML::SerializedTransferRecord message) { }
    virtual void page_did_request_navigation_preload([[maybe_unused]] HTML::EnvironmentId const& environment_id, [[maybe_unused]] ServiceWorker::ServiceWorkerRequestId request_id, [[maybe_unused]] ServiceWorker::ServiceWorkerRegistrationId registration_id, [[maybe_unused]] ServiceWorker::ServiceWorkerNavigationPreloadOperation operation, [[maybe_unused]] ByteString header_value) { }
    virtual void page_did_release_cache_objects([[maybe_unused]] HTML::EnvironmentId const& environment_id, [[maybe_unused]] Vector<u64> const& cache_ids) { }
    virtual HubWillReply page_did_request_cache_storage_operation([[maybe_unused]] HTML::EnvironmentId const& environment_id, [[maybe_unused]] u64 request_id, [[maybe_unused]] ServiceWorker::CacheStorageRequest const& request) { return HubWillReply::No; }
    virtual void page_did_request_service_worker_clients([[maybe_unused]] ServiceWorker::ServiceWorkerRequestId request_id, [[maybe_unused]] String client_id, [[maybe_unused]] bool is_get, [[maybe_unused]] bool include_uncontrolled, [[maybe_unused]] Bindings::ClientType type) { }
    virtual HubWillReply page_did_request_service_worker_match([[maybe_unused]] ServiceWorker::ServiceWorkerRequestId request_id, [[maybe_unused]] HTML::EnvironmentId const& reserved_client, [[maybe_unused]] URL::URL const& url) { return HubWillReply::No; }
    virtual void page_did_request_service_worker_claim([[maybe_unused]] ServiceWorker::ServiceWorkerRequestId request_id) { }
    virtual void page_did_fetch_subresource_with_service_worker([[maybe_unused]] HTML::EnvironmentId const& client, [[maybe_unused]] ServiceWorker::ServiceWorkerId service_worker_id) { }
    virtual void page_did_request_service_worker_client_navigation([[maybe_unused]] ServiceWorker::ServiceWorkerRequestId request_id, [[maybe_unused]] String client_id, [[maybe_unused]] URL::URL url) { }
    virtual HubWillReply page_did_request_service_worker_fetch_channel([[maybe_unused]] ServiceWorker::ServiceWorkerRequestId request_id, [[maybe_unused]] HTML::EnvironmentId const& client, [[maybe_unused]] ServiceWorker::ServiceWorkerId service_worker_id) { return HubWillReply::No; }

    struct StartedWorkerAgent {
        HTML::WorkerAgentId agent_id { 0 };
        bool is_hosted_in_this_process { false };
    };
    virtual StartedWorkerAgent start_worker_agent([[maybe_unused]] HTML::WorkerAgentStartRequest&& request) { return {}; }
    virtual RefPtr<HTML::DedicatedWorkerThreadLink> start_dedicated_worker([[maybe_unused]] HTML::WorkerAgentStartRequest&& request, [[maybe_unused]] Optional<CompositorContextId> display_tick_context_id) { return {}; }
    virtual void close_worker_agent([[maybe_unused]] HTML::WorkerAgentId agent_id, [[maybe_unused]] HTML::WorkerAgentOwnerToken owner_token) { }

    virtual void page_did_mutate_dom([[maybe_unused]] Utf16FlyString const& type, [[maybe_unused]] DOM::Node const& target, [[maybe_unused]] DOM::NodeList& added_nodes, [[maybe_unused]] DOM::NodeList& removed_nodes, [[maybe_unused]] GC::Ptr<DOM::Node> previous_sibling, [[maybe_unused]] GC::Ptr<DOM::Node> next_sibling, [[maybe_unused]] Optional<Utf16FlyString> const& attribute_name) { }
    virtual void flush_pending_dom_mutations() { }
    virtual void page_did_change_accessibility_tree() { }

    virtual void page_did_cancel_screenshot(Compositing::ScreenshotRequestId) { }

    virtual void received_message_from_web_ui([[maybe_unused]] Utf16String const& name, [[maybe_unused]] JsonValue data) { }

    virtual bool is_headless() const = 0;

    virtual bool is_svg_page_client() const { return false; }
    virtual bool supports_compositor() const { return false; }
    virtual void ensure_compositor_host() { }
    virtual Compositor::CompositorHost* compositor_host() { return nullptr; }
    virtual Compositor::CompositorHost const* compositor_host() const { return nullptr; }

protected:
    virtual ~PageClient() = default;
};

}
