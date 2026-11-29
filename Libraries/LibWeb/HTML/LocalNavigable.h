/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023-2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Assertions.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/OwnPtr.h>
#include <AK/TemporaryChange.h>
#include <AK/Time.h>
#include <AK/Tuple.h>
#include <AK/Utf16String.h>
#include <AK/Utf16View.h>
#include <LibCompositing/DisplayList/DisplayListResources.h>
#include <LibCompositing/Scrolling/SmoothScrollAnimation.h>
#include <LibCore/Forward.h>
#include <LibCore/StatsLog.h>
#include <LibGC/RootVector.h>
#include <LibGC/WeakHashSet.h>
#include <LibWeb/Bindings/CSS.h>
#include <LibWeb/Bindings/Navigation.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/Compositor/NavigablePresenter.h>
#include <LibWeb/DOM/DocumentLoadEventDelayer.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/ApplyHistoryStep.h>
#include <LibWeb/HTML/DocumentState.h>
#include <LibWeb/HTML/Navigable.h>
#include <LibWeb/HTML/NavigateParams.h>
#include <LibWeb/HTML/NavigationObserver.h>
#include <LibWeb/HTML/NavigationParams.h>
#include <LibWeb/HTML/NavigationSourceSnapshot.h>
#include <LibWeb/HTML/PaintConfig.h>
#include <LibWeb/HTML/PreparedNavigationDescriptor.h>
#include <LibWeb/HTML/SessionHistoryEntry.h>
#include <LibWeb/HTML/SourceSnapshotParams.h>
#include <LibWeb/HTML/StructuredSerializeTypes.h>
#include <LibWeb/HTML/TargetSnapshotParams.h>
#include <LibWeb/HTML/TokenizedFeatures.h>
#include <LibWeb/InvalidateDisplayList.h>
#include <LibWeb/Page/EventHandler.h>
#include <LibWeb/Painting/ScrollSnap.h>
#include <LibWeb/Painting/Scrolling.h>
#include <LibWeb/XHR/FormDataEntry.h>
#include <LibWebCommon/HTML/ActivateTab.h>
#include <LibWebCommon/HTML/HistoryHandlingBehavior.h>
#include <LibWebCommon/HTML/HistoryOperation.h>
#include <LibWebCommon/HTML/InitialInsertion.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebCommon/HTML/POSTResource.h>
#include <LibWebCommon/HTML/PostedMessageDescriptor.h>
#include <LibWebCommon/HTML/ReplicatedNavigableState.h>
#include <LibWebCommon/HTML/SandboxingFlagSet.h>
#include <LibWebCommon/HTML/UserAgentInitiated.h>
#include <LibWebCommon/HTML/VisibilityState.h>
#include <LibWebCommon/HTML/WindowType.h>
#include <LibWebCommon/PixelUnits.h>

namespace Web::Painting {

struct DisplayListRecording;

}

namespace Web::HTML {

enum class ClockAnimations : u8;
struct PopulateSessionHistoryEntryDocumentOutput;
class DocumentToCreate;

// https://html.spec.whatwg.org/multipage/document-sequences.html#navigable
class WEB_API LocalNavigable : public Navigable {
    GC_CELL(LocalNavigable, Navigable);
    GC_DECLARE_ALLOCATOR(LocalNavigable);

public:
    virtual ~LocalNavigable() override;

    using NullOrError = NavigationParamsNullOrError;
    using NavigationParamsVariant = HTML::NavigationParamsVariant;

    void initialize_navigable(NonnullRefPtr<DocumentState> document_state, GC::Ptr<Navigable> parent, GC::Ref<DOM::Document> document, VisibilityState system_visibility_state, bool is_stand_in = false);
    void inherit_page_state_from(LocalNavigable const& parent);
    void set_id_for_session_history_reconstruction(CrossProcessId id) { set_id(id); }

    void register_navigation_observer(Badge<NavigationObserver>, NavigationObserver&);
    void unregister_navigation_observer(Badge<NavigationObserver>, NavigationObserver&);

    Vector<GC::Root<LocalNavigable>> child_navigables() const;
    Vector<GC::Root<LocalNavigable>> hosted_inclusive_descendant_navigables();
    // For a dump that descends into the documents navigable containers show: brings the layout of the active
    // document of this navigable and of every navigable it hosts up to date.
    void update_layout_of_hosted_inclusive_descendant_documents(DOM::UpdateLayoutReason);

    bool is_local_root() const;
    GC::Ref<LocalNavigable> local_root();
    GC::Ptr<WindowProxy> window_proxy_after_unload() const { return m_window_proxy_after_unload; }
    bool is_provisional() const { return m_provisional_for != nullptr; }
    GC::Ptr<RemoteNavigable> provisional_for() const { return m_provisional_for; }
    void clear_provisional_for() { m_provisional_for = nullptr; }
    static GC::Ref<LocalNavigable> create_stand_in(Badge<Page>, RemoteNavigable&, SessionHistoryEntryDescriptor const& current_history_entry);
    bool container_suppresses_viewport_scrolling() const;
    void set_root_container_state(ReplicatedContainerState);
    void set_parent_compositor_context(Optional<Web::CompositorContextId>);

    bool is_closing() const { return m_closing; }
    void set_closing(bool value);
    void report_hosted_state();
    void report_opener_browsing_context();
    void report_state_to_remote_container();
    bool is_script_closable();

    void stop_loading();
    void cancel_queued_javascript_url_navigations() { m_queued_javascript_url_navigations.clear(); }

    void set_delaying_load_events(bool value);
    void stop_delaying_load_events_for_navigation(Utf16String const& navigation_id);
    bool is_delaying_load_events() const { return m_is_delaying_load_events; }

    RefPtr<SessionHistoryEntry> active_session_history_entry() const;
    void set_active_session_history_entry(RefPtr<SessionHistoryEntry>);
    RefPtr<SessionHistoryEntry> current_session_history_entry() const;
    void set_current_session_history_entry(RefPtr<SessionHistoryEntry>);

    NonnullRefPtr<SessionHistoryEntry> resolve_local_session_history_entry(SessionHistoryEntryDescriptor);
    Vector<NonnullRefPtr<SessionHistoryEntry>> session_history_entries_for_navigation_api_from_ui_process(Vector<SessionHistoryEntryDescriptor>, NonnullRefPtr<SessionHistoryEntry> target_entry);

