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
class PendingDocument;

// https://html.spec.whatwg.org/multipage/document-sequences.html#navigable
// What the scrolls of a navigable have to do, which the cell of them keeps current. Laid out as ScrollingWork in
// Bindings/Rust/src/html/navigable_scrolling/mod.rs.
struct ScrollingWork {
    enum Flag : u16 {
        RunsScrollsForRenderingUpdate = 1 << 0,
        AdoptsEveryUpdate = 1 << 1,
        SnapsGesturesAfterLayout = 1 << 2,
        HasUnsentScrollRequests = 1 << 3,
        HasUserScrollGesture = 1 << 4,
        HasUserScrollInFlight = 1 << 5,
        HasWheelUserScrollGestureHold = 1 << 6,
        HasHeldScrollKey = 1 << 7,
        HasAutoScroll = 1 << 8,
        HasMiddleButtonScroll = 1 << 9,
        MiddleButtonScrollLeftDeadZone = 1 << 10,
    };
    u16 flags;
    u32 held_scroll_key;
    u64 compositor_user_input_scroll_count;
    bool has_wheel_latched_scroller;
    Web::AsyncScrollNodeStableID wheel_latched_scroller;
    CSSPixelPoint middle_button_scroll_origin;
};

class WEB_API LocalNavigable : public Navigable {
    GC_CELL(LocalNavigable, Navigable);
    GC_DECLARE_ALLOCATOR(LocalNavigable);

public:
    virtual ~LocalNavigable() override;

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
    void set_natural_size_of_active_document_for_remote_container(CSS::SizeWithAspectRatio const&);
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

    void inform_the_navigation_api_about_aborting_navigation();

    enum class Traversal {
        Tag
    };

    Variant<Empty, Traversal, Utf16String> ongoing_navigation() const { return m_ongoing_navigation; }
    void set_ongoing_navigation(Variant<Empty, Traversal, Utf16String> ongoing_navigation);
    void set_ongoing_navigation_without_informing_navigation_api(Variant<Empty, Traversal, Utf16String> ongoing_navigation);
    // Sets the ongoing navigation to null, and tells the UI process of a navigation ID that this stops.
    void stop_ongoing_navigation();
    void clear_ongoing_history_traversal();

    void navigation_ended(Utf16String const& navigation_id);
    // The navigation keeps delaying load events while it is the ongoing navigation.
    void navigation_params_creation_started(Utf16String const& navigation_id);
    void adopt_navigation_started_in_ui_process(Utf16String navigation_id);
    void adopt_navigation_held_in_ui_process(Utf16String navigation_id);
    bool is_superseded_by_newer_navigation(Utf16String const& navigation_id) const;
    void navigate_to_a_javascript_url_from_ui_process(URL::URL const&, HistoryHandlingBehavior, URL::Origin const& initiator_origin, NavigationSourceSnapshot const&, UserNavigationInvolvement, ContentSecurityPolicy::Directives::Directive::NavigationType csp_navigation_type, Utf16String navigation_id);
    void navigate_to_a_fragment(URL::URL const&, HistoryHandlingBehavior, UserNavigationInvolvement, GC::Ptr<DOM::Element> source_element, Optional<StorageSerializationRecord> navigation_api_state, Utf16String navigation_id, GC::Ptr<NavigationAPIMethodTracker> api_method_tracker, Optional<URL::Origin> initiator_origin);
    void deliver_posted_message_from_another_process(MessageDescriptor);
    bool take_text_directive_user_activation();
    void run_navigation_unload_check(Utf16String const& navigation_id, UnloadPromptShown, GC::Ref<GC::Function<void(bool)>> completion_steps);
    void continue_navigation_at_population(NavigationPopulation);

    // Steps 5 on of attempt to populate the history entry's document, for the navigation params the UI process created
    // for the request. Runs no completion steps if this process cannot take the navigation params.
    // The document whose window a population reuses must still be active, with the same environment.
    bool can_reuse_window_for_population(NavigationPopulation const&) const;
    ErrorOr<GC::Ptr<PendingDocument>> prepare_navigation_population(NavigationPopulation);