    void activate_history_entry(NonnullRefPtr<SessionHistoryEntry>, GC::Ref<DOM::Document>);
    void update_nonchanging_navigable_history_step_state(HistoryObjectLengthAndIndex, GC::Ref<GC::Function<void()>> on_complete);
    void queue_navigation_api_state_clear_task();
    void run_ui_descendant_unload_task(ChildNavigableDestruction, StopHostingAfterUnload, GC::Ref<GC::Function<void()>> on_complete);
    void notify_navigation_observers_navigation_complete();

    GC::Ptr<DOM::Document> active_document() const;
    Optional<UniqueNodeID> active_document_id() const;
    void set_active_document(GC::Ptr<DOM::Document>);
    GC::Ptr<BrowsingContext> active_browsing_context();
    virtual GC::Ptr<WindowProxy> active_window_proxy() override;
    GC::Ptr<Window> active_window();

    virtual Optional<URL::URL> active_document_url() const override;
    virtual Optional<URL::Origin> active_document_origin() const override;
    virtual SandboxingFlagSet active_document_sandboxing_flag_set() const override;
    virtual bool active_document_is_fully_active() const override;
    virtual bool active_window_has_sticky_activation() const override;
    virtual bool active_document_is_completely_loaded() const override;
    virtual bool active_document_is(DOM::Document const&) const override;
    virtual Vector<GC::Root<Navigable>> active_document_inclusive_descendant_navigables() override;
    virtual Optional<URL::URL> active_document_top_level_creation_url() const override;
    virtual Optional<URL::Origin> active_document_top_level_origin() const override;
    virtual bool active_document_has_cross_site_ancestor() const override;
    virtual OpenerPolicy const& active_document_opener_policy() const override;
    virtual Optional<u64> browsing_context_group_id() const override;
    virtual bool active_browsing_context_is_auxiliary() const override;
    virtual GC::Ptr<Navigable> active_browsing_context_opener_navigable() const override;
    virtual GC::Ptr<Navigable> active_browsing_context_one_permitted_sandboxed_navigator() const override;
    virtual ReplicatedContainerState container_state() const override;
    ReplicatedNavigableState replicated_state() const;
    HostedNavigableState hosted_state() const;

    void save_persisted_state_to_active_session_history_entry();
    void restore_persisted_state_from_session_history_entry(SessionHistoryEntry const&, bool suppress_scrolling);
    void schedule_persisted_state_restoration_retry(SessionHistoryEntry const&);
    void restore_pending_persisted_state_for_completed_document(GC::Ref<DOM::Document>);
    void restore_scroll_position_data(SessionHistoryEntry const&);

    virtual Utf16String const& target_name() const override;

    [[nodiscard]] bool is_focused() const;
    [[nodiscard]] virtual GC::Ptr<DOM::Node> currently_focused_area() override;
    // What currently_focused_area() would be with system focus.
    [[nodiscard]] GC::Ptr<DOM::Node> focused_area_regardless_of_system_focus();

    struct ChosenNavigable {
        GC::Ptr<Navigable> navigable;
        WindowType window_type;
    };

    ChosenNavigable choose_a_navigable(Utf16View name, TokenizedFeature::NoOpener no_opener, ActivateTab = ActivateTab::Yes, Optional<TokenizedFeature::Map const&> window_features = {});

    GC::Ptr<Navigable> find_a_navigable_by_target_name(Utf16View name);
    bool is_familiar_with(Navigable&);

    void handle_as_a_download(GC::Ref<Fetch::Infrastructure::ResponseView>, URL::URL const& fallback_url, GC::Ptr<Fetch::Infrastructure::FetchController>, Optional<ByteString> proposed_filename, Optional<URL::Origin> interface_origin);

    void inform_the_navigation_api_about_aborting_navigation();

    enum class Traversal {
        Tag
    };

    Variant<Empty, Traversal, Utf16String> ongoing_navigation() const { return m_ongoing_navigation; }
    void set_ongoing_navigation(Variant<Empty, Traversal, Utf16String> ongoing_navigation);
    void set_ongoing_navigation_without_informing_navigation_api(Variant<Empty, Traversal, Utf16String> ongoing_navigation);
    void clear_ongoing_history_traversal();

    bool resume_navigation_params_creation(Utf16String const& navigation_id, Optional<NavigationPopulationRequest>);
    // The UI process creates the navigation params of the navigation parked for them, which keeps delaying load events
    // like one this navigable creates them for.
    void let_ui_process_create_navigation_params(Utf16String const& navigation_id);
    void adopt_navigation_started_in_ui_process(Utf16String navigation_id);
    void navigate_to_a_javascript_url_from_ui_process(URL::URL const&, HistoryHandlingBehavior, URL::Origin const& initiator_origin, NavigationSourceSnapshot const&, UserNavigationInvolvement, ContentSecurityPolicy::Directives::Directive::NavigationType csp_navigation_type, Utf16String navigation_id);
    void navigate_to_a_fragment(URL::URL const&, HistoryHandlingBehavior, UserNavigationInvolvement, GC::Ptr<DOM::Element> source_element, Optional<StorageSerializationRecord> navigation_api_state, Utf16String navigation_id, GC::Ptr<NavigationAPIMethodTracker> api_method_tracker, Optional<URL::Origin> initiator_origin);
    void deliver_posted_message_from_another_process(MessageDescriptor);
    void run_navigation_unload_check(Utf16String const& navigation_id, UnloadPromptShown, GC::Ref<GC::Function<void(bool)>> completion_steps);
    void continue_navigation_at_population(NavigationPopulationRequest, NavigationPopulationResult);

    void populate_session_history_entry_document(NavigationPopulationRequest const&, GC::Ref<SourceSnapshotParams>, bool allow_POST, GC::Ref<GC::Function<void(NavigationPopulationResult)>> response_steps);

    // Steps 5 on of attempt to populate the history entry's document, for the navigation params the UI process created
    // for the request. Runs no completion steps if this process cannot take the navigation params.
    ErrorOr<void> queue_navigation_and_traversal_task_for_session_history_entry_population(URL::URL url, NavigationPopulationRequest const&, NavigationPopulationResult, GC::Ref<GC::Function<void(GC::Ptr<PopulateSessionHistoryEntryDocumentOutput>)>> completion_steps);

    void create_navigation_params_for_navigation(NavigationPopulationRequest, GC::Ref<SourceSnapshotParams>, NavigationParamsVariant, Bindings::NavigationTimingType);

    GC::Ptr<DocumentToCreate> evaluate_javascript_url(URL::URL const&, URL::Origin const& new_document_origin, UserNavigationInvolvement, Utf16String navigation_id);

    void reload(Optional<StorageSerializationRecord> navigation_api_state = {}, UserNavigationInvolvement = UserNavigationInvolvement::None, GC::Ptr<NavigationAPIMethodTracker> api_method_tracker = {});

    // https://github.com/whatwg/html/issues/9690
    [[nodiscard]] virtual bool has_been_destroyed() const override { return m_has_been_destroyed; }
    virtual void set_has_been_destroyed() override;
    void remove_from_all_local_navigables();

    // https://html.spec.whatwg.org/multipage/document-sequences.html#allowed-to-perform-a-navigation-or-history-update
    enum class NavigationOrHistoryUpdatePermission : u8 {
        Allowed,
        Blocked,
    };
    NavigationOrHistoryUpdatePermission allowed_to_perform_a_navigation_or_history_update();
    void exhaust_navigation_or_history_update_rate_limit_for_testing();
    void reset_navigation_or_history_update_rate_limit_for_testing();

    virtual bool is_local_navigable() const override { return true; }

    CSSPixelPoint to_page_position(CSSPixelPoint);
    CSSPixelRect to_page_rect(CSSPixelRect const&);

    CSSPixelPoint viewport_scroll_offset() const { return m_viewport_scroll_offset; }
    CSSPixelRect viewport_rect() const { return { m_viewport_scroll_offset, m_viewport_size }; }
    CSSPixelSize viewport_size() const { return m_viewport_size; }
    void set_viewport_size(CSSPixelSize, InvalidateDisplayList = InvalidateDisplayList::No);
    Gfx::IntSize viewport_size_in_device_pixels() const;
    Gfx::IntRect present_viewport_rect() const;

    // A size the window takes as a rendering update is in flight waits for that update to end: the update flies for
    // the size it began with, and a new size would make the main thread wait for the flight and lay out again.
    void set_viewport_size_after_rendering_update_in_flight(CSSPixelSize);
    void take_viewport_size_held_for_rendering_update_in_flight();

    // The part of the viewport of a local root another process embeds that the top-level viewport shows, in this
    // viewport's coordinates, as its embedder last reported. None of it until then.
    Optional<CSSPixelRect> viewport_intersection() const;
    void set_viewport_intersection(CSSPixelRect);
    bool store_scroll_offset(Web::AsyncScrollNodeStableID, CSSPixelPoint, Painting::CompositorScrollRequest);
    bool zoom_visual_viewport(CSSPixelPoint position, double scale_delta);
    u64 compositor_user_input_scroll_count() const { return m_compositor_context_user_input_scroll_count; }
    void adopt_pending_async_scroll_offsets(Compositing::AsyncScrollUpdateFreshness = Compositing::AsyncScrollUpdateFreshness::Pushed);
    void adopt_started_user_scroll(DOM::Document&, Compositing::StartedUserScroll const&);
    void process_main_thread_smooth_scrolls();
    void wait_for_async_scroll_operation(Compositing::AsyncScrollOperationID, GC::Ref<WebIDL::Promise>);
    // The input that started the operation is still being handled, and whoever handed it in waits for the operation
    // once it is. An operation that ends before then is remembered until the wait begins.
    void expect_wait_for_async_scroll_operation(Compositing::AsyncScrollOperationID);
    void forget_expected_wait_for_async_scroll_operation(Compositing::AsyncScrollOperationID);
    void wait_for_wheel_scrolls(Vector<GC::Ref<WebIDL::Promise>>&);
    // Answers whether a scroll of the user's is still moving, which updates the hover once it stops.
    bool leave_hover_update_to_end_of_user_scroll();
    void clamp_viewport_scroll_offset();

    // https://html.spec.whatwg.org/multipage/webappapis.html#rendering-opportunity
    [[nodiscard]] bool has_a_rendering_opportunity() const;

    Utf16String selected_text() const;
    Utf16String selected_html_for_clipboard() const;
    Utf16String cut_selected_text() const;
    void select_all();
    void paste(Utf16View);
    void paste_from_clipboard(Vector<Clipboard::SystemClipboardItem> const&);
    void undo();
    void redo();
    void set_marked_text_from_input_method(Utf16View text);
    void commit_text_from_input_method(Utf16View text, i32 replacement_start = 0, i32 replacement_length = 0);
    void unmark_text_from_input_method();

    Web::EventHandler& event_handler() { return m_event_handler; }
    Web::EventHandler const& event_handler() const { return m_event_handler; }

    // https://drafts.csswg.org/css-view-transitions-1/#snapshot-containing-block
    CSSPixelRect snapshot_containing_block();
    // https://drafts.csswg.org/css-view-transitions-1/#snapshot-containing-block-size
    CSSPixelSize snapshot_containing_block_size();

    virtual bool has_session_history_entry_and_ready_for_navigation() const override { return m_has_session_history_entry_and_ready_for_navigation; }
    void set_has_session_history_entry_and_ready_for_navigation();
    virtual bool delays_the_load_event_of_its_container() const override;

    void inform_the_navigation_api_about_child_navigable_destruction();

    bool has_navigation_parked_for_population(Utf16String const& navigation_id) const;

    // Commits the frame that brings the compositor context up to date to the render owner, which presents it beside the
    // event loop: a new display list, or what changed for the one it has. Answers whether it committed one.
    bool commit_frame(PaintConfig);
    void paint_next_frame();
    // Commits a frame that sends the compositor the render state's visual context tree, whose structure the display
    // list the compositor has was not recorded against, for a test of the compositor.
    void commit_mismatched_visual_context_tree_for_testing();
    enum class LayOutFirst : bool {
        No,
        Yes,
    };
    // Paints the next frame if it needs one, laying the active document out first unless `lay_out_first` says it is laid
    // out as the frame is to show it.
    bool paint_next_frame_if_needed(DOM::UpdateLayoutReason, LayOutFirst lay_out_first = LayOutFirst::Yes);

    enum class TakeIn {
        // Between two tasks: only a recording that has finished.
        IfFinished,
        // Where the recording is needed now: waits for it to finish.
        Wait,
    };
    // Takes the frame in flight in. Answers whether none is in flight any more.
    bool take_recording_in_flight_in(TakeIn);
    bool has_recording_in_flight() const { return m_recording_in_flight; }

    // Paints into the target, which must be a shareable bitmap, then calls the callback. The target's top left corner is
    // at origin, in device pixels from the viewport's.
    void render_screenshot(NonnullRefPtr<Gfx::Bitmap> target, PaintConfig, Function<void(Compositor::ScreenshotResult)>&& callback, Gfx::IntPoint origin = {});