    GC::Ptr<PendingDocument> evaluate_javascript_url(URL::URL const&, URL::Origin const& new_document_origin, Utf16String navigation_id);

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
    void clamp_viewport_scroll_offset();
    // The viewport's part of storing a scroll offset of it, which answers whether the offset moved the viewport.
    bool store_viewport_scroll_offset(DOM::Document&, CSSPixelPoint);
    void decode_images_of_shown_documents_at_sizes_drawn();
    bool store_scroll_offset(Web::AsyncScrollNodeStableID, CSSPixelPoint, Painting::CompositorScrollRequest);
    // The scrolls of the boxes of this navigable, a cell of Bindings/Rust/src/html/navigable_scrolling.
    GC::ForeignCell& scrolling();
    bool has_scrolling_work(ScrollingWork::Flag flag) const { return m_scrolling_work && (m_scrolling_work->flags & flag); }
    bool holds_scroll_key(u32 key) const { return has_scrolling_work(ScrollingWork::HasHeldScrollKey) && m_scrolling_work->held_scroll_key == key; }
    void release_held_scroll_key();
    Optional<CSSPixelPoint> middle_button_scroll_origin() const
    {
        if (!has_scrolling_work(ScrollingWork::HasMiddleButtonScroll))
            return {};
        return m_scrolling_work->middle_button_scroll_origin;
    }
    u64 compositor_user_input_scroll_count() const { return m_scrolling_work ? m_scrolling_work->compositor_user_input_scroll_count : 0; }
    Optional<Web::AsyncScrollNodeStableID> wheel_latched_scroller() const
    {
        if (!m_scrolling_work || !m_scrolling_work->has_wheel_latched_scroller)
            return {};
        return m_scrolling_work->wheel_latched_scroller;
    }
    void adopt_pending_async_scroll_offsets(Compositing::AsyncScrollUpdateFreshness = Compositing::AsyncScrollUpdateFreshness::Pushed);
    void run_scrolls_for_rendering_update();
    void note_wheel_event(bool notes_phase, Web::ScrollGesturePhase, Compositing::SnapSelectionStrategy::Type intent);

    // https://html.spec.whatwg.org/multipage/webappapis.html#rendering-opportunity
    [[nodiscard]] bool has_a_rendering_opportunity() const;

    Utf16String selected_text() const;
    Utf16String selected_html_for_clipboard() const;
    void copy_selection();
    void cut_selection();
    void select_all();
    void paste(Utf16View);
    void paste_from_clipboard(Vector<Clipboard::SystemClipboardItem>);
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

    // Paints the frame of the screenshot the Browser asked for, which is of the area of the given size whose top left
    // corner is at origin, in device pixels from the viewport's. Calls the callback once the frame has been named to the
    // compositor, or once it won't be, which the Browser is told of.
    void render_screenshot(Compositing::ScreenshotRequestId, Gfx::IntSize, PaintConfig, Function<void(Compositor::ScreenshotResult)>&& callback, Gfx::IntPoint origin = {});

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
    void set_needs_to_record_display_list()
    {
        m_needs_to_record_display_list = true;
        invalidate_cached_background_darkness();
    }
    void invalidate_cached_background_darkness() { m_cached_document_is_already_dark = {}; }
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
    // The scale the compositor rasters the navigable at where another navigable draws it, once it reported one.
    Optional<double> raster_scale_of_embedding() const { return m_raster_scale_of_embedding; }
    void adopt_compositor_raster_scale_of_embedding(double raster_scale);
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