    // Tells the clock lanes of the active document whether a task begins or the event loop goes idle: a task that begins
    // lets them sample the animations they held, at once. Answers whether the navigable still has lanes to tell.
    bool note_clock_lane(ClockAnimations);
    enum class TickNow : bool {
        No,
        Yes,
    };
    void arm_clock_lane(TickNow);

    // What this navigable presents to its compositor context from. Only the holder of the presenter presents, so frames
    // reach the compositor in the order they were made: a frame of the active document that holds it is taken in first,
    // which gives it back.
    Compositor::NavigablePresenter& presenter();

    bool stats_ancestors_displayed() const { return m_stats_ancestors_displayed; }
    bool update_stats_ancestors_displayed(bool displayed) { return exchange(m_stats_ancestors_displayed, displayed) != displayed; }

    bool needs_repaint() const { return m_needs_repaint; }
    void set_needs_repaint()
    {
        m_needs_repaint = true;
        if (Core::StatsLog::the())
            record_rendering_invalidation();
    }
    bool needs_to_record_display_list() const { return m_needs_to_record_display_list; }
    void set_needs_to_record_display_list() { m_needs_to_record_display_list = true; }
    void repaint_after_compositor_process_reconnect();

    [[nodiscard]] bool has_inclusive_ancestor_with_visibility_hidden() const;

    Compositor::CompositorContextHandle& compositor_context()
    {
        VERIFY(m_compositor_context);
        return *m_compositor_context;
    }
    Compositor::CompositorContextHandle const& compositor_context() const
    {
        VERIFY(m_compositor_context);
        return *m_compositor_context;
    }
    bool has_compositor_context() const { return m_compositor_context; }
    // The context, for the page to retire when the navigable stops hosting the tab's document.
    OwnPtr<Compositor::CompositorContextHandle> take_compositor_context();

    void set_should_show_line_box_borders(bool);
    void set_force_dark_settings(bool, HashMap<String, bool>);
    void update_force_dark_for_active_document();
    void set_force_dark_enabled(bool);
    void set_force_dark_thresholds(i32 foreground, i32 background);
    bool active_document_opts_out_of_force_dark() const;
    bool force_dark_applies_to_active_document() const;
    bool force_dark_enabled() const { return m_force_dark_enabled; }
    PaintConfig stamp_paint_config(PaintConfig) const;
    void set_should_show_caret_hit_test_debug_overlay(bool);
    bool should_show_caret_hit_test_debug_overlay() const { return m_should_show_caret_hit_test_debug_overlay; }

    bool is_svg_page() const { return m_is_svg_page; }

    template<typename T>
    bool fast_is() const = delete;

    enum class ScrollTrigger {
        Programmatic,
        UserInput,
        // The scroll to the snap position a user's gesture ends at, which goes on with the gesture as the user's own.
        GestureEndSnap,
    };

    // Whether the snap position a gesture ends at is selected as each of its scrolls runs, or once from the offsets
    // the whole gesture traveled between.
    enum class SnapPositionSelection {
        AtGestureEnd,
        PerScroll,
    };

    bool scroll_scrolling_box_by_delta(Layout::Node&, CSSPixelPoint delta, Painting::ScrollKind, Compositing::ScrollAnimationKind = Compositing::ScrollAnimationKind::SmoothScroll);
    bool continued_scroll_step_moves(Layout::Node&, CSSPixelPoint delta, Compositing::ScrollAnimationKind);
    bool scroll_viewport_by_delta(CSSPixelPoint delta, Bindings::ScrollBehavior, Painting::ScrollKind, Compositing::ScrollAnimationKind = Compositing::ScrollAnimationKind::SmoothScroll);
    GC::Ref<WebIDL::Promise> perform_a_scroll_of_the_viewport(CSSPixelPoint position, Bindings::ScrollBehavior = Bindings::ScrollBehavior::Auto, ScrollTrigger = ScrollTrigger::Programmatic, Optional<CSSPixelPoint> relative_displacement = {}, Painting::ScrollKind = Painting::ScrollKind::Absolute, Compositing::ScrollAnimationKind = Compositing::ScrollAnimationKind::SmoothScroll);
    GC::Ref<WebIDL::Promise> perform_a_scroll_of_an_element(DOM::Element&, CSSPixelPoint position, Bindings::ScrollBehavior, Optional<CSSPixelPoint> relative_displacement = {});
    bool perform_a_snapped_relative_user_scroll(Layout::Node&, CSSPixelPoint delta, Compositing::SnapSelectionStrategy::Type, Painting::ScrollKind = Painting::ScrollKind::Relative);
    bool perform_a_scroll_step_for_key_input(Layout::Node&, CSSPixelPoint delta, Compositing::SnapSelectionStrategy::Type);
    void re_snap_scroll_containers_after_layout_change(Layout::BegunRead const& read);
    void abort_in_flight_smooth_scrolls(Web::AsyncScrollNodeStableID);
    void abort_in_flight_smooth_scrolls_taken_over_by_user_input(Web::AsyncScrollNodeStableID, CSSPixelPoint scroll_offset_at_gesture_start);
    // Whether the user input a box's gesture is noted for has moved the box already, or only started a scroll of it.
    enum class UserScrollMovedBox {
        No,
        Yes,
    };
    void note_user_scroll_gesture_of(Web::AsyncScrollNodeStableID, Optional<CSSPixelPoint> scroll_offset_at_gesture_start, UserScrollMovedBox, SnapPositionSelection = SnapPositionSelection::AtGestureEnd);
    void note_user_scroll_input_intent(Compositing::SnapSelectionStrategy::Type);
    // The element whose scrollbar the compositor drags, or the element generating the pseudo-element whose scrollbar
    // it drags, as long as the box the compositor scrolls is still there.
    DOM::Element* element_whose_scrollbar_is_dragged_by_compositor(Layout::BegunRead const& read, Web::ScrollbarDraggedByCompositor const&);
    // Returns false if the scroller is not in this navigable's active document.
    bool set_overlay_scrollbar_hidden(Web::AsyncScrollNodeStableID, bool vertical, bool hidden);
    void note_user_scroll_gesture_phase(Web::ScrollGesturePhase);
    // A gesture that lasts until its fingers lift is held until their lift arrives, not until its events pause.
    void did_handle_wheel_event(bool gesture_lasts_until_fingers_lift);
    void extend_user_scroll_gesture_of(Web::AsyncScrollNodeStableID);
    void extend_wheel_user_scroll_gesture();
    void snap_user_scroll_gestures_that_awaited_layout();
    void end_scroll_sequences_that_completed_since_the_last_frame();
    // The boxes that user input scrolls on this thread while the returned change is alive are held by the hold.
    [[nodiscard]] TemporaryChange<UserScrollGestureHold*> hold_boxes_user_input_scrolls_with(UserScrollGestureHold&);
    void begin_user_scroll_gesture_hold(Badge<UserScrollGestureHold>, Web::AsyncScrollNodeStableID);
    void end_user_scroll_gesture_hold(Badge<UserScrollGestureHold>, Web::AsyncScrollNodeStableID);
    void reset_zoom();

protected:
    explicit LocalNavigable(
        GC::Ref<Page>,
        bool is_svg_page,
        Web::PagePresentationRegistration = Web::PagePresentationRegistration::No);

    void initialize_stand_in(RemoteNavigable&, SessionHistoryEntryDescriptor const& current_history_entry, GC::Ref<BrowsingContext>, GC::Ref<DOM::Document>, VisibilityState);

    virtual void visit_edges(Cell::Visitor&) override;
    virtual void finalize() override;

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#ongoing-navigation
    Variant<Empty, Traversal, Utf16String> m_ongoing_navigation;

private:
    void render_screenshot_once(NonnullRefPtr<Gfx::Bitmap> target, PaintConfig, Gfx::IntPoint origin, Function<void(Compositor::ScreenshotResult)>&& callback);
    void render_screenshot_of_painted_subtree(NonnullRefPtr<Gfx::Bitmap> target, PaintConfig, Gfx::IntPoint origin, Function<void(Compositor::ScreenshotResult)>&& callback);
    void record_rendering_invalidation();

    // A rendering update's recording that flies beside the event loop, with what its frame is finished with.
    struct RecordingInFlight;

    Compositor::FlightPresentation take_presentation(Compositor::SealedPresentation);
    void commit_unrecorded_frame(Layout::BegunRead const&, DOM::Document&, Compositor::SealedPresentation);
    Compositor::SealedPresentation seal_presentation(Layout::BegunRead const&, DOM::Document&, PaintConfig const&, bool records_display_list);
    void finish_recording_in_flight(RecordingInFlight&, Layout::RustFFI::FfiRecordingLanding, bool presented_other_scroll_offsets);

    Optional<CSSPixelPoint> to_local_root_viewport_position(CSSPixelPoint);

    // A navigation the UI process is to continue: it checks unloading, then asks for the navigation params.
    struct NavigationParkedForPopulation {
        Utf16String navigation_id;
        Optional<PreparedNavigation> navigation;
    };

    void begin_navigation(PreparedNavigation);
    virtual WebIDL::ExceptionOr<void> continue_navigation_in_active_document_agent(PreparedNavigation) override;
    void continue_navigation_after_population_dispatch(PreparedNavigation, NavigationPopulationRequest);
    void park_navigation_for_population(Utf16String navigation_id, Optional<PreparedNavigation>);
    void clear_parked_navigations();
    Optional<NavigationParkedForPopulation> take_navigation_parked_for_population(Utf16String const& navigation_id);
    void navigate_to_a_javascript_url(NonnullRefPtr<Fetch::Infrastructure::Request>, HistoryHandlingBehavior, URL::Origin const& initiator_origin, UserNavigationInvolvement, ContentSecurityPolicy::Directives::Directive::NavigationType csp_navigation_type, InitialInsertion, Utf16String navigation_id);

    void reset_cursor_blink_cycle();

    void did_store_scroll_offset(Web::AsyncScrollNodeStableID, Painting::CompositorScrollRequest);
    void clear_parent_compositor_context();
    void destroy_compositor_context();

    void start_download_for_response(GC::Ref<Fetch::Infrastructure::ResponseView>, URL::URL const& download_url, ByteString suggested_filename, GC::Ptr<Fetch::Infrastructure::FetchController>);

    // A request toward the position a scroll is already headed for joins that scroll rather than restarting it, so one
    // scroll can owe more than one promise.
    using ScrollPromises = Vector<GC::Ref<WebIDL::Promise>, 1>;