    void re_snap_scroll_containers_after_layout_change(Layout::BegunRead const& read);
    // The element whose scrollbar the compositor drags, or the element generating the pseudo-element whose scrollbar
    // it drags, as long as the box the compositor scrolls is still there.
    DOM::Element* element_whose_scrollbar_is_dragged_by_compositor(Layout::BegunRead const& read, Web::ScrollbarDraggedByCompositor const&);
    // Returns false if the scroller is not in this navigable's active document.
    bool set_overlay_scrollbar_hidden(Web::AsyncScrollNodeStableID, bool vertical, bool hidden);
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
    // The hooks of the scrolls in Rust store scroll offsets and ask for repaints as the navigable does.
    friend struct NavigableScrollingHooks;
    static Badge<LocalNavigable> scrolling_hooks_badge() { return {}; }

    struct ScreenshotFrame {
        Compositing::ScreenshotRequestId request_id;
        Gfx::IntSize size;
        PaintConfig paint_config;
        Gfx::IntPoint origin;
    };
    void render_screenshot_frame(ScreenshotFrame, Function<void(Compositor::ScreenshotResult)>);
    void commit_screenshot_frame(ScreenshotFrame const&, Function<void(Compositor::ScreenshotResult)>);
    void render_screenshot_frame_once_compositor_reconnects(ScreenshotFrame const&, Function<void(Compositor::ScreenshotResult)>);
    static void fail_screenshot_frame(Page&, Compositing::ScreenshotRequestId, Function<void(Compositor::ScreenshotResult)>);
    void record_rendering_invalidation();

    // A rendering update's recording that flies beside the event loop, with what its frame is finished with.
    struct RecordingInFlight;

    Compositor::FlightPresentation take_presentation(Compositor::SealedPresentation);
    void commit_unrecorded_frame(Layout::BegunRead const&, DOM::Document&, Compositor::SealedPresentation);
    Compositor::SealedPresentation seal_presentation(Layout::BegunRead const&, DOM::Document&, PaintConfig const&, bool records_display_list);
    void finish_recording_in_flight(RecordingInFlight&, Layout::RustFFI::FfiRecordingLanding, bool presented_other_scroll_offsets);

    Optional<CSSPixelRect> to_local_root_viewport_rect(CSSPixelRect);

    // A navigation the UI process is to continue: it checks unloading, then creates the navigation params.
    struct NavigationParkedForPopulation {
        Utf16String navigation_id;
    };

    void begin_navigation(PreparedNavigation);
    virtual WebIDL::ExceptionOr<void> continue_navigation_in_active_document_agent(PreparedNavigation) override;
    void park_navigation_for_population(Utf16String navigation_id);
    void clear_parked_navigations();
    Optional<NavigationParkedForPopulation> take_navigation_parked_for_population(Utf16String const& navigation_id);
    void navigate_to_a_javascript_url(NonnullRefPtr<Fetch::Infrastructure::Request>, HistoryHandlingBehavior, URL::Origin const& initiator_origin, UserNavigationInvolvement, ContentSecurityPolicy::Directives::Directive::NavigationType csp_navigation_type, InitialInsertion, Utf16String navigation_id);

    void reset_cursor_blink_cycle();

    void clear_parent_compositor_context();
    void destroy_compositor_context();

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
    bool dispatch_input_method_replacement_events(DOM::Document&, DOM::Node const* target, Utf16View text);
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
    CSS::SizeWithAspectRatio m_natural_size_of_active_document;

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
    mutable Optional<bool> m_cached_document_is_already_dark;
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
    Optional<double> m_raster_scale_of_embedding;
    GC::Ptr<GC::ForeignCell> m_scrolling;
    ScrollingWork const* m_scrolling_work { nullptr };
    bool m_is_re_snapping_scroll_containers { false };
};