    void resolve_async_scroll_operation(Compositing::AsyncScrollOperationID);
    void resolve_all_pending_async_scroll_operations();
    void resolve_pending_smooth_scrolls(Web::AsyncScrollNodeStableID);
    // Whether a programmatic scroll still needs a snap position selected for its destination, or was given a
    // destination that snap position selection already produced.
    enum class DestinationSnapping {
        SelectSnapPosition,
        DestinationIsSnapPosition,
    };
    // Who asks the compositor for the instant part of a scroll: the scroll itself, or a caller that asks for several
    // scrolls as one.
    enum class InstantScrollRequester {
        ThisScroll,
        Caller,
    };
    struct ScrollOfScrollingBox {
        CSSPixelPoint position;
        Bindings::ScrollBehavior behavior;
        ScrollTrigger trigger;
        GC::Ptr<DOM::Element> associated_element {};
        Optional<CSSPixelPoint> relative_displacement {};
        DestinationSnapping destination_snapping { DestinationSnapping::SelectSnapPosition };
        Compositing::ScrollAnimationKind animation_kind { Compositing::ScrollAnimationKind::SmoothScroll };
        Painting::ScrollKind scroll_kind { Painting::ScrollKind::Absolute };
        InstantScrollRequester instant_scroll_requester { InstantScrollRequester::ThisScroll };
    };
    struct PerformedScroll {
        GC::Ref<WebIDL::Promise> promise;
        // Whether the scroll went to a snap position, which a scroll by a distance then goes to as an offset.
        bool destination_is_a_snap_position { false };
    };
    PerformedScroll perform_a_scroll_of_a_scrolling_box(Web::AsyncScrollNodeStableID, ScrollOfScrollingBox const&);
    PerformedScroll perform_a_scroll_of_the_layout_viewport(CSSPixelPoint delta, Bindings::ScrollBehavior, ScrollTrigger, Optional<CSSPixelPoint> relative_displacement, Painting::ScrollKind, Compositing::ScrollAnimationKind, InstantScrollRequester);
    bool adopt_compositor_visual_viewport_scale(Optional<float> scale);
    Gfx::FloatPoint device_scroll_offset(CSSPixelPoint) const;
    GC::Ptr<WebIDL::Promise> continue_in_flight_user_smooth_scroll(Web::AsyncScrollNodeStableID, CSSPixelPoint position, Optional<CSSPixelPoint> relative_displacement, Compositing::ScrollAnimationKind);
    Optional<CSSPixelPoint> scroll_offset_for(Web::AsyncScrollNodeStableID) const;
    bool store_scroll_offset_in_scroll_range(Web::AsyncScrollNodeStableID, CSSPixelPoint, Painting::CompositorScrollRequest);
    void resolve_promises_of_finished_scroll(ReadonlySpan<GC::Ref<WebIDL::Promise>>);
    ScrollPromises* promises_of_smooth_scroll_in_flight_toward(Web::AsyncScrollNodeStableID, CSSPixelPoint position, ScrollTrigger, Compositing::ScrollAnimationKind);
    // The scroll a new input to a scrolling box would interact with; a scroll driven by user input is reported over
    // any programmatic scroll also in flight.
    struct InFlightScroll {
        ScrollTrigger trigger { ScrollTrigger::Programmatic };
        Optional<CSSPixelPoint> destination_scroll_offset;
        Compositing::ScrollAnimationKind animation_kind { Compositing::ScrollAnimationKind::SmoothScroll };
    };
    Optional<InFlightScroll> in_flight_scroll_for(Optional<Web::AsyncScrollNodeStableID> const&) const;
    Optional<CSSPixelPoint> in_flight_user_scroll_destination(Web::AsyncScrollNodeStableID, Compositing::ScrollAnimationKind) const;
    // The part user input plays in a scroll sequence, which the box snaps at the end of.
    struct UserScrollGesture {
        Optional<CSSPixelPoint> scroll_offset_at_gesture_start;
        Optional<CSSPixelPoint> unsnapped_scroll_destination;
        Compositing::SnapSelectionStrategy::Type intent { Compositing::SnapSelectionStrategy::Type::EndPosition };
        bool travels_under_momentum { false };
        SnapPositionSelection snap_position_selection { SnapPositionSelection::AtGestureEnd };
        // A programmatic scroll of the box decides where the box comes to rest instead.
        bool snaps_at_its_end { true };
        bool awaits_layout_for_snapping { false };
        bool waited_for_layout_for_snapping { false };
        // The input goes on until then, unless the release of a hold on the box ends it first.
        Optional<MonotonicTime> input_deadline;
    };
    // https://drafts.csswg.org/cssom-view-1/#scroll-completed
    // Scroll is completed when the scroll position has no more pending updates or translations and the user has
    // completed their gesture.
    // NB: The scrolls of a box run from the first of them until none is left in progress, and the box's scrollend
    //     event is fired once at the end, if any of them moved it.
    struct ScrollSequence {
        GC::Ref<DOM::EventTarget> target;
        Web::AsyncScrollNodeStableID stable_node_id;
        bool moved { false };
        // Which of the boxes' moves was the last of this one, which the sequences end in the order of.
        u64 last_moved_ordinal { 0 };
        Optional<UserScrollGesture> user_gesture;
    };
    ScrollSequence* scroll_sequence_for(Web::AsyncScrollNodeStableID);
    ScrollSequence* begin_scroll_sequence(Web::AsyncScrollNodeStableID);
    void note_scroll_sequence_moved(Web::AsyncScrollNodeStableID);
    void mark_scroll_sequence_moved(ScrollSequence&);
    UserScrollGesture* user_scroll_gesture_for(Web::AsyncScrollNodeStableID);
    // Whether the user scrolls a box of this navigable: a gesture of theirs goes on.
    bool has_user_scroll_gesture() const;
    bool has_scroll_in_progress(ScrollSequence const&, MonotonicTime now) const;
    void note_scroll_sequences_may_have_completed();
    void end_completed_scroll_sequences();
    bool snap_at_end_of_user_scroll_gesture(ScrollSequence&, Layout::BegunRead const&, bool can_snap);
    void schedule_end_of_user_scroll_gesture_input();
    void abandon_snapping_of_user_scroll_gesture(Web::AsyncScrollNodeStableID);
    void note_user_scroll_gesture_input_ended(Web::AsyncScrollNodeStableID);
    void release_wheel_user_scroll_gesture_hold();
    void cancel_scroll_sequences();
    void schedule_hover_update_after_async_scroll();
    void update_hover_after_async_scroll_stops();
    void cancel_hover_update_after_async_scroll();

    // https://html.spec.whatwg.org/multipage/document-sequences.html#nav-current-history-entry
    RefPtr<SessionHistoryEntry> m_current_session_history_entry;

    // https://html.spec.whatwg.org/multipage/document-sequences.html#nav-active-history-entry
    RefPtr<SessionHistoryEntry> m_active_session_history_entry;

    // AD-HOC: Direct reference to the active document, decoupled from session history.
    //         This is the authoritative source for active_document().
    GC::Ptr<DOM::Document> m_active_document;

    // AD-HOC: Active IME composition state. While a composition is in progress, m_input_method_composition_node and
    //         m_input_method_composition_offset record the start of the marked (preedit) text; the marked text spans
    //         from there to the caret. A null node means no composition is in progress.
    void replace_input_method_marked_text(Utf16View text);
    bool apply_input_method_commit_replacement(Utf16View text, i32 replacement_start, i32 replacement_length);
    bool dispatch_composition_event(Utf16FlyString const& event_name, Utf16View data);
    bool dispatch_input_method_replacement_events(DOM::Document&, InputEventsTarget const* target, Utf16View text);
    void end_input_method_composition(Optional<Utf16View> final_text);
    void forget_input_method_composition_session();
    GC::Ptr<DOM::Node> m_input_method_composition_node;
    size_t m_input_method_composition_offset { 0 };
    // The most-recent marked text of the composition: What compositionend reports as the final result when the input
    // method finishes the composition without committing new text (unmark).
    Utf16String m_input_method_last_marked_text;
    // Whether a composition session has begun (compositionstart was dispatched and not cancelled) — independently of
    // whether a marked-text range is tracked: A text control with a non-collapsed selection has no tracked caret — but
    // still composes through the same session.
    bool m_input_method_composition_active { false };

    // https://html.spec.whatwg.org/multipage/document-sequences.html#is-closing
    bool m_closing { false };

    // https://html.spec.whatwg.org/multipage/document-sequences.html#delaying-load-events-mode
    bool m_is_delaying_load_events { false };
    Optional<DOM::DocumentLoadEventDelayer> m_container_document_load_event_delayer;

    NavigationObserver::NavigationObserversList m_navigation_observers;

    bool m_has_been_destroyed { false };