extern "C" {

// Defined in Bindings/Rust/src/html/navigable_scrolling/exports.rs.
GC::ForeignCell* web_navigable_scrolling_create(LocalNavigable&, DOM::Document* active_document, GC::ForeignCell* visual_viewport, ScrollingWork const** work);
void web_navigable_scrolling_set_active_document(GC::ForeignCell&, DOM::Document*, GC::ForeignCell* visual_viewport);
bool web_navigable_scrolling_store_scroll_offset(GC::ForeignCell&, Web::AsyncScrollNodeStableID, CSSPixelPoint, Painting::CompositorScrollRequest);
void web_navigable_scrolling_did_store_viewport_scroll_offset(GC::ForeignCell&, Web::AsyncScrollNodeStableID, Painting::CompositorScrollRequest, bool moved);
bool web_navigable_scrolling_re_snap(GC::ForeignCell&, DOM::Document&, u32 slot, DOM::Node const* focused_node, DOM::Element const* targeted_element);
void web_navigable_scrolling_extend_user_scroll_gesture_of(GC::ForeignCell&, Web::AsyncScrollNodeStableID);
void web_navigable_scrolling_note_user_scroll_gesture_phase(GC::ForeignCell&, Web::ScrollGesturePhase);
void web_navigable_scrolling_did_handle_wheel_event(GC::ForeignCell&, bool gesture_lasts_until_fingers_lift);
void web_navigable_scrolling_note_wheel_step_let_through(GC::ForeignCell&, Web::AsyncScrollNodeStableID const* scroll_chain, u64* last_scroll_request_ids, size_t count);
void web_navigable_scrolling_follow_async_scroll_operation(GC::ForeignCell&, Compositing::AsyncScrollOperationID, GC::ForeignCell* followed_before, Compositing::AsyncScrollOperationID followed_operation_id);
void web_navigable_scrolling_wait_for_async_scroll_operation(GC::ForeignCell&, Compositing::AsyncScrollOperationID, WebIDL::Promise*, bool navigable_is_gone);
void web_navigable_scrolling_wait_for_wheel_scrolls(GC::ForeignCell&, void* receiver, void (*append)(void*, WebIDL::Promise*));
void web_navigable_scrolling_snap_user_scroll_gestures_that_awaited_layout(GC::ForeignCell&);
bool web_navigable_scrolling_leave_hover_update_to_end_of_user_scroll(GC::ForeignCell&);
enum class ScrollingTeardown : u8 {
    HoverUpdate,
    Destroyed,
    RemovedFromAllLocalNavigables,
    DocumentReplaced,
    CompositorProcessReconnected,
    HeldScrollKey,
    AutoScroll,
    MiddleButtonScroll,
};
void web_navigable_scrolling_tear_down(GC::ForeignCell&, ScrollingTeardown);
void web_navigable_scrolling_take_unsent_scroll_requests(GC::ForeignCell&, u8 const** bytes, size_t* size);
void web_navigable_scrolling_give_back_unsent_scroll_requests(GC::ForeignCell&, u8 const*, size_t);
// Performs a scroll of the element, or of the viewport for none.
WebIDL::Promise* web_navigable_scrolling_perform_a_scroll(GC::ForeignCell&, DOM::Element*, i64 element_id, CSSPixelPoint position, Bindings::ScrollBehavior, bool has_relative_displacement, CSSPixelPoint relative_displacement);
// The default action of a key that scrolls, a DOM::RustFFI::KeyScroll, from the scroll target.
void web_navigable_scrolling_scroll_for_key(GC::ForeignCell&, DOM::Document&, DOM::Node const* scroll_target, u32 key, u8 scroll);
void web_navigable_scrolling_scroll_by_wheel_step(GC::ForeignCell&, DOM::Document&, u32 slot, double delta_x, double delta_y, bool& performed_default_action);
void web_navigable_scrolling_start_auto_scroll(GC::ForeignCell&, DOM::Document&, u32 caret_slot);
// Moves `mouse` to where the pointer of the selection the auto scroll scrolls for goes.
void web_navigable_scrolling_move_auto_scroll_pointer(GC::ForeignCell&, CSSPixelPoint* mouse);
bool web_navigable_scrolling_auto_scroll_scrollport(GC::ForeignCell&, CSSPixelRect*);
// Runs a tick of the auto scroll and the middle button scroll, and answers whether to extend the selection to
// `selection_point` after the auto scroll scrolled.
bool web_navigable_scrolling_run_auto_scrolls(GC::ForeignCell&, double frame_timestamp, bool is_handling_mouse_selection, CSSPixelPoint* selection_point);
bool web_navigable_scrolling_start_middle_button_scroll(GC::ForeignCell&, DOM::Document&, u32 hit_slot, CSSPixelPoint const* origin, CSSPixelPoint const* screen_origin);
void web_navigable_scrolling_move_middle_button_scroll_pointer(GC::ForeignCell&, CSSPixelPoint const* screen_position);
enum class VisualViewportZoom : u8 {
    Reset,
    ByPinch,
};
void web_navigable_scrolling_zoom_visual_viewport(GC::ForeignCell&, VisualViewportZoom, CSSPixelPoint position, double scale_delta);
}