    MonotonicTime m_navigation_or_history_update_rate_limit_window_start { MonotonicTime::now_coarse() };
    u32 m_navigation_or_history_updates_in_rate_limit_window { 0 };
    bool m_navigation_or_history_update_rate_limit_held_for_testing { false };
    GC::Ptr<WindowProxy> m_window_proxy_after_unload;
    GC::Ptr<RemoteNavigable> m_provisional_for;

    ReplicatedContainerState m_root_container_state;

    CSSPixelSize m_viewport_size;
    Optional<CSSPixelSize> m_viewport_size_held_for_rendering_update_in_flight;
    Optional<CSSPixelRect> m_viewport_intersection;
    CSSPixelPoint m_viewport_scroll_offset;
    struct PendingPersistedStateRestoration {
        GC::Weak<DOM::Document> document;
        CrossProcessId document_state_id;
        Utf16String navigation_api_key;
    };
    Optional<PendingPersistedStateRestoration> m_pending_persisted_state_restoration;

    Web::EventHandler m_event_handler;

    bool m_has_session_history_entry_and_ready_for_navigation { false };

    Vector<NavigationParkedForPopulation> m_navigations_parked_for_population;

    // The navigation IDs of javascript: URL navigations whose navigate to a javascript: URL task is queued.
    Vector<Utf16String> m_queued_javascript_url_navigations;

    bool m_is_svg_page { false };
    bool m_stats_ancestors_displayed { false };
    bool m_needs_repaint { true };
    bool m_needs_to_record_display_list { true };

    OwnPtr<RecordingInFlight> m_recording_in_flight;

    bool m_should_show_line_box_borders { false };
    bool m_force_dark_enabled { false };
    bool m_force_dark_default { false };
    HashMap<String, bool> m_force_dark_per_host;
    i32 m_force_dark_foreground_threshold { default_force_dark_foreground_threshold };
    i32 m_force_dark_background_threshold { default_force_dark_background_threshold };
    bool m_should_show_caret_hit_test_debug_overlay { false };
    // The navigable's presenter, which what presents a frame of it beside the event loop shares, and how many frames a
    // rendering update committed with it.
    NonnullOwnPtr<Compositor::NavigablePresenter> m_presenter { make<Compositor::NavigablePresenter>() };
    u64 m_committed_generation { 0 };
    OwnPtr<Compositor::CompositorContextHandle> m_compositor_context;
    RefPtr<Core::Timer> m_async_scroll_hover_update_timer;
    Vector<ScrollSequence> m_scroll_sequences;
    u64 m_last_scroll_move_ordinal { 0 };
    RefPtr<Core::Timer> m_user_scroll_gesture_input_timer;
    OwnPtr<UserScrollGestureHold> m_compositor_user_scroll_gesture_hold;
    OwnPtr<UserScrollGestureHold> m_wheel_user_scroll_gesture_hold;
    RefPtr<Core::Timer> m_wheel_user_scroll_gesture_hold_expiry_timer;
    HashMap<Web::AsyncScrollNodeStableID, size_t> m_user_scroll_gesture_hold_counts;
    UserScrollGestureHold* m_user_scroll_gesture_hold_of_current_input { nullptr };
    Optional<Web::AsyncScrollNodeStableID> m_compositor_wheel_latched_scroller;
    bool m_scroll_sequences_may_have_completed { false };
    Compositing::SnapSelectionStrategy::Type m_user_scroll_input_intent { Compositing::SnapSelectionStrategy::Type::EndPosition };
    bool m_user_scroll_gesture_travels_under_momentum { false };
    bool m_is_re_snapping_scroll_containers { false };

    struct PendingAsyncScrollOperation {
        Compositing::AsyncScrollOperationID operation_id { 0 };
        ScrollPromises promises;
        Optional<Web::AsyncScrollNodeStableID> stable_node_id;
        Optional<CSSPixelPoint> destination_scroll_offset;
        ScrollTrigger trigger { ScrollTrigger::Programmatic };
        Compositing::ScrollAnimationKind animation_kind { Compositing::ScrollAnimationKind::SmoothScroll };
    };
    Vector<PendingAsyncScrollOperation> m_pending_async_scroll_operations;
    // The operations whose wait is expected to begin, and whether each has ended already.
    HashMap<Compositing::AsyncScrollOperationID, bool> m_async_scroll_operations_with_expected_wait;
    // A script's instant scroll, which ends once the compositor answers its request with where the box went.
    struct InstantScrollAwaitingAnswer {
        Web::AsyncScrollNodeStableID stable_node_id;
        u64 request_id { 0 };
        GC::Ref<WebIDL::Promise> promise;
    };
    Vector<InstantScrollAwaitingAnswer> m_instant_scrolls_awaiting_answers;
    void finish_instant_scrolls_answered_by(Compositing::AppliedScrollRequest const&);
    // The registry entry of an operation, whether the scroll was registered when it was started or is first heard of
    // from the compositor's report of it.
    PendingAsyncScrollOperation& ensure_pending_async_scroll_operation(Compositing::AsyncScrollOperationID);
    // The scrolls this navigable asks the compositor for, per scrolling box: the request still to go with the next frame,
    // and the id of the last request made, which the compositor's reports of the box are older than until it applies it.
    struct ScrollRequestState {
        u64 last_request_id { 0 };
        Optional<Compositing::ScrollRequest> unsent_request;
    };
    HashMap<Web::AsyncScrollNodeStableID, ScrollRequestState> m_scroll_request_states;
    u64 m_last_scroll_request_id { 0 };
    Compositing::AsyncScrollOperationID m_last_requested_operation_id { Compositing::first_operation_id_the_main_thread_requests };
    // How many times the compositor reported having scrolled each box for its own user input.
    HashMap<Web::AsyncScrollNodeStableID, u64> m_compositor_user_input_scroll_counts;
    u64 m_compositor_context_user_input_scroll_count { 0 };
    // Set while this navigable changes an offset it asks for in a request of its own making, or takes the compositor's,
    // which it asks for nothing about.
    Compositing::ScrollRequest& unsent_scroll_request_for(Web::AsyncScrollNodeStableID);
    u64 last_scroll_request_id_for(Web::AsyncScrollNodeStableID) const;
    void request_scroll_jump(Web::AsyncScrollNodeStableID, ScrollTrigger);
    void request_relative_scroll(Web::AsyncScrollNodeStableID, CSSPixelPoint displacement, ScrollTrigger);
    void request_viewport_scroll_by_a_distance(CSSPixelPoint displacement, double visual_viewport_max_x, double visual_viewport_max_y, ScrollTrigger);
    void request_smooth_scroll(Web::AsyncScrollNodeStableID, Compositing::RequestedSmoothScroll);
    void request_abort_of_smooth_scroll(Web::AsyncScrollNodeStableID);
    void drop_unsent_smooth_scroll(Compositing::ScrollRequest&);
    Vector<Compositing::ScrollRequest> take_unsent_scroll_requests();
    void give_back_unsent_scroll_requests(Vector<Compositing::ScrollRequest>);

    struct MainThreadSmoothScroll {
        Web::AsyncScrollNodeStableID stable_node_id;
        Compositing::SmoothScrollAnimation animation;
        MonotonicTime last_tick;
        AK::Duration elapsed;
        CSSPixelPoint destination_scroll_offset;
        ScrollPromises promises;
        ScrollTrigger trigger { ScrollTrigger::Programmatic };
    };
    Vector<MainThreadSmoothScroll> m_main_thread_smooth_scrolls;

    // A scroll taken out of the lists of scrolls in progress, which visit_edges() traces, to be reported. Reporting a
    // scroll allocates, so its promises stay rooted until it is reported.
    struct FinishedScroll {
        GC::RootVector<GC::Ref<WebIDL::Promise>> promises;
    };
    static FinishedScroll finished_scroll(PendingAsyncScrollOperation const&);
    static FinishedScroll finished_scroll(MainThreadSmoothScroll const&);
};

// Held user input, such as a pressed key or a scrollbar thumb the compositor drags, keeps the gesture of each box it
// holds going until it is released.
class WEB_API UserScrollGestureHold {
    AK_MAKE_NONCOPYABLE(UserScrollGestureHold);
    AK_MAKE_NONMOVABLE(UserScrollGestureHold);

public:
    AK_ALLOC_WITH_KMALLOC;

    // Whether the held input ends the momentum scrolling a box it scrolls, as a key does.
    enum class TakesOverMomentum {
        No,
        Yes,
    };
    explicit UserScrollGestureHold(LocalNavigable&, TakesOverMomentum = TakesOverMomentum::No);
    ~UserScrollGestureHold();

    void hold(Web::AsyncScrollNodeStableID);
    void release(Web::AsyncScrollNodeStableID);
    ReadonlySpan<Web::AsyncScrollNodeStableID> held_boxes() const { return m_held_boxes; }
    bool takes_over_momentum() const { return m_takes_over_momentum == TakesOverMomentum::Yes; }

private:
    GC::Weak<LocalNavigable> m_navigable;
    TakesOverMomentum m_takes_over_momentum { TakesOverMomentum::No };
    Vector<Web::AsyncScrollNodeStableID, 1> m_held_boxes;
};

// AD-HOC: The Document a navigation creates once the document it replaces is unloaded, as what it is created from.
//         What the steps before then read of the Document is read from there.
class DocumentToCreate final : public GC::Cell {
    GC_CELL(DocumentToCreate, GC::Cell);
    GC_DECLARE_ALLOCATOR(DocumentToCreate);

public:
    using LoadSteps = GC::Function<GC::Ref<DOM::Document>(NavigationParams const&)>;

    static GC::Ref<DocumentToCreate> create(GC::Ref<NavigationParams>, GC::Ref<LoadSteps>, Optional<URL::Origin> origin = {});

    URL::Origin origin() const;
    bool replaces_response_origin() const { return m_replaces_response_origin; }
    URL::URL url() const;
    CrossProcessId id() const;
    EnvironmentId const& environment_id() const;

    bool takes_over_window_of(DOM::Document const&) const;

    GC::Ref<DOM::Document> create_document();
    void discard();

private:
    DocumentToCreate(GC::Ref<NavigationParams>, GC::Ref<LoadSteps>, Optional<URL::Origin>);

    virtual void visit_edges(Cell::Visitor&) override;

    // Null once the document is created or discarded, so that what it was created from is released.
    GC::Ptr<NavigationParams> m_navigation_params;
    GC::Ptr<LoadSteps> m_load_steps;
    bool m_replaces_response_origin { false };
    // Creating the document moves the id out of the reserved environment.
    EnvironmentId m_environment_id;
};

struct PopulateSessionHistoryEntryDocumentOutput final : public JS::Cell {
    GC_CELL(PopulateSessionHistoryEntryDocumentOutput, JS::Cell);
    GC_DECLARE_ALLOCATOR(PopulateSessionHistoryEntryDocumentOutput);

public:
    GC::Ptr<DocumentToCreate> document_to_create;

    LocalNavigable::NavigationParamsVariant navigation_params { LocalNavigable::NullOrError {} };
    bool save_extra_document_state = true;
    bool download_handled = false;

    Optional<URL::URL> redirected_url;
    bool redirect_replaced_fragment { false };
    Optional<StorageSerializationRecord> classic_history_api_state;
    RefPtr<DocumentState> replacement_document_state;
    bool resource_cleared = false;
    Optional<HTTP::Cookie::SameSiteStatus> navigation_same_site_status;
    Optional<URL::Origin> inline_content_origin;
    Optional<URL::Origin> pdf_viewer_origin;
    Optional<CrossProcessId> document_id;

    void apply_to(NonnullRefPtr<SessionHistoryEntry> entry);

private:
    virtual void visit_edges(Cell::Visitor&) override;
};

WEB_API GC::WeakHashSet<LocalNavigable>& all_local_navigables();
WEB_API GC::Ptr<LocalNavigable> local_navigable_with_id(CrossProcessId);

bool navigation_must_be_a_replace(URL::URL const& url, DOM::Document const& document);
void finalize_a_cross_document_navigation(GC::Ref<LocalNavigable>, HistoryHandlingBehavior, UserNavigationInvolvement, NonnullRefPtr<SessionHistoryEntry>, GC::Ptr<DocumentToCreate> pending_document, Utf16String navigation_id);

WEB_API void check_if_unloading_is_canceled(Page&, Vector<GC::Root<LocalNavigable>> navigables_that_need_before_unload, GC::Ptr<LocalTraversableNavigable> owner, GC::Ptr<LocalTraversableNavigable> traversable, RefPtr<SessionHistoryEntry> target_entry, Optional<UserNavigationInvolvement> user_involvement_for_navigate_events, UnloadPromptShown, GC::Ref<GC::Function<void(CheckIfUnloadingIsCanceledResult, UnloadPromptShown)>> callback);
void perform_url_and_history_update_steps(DOM::Document& document, URL::URL new_url, Optional<StorageSerializationRecord> = {}, HistoryHandlingBehavior history_handling = HistoryHandlingBehavior::Replace);

}