// A fresh window can own its Document during population. A reused initial window stays associated
// with its displayed document until unload finishes.
class PendingDocument final : public GC::Cell {
    GC_CELL(PendingDocument, GC::Cell);
    GC_DECLARE_ALLOCATOR(PendingDocument);

public:
    using LoadSteps = GC::Function<void(GC::Ref<DOM::Document>, NavigationParams const&)>;

    static GC::Ref<PendingDocument> create(GC::Ref<NavigationParams>, DocumentLoadingAlgorithm, Utf16FlyString content_type, GC::Ref<LoadSteps>, GC::Ptr<Fetch::Infrastructure::ResponseView> response_to_load = {});

    URL::Origin origin() const;
    CrossProcessId id() const;
    EnvironmentId const& environment_id() const;
    ReferrerPolicy::ReferrerPolicy iframe_element_referrer_policy() const;

    bool takes_over_window_of(DOM::Document const&) const;

    GC::Ptr<DOM::Document> document() const { return m_document; }
    GC::Ref<DOM::Document> take_document_for_activation();
    void discard();

private:
    PendingDocument(GC::Ref<NavigationParams>, DocumentLoadingAlgorithm, Utf16FlyString content_type, GC::Ref<LoadSteps>, GC::Ref<Fetch::Infrastructure::ResponseView>);

    virtual void visit_edges(Cell::Visitor&) override;

    // Null once the document is created or discarded, so that what it was created from is released.
    GC::Ptr<NavigationParams> m_navigation_params;
    void initialize_document();
    GC::Ptr<DOM::Document> m_document;
    DocumentLoadingAlgorithm m_algorithm;
    Utf16FlyString m_content_type;
    GC::Ptr<LoadSteps> m_load_steps;
    GC::Ptr<Fetch::Infrastructure::ResponseView> m_response_to_load;
};

void apply_history_entry_updates(SessionHistoryEntry&, HistoryEntryUpdates const&);

WEB_API GC::WeakHashSet<LocalNavigable>& all_local_navigables();
WEB_API GC::Ptr<LocalNavigable> local_navigable_with_id(CrossProcessId);

bool navigation_must_be_a_replace(URL::URL const& url, DOM::Document const& document);
void finalize_a_cross_document_navigation(GC::Ref<LocalNavigable>, UserNavigationInvolvement, RefPtr<SessionHistoryEntry>, GC::Ptr<PendingDocument> pending_document, Utf16String navigation_id, bool is_javascript_url = false);

WEB_API void check_if_unloading_is_canceled(Page&, Vector<GC::Root<LocalNavigable>> navigables_that_need_before_unload, GC::Ptr<LocalTraversableNavigable> owner, GC::Ptr<LocalTraversableNavigable> traversable, RefPtr<SessionHistoryEntry> target_entry, Optional<UserNavigationInvolvement> user_involvement_for_navigate_events, UnloadPromptShown, GC::Ref<GC::Function<void(CheckIfUnloadingIsCanceledResult, UnloadPromptShown)>> callback);
void perform_url_and_history_update_steps(DOM::Document& document, URL::URL new_url, Optional<StorageSerializationRecord> = {}, HistoryHandlingBehavior history_handling = HistoryHandlingBehavior::Replace, SameDocumentNavigationKind = SameDocumentNavigationKind::URLAndHistoryUpdate);

}
