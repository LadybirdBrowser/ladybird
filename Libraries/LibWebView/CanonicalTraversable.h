/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AnyOf.h>
#include <AK/ByteString.h>
#include <AK/Function.h>
#include <AK/HashFunctions.h>
#include <AK/HashMap.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/String.h>
#include <AK/StringView.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <AK/WeakPtr.h>
#include <LibWebCommon/Bindings/Navigation.h>
#include <LibWebCommon/HTML/HistoryOperation.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebCommon/HTML/VisibilityState.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebView/ApplyHistoryStep.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/Export.h>
#include <LibWebView/SessionHistory.h>
#include <LibWebView/SessionHistoryTraversalQueue.h>
#include <LibWebView/WebContentPage.h>

namespace WebView {

class ResponsivenessWatch;

enum class BypassCache : bool {
    No,
    Yes,
};

class WEBVIEW_API CanonicalTraversable final : public CanonicalNavigable {
    friend class ApplyHistoryStep;

public:
    CanonicalTraversable(Web::HTML::CrossProcessId id, NonnullRefPtr<CanonicalSessionHistoryEntry> initial_history_entry);
    virtual ~CanonicalTraversable() override;

    virtual bool is_top_level_traversable() const override { return true; }

    struct BrowserHistoryTraversalDiagnostic {
        enum class Stage : u8 {
            ApplyingInWebContent,
            CheckingCancelation,
        };

        i32 target_step { 0 };
        size_t target_step_index { 0 };
        bool changes_top_level_entry { false };
        Stage stage { Stage::ApplyingInWebContent };
    };

    struct ReloadRequest {
        struct Document {
            Web::HTML::CrossProcessId id;
            // The URL of its entry when it asked for the reload itself.
            Optional<URL::URL> entry_url;
        };
        // The document that asked for the reload, or that the user asked to reload with a key.
        Optional<Document> document;
        bool bypasses_cache { false };
    };

    // A traversal that the traverse navigate event fired at the page's active window paused.
    struct PausedTraversal {
        Web::HTML::CrossProcessId check_id;
        // NB: Only compared, never dereferenced: it is cleared as the page is lost.
        WebContentPage const* page { nullptr };
        i32 target_step { 0 };
        Web::HTML::UserNavigationInvolvement user_involvement { Web::HTML::UserNavigationInvolvement::None };
        bool from_browser_ui { false };
        // The index of the step that the traversal leaves, set once it resumes.
        size_t previous_step_index { 0 };
    };
    void pause_traversal_for_testing(PausedTraversal paused_traversal) { m_paused_traversals.set(paused_traversal.check_id, paused_traversal); }
    void append_synchronous_navigation_steps_for_testing(Web::HTML::CrossProcessId target_navigable, SessionHistoryTraversalSteps steps)
    {
        m_history_traversal_queue.append_session_history_synchronous_navigation_steps(target_navigable, nullptr, move(steps));
    }

    // Apply-the-history-step coordination. Operations serialize on the traversable's session history traversal
    // queue; the algorithm runs here and dispatches its per-navigable jobs to the processes hosting the documents.
    void enqueue_history_operation(Web::HTML::CrossProcessId operation_id, Web::HistoryOperationParameters, RefPtr<WebContentPage> requesting_page, Optional<ReloadRequest> = {});
    // Appends plain algorithm steps; a requested traversal defers its target resolution to its queued position, the
    // way the specification's queued steps do, and then starts its operation at that position.
    void append_history_queue_steps(SessionHistoryTraversalSteps);
    bool has_pending_history_steps() const { return m_running_traversal || has_run_outside_the_queue() || m_history_traversal_queue.is_running_steps() || !m_history_traversal_queue.is_empty(); }
    u64 next_sequence_number() { return m_next_sequence_number++; }
    void abandon_history_operations();
    bool has_unactivated_load() const;
    void end_earlier_traversals();
    void drop_queued_script_traversals() { m_last_user_action = next_sequence_number(); }

    RefPtr<WebContentPage> page_hosting(CanonicalNavigable const&) const;

    void revoke_history_operation(WebContentPage& source_page, Web::HTML::CrossProcessId operation_id);
    bool is_waiting_for_beforeunload(WebContentPage const&, Web::HTML::CrossProcessId check_id) const;

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#checking-if-unloading-is-canceled
    Optional<Web::HTML::CrossProcessId> check_if_unloading_is_canceled(CanonicalNavigable&, Function<void(Web::HTML::CheckIfUnloadingIsCanceledResult)> on_complete, Optional<Utf16String> navigation_id = {});
    // Whether a document of the tab is checking if unloading is canceled, for a navigation, a history step or a close.
    bool is_checking_if_unloading_is_canceled() const { return !m_pending_beforeunload_checks.is_empty(); }
    using DialogReply = Variant<IPC::Reply<>, IPC::Reply<bool>, IPC::Reply<Optional<Utf16String>>>;
    // Whether a document of the tab shows a dialog, which blocks the whole tab.
    bool has_open_dialog() const { return m_dialog.has_value(); }
    void open_dialog(WebContentPage&, Web::PendingDialog, Utf16String const&, DialogReply, Optional<Web::HTML::CrossProcessId> check_id = {});
    void close_dialog(Web::PendingDialog, bool accepted = false, Optional<Utf16String> const& response = {}, Optional<Web::HTML::CrossProcessId> check_id = {});
    void close_top_level_traversable(bool prompt_to_unload);
    void definitely_close_top_level_traversable(bool prompt_to_unload);
    Vector<Web::HTML::CrossProcessId> active_document_ids() const;
    void request_close_preflight(Function<void(bool)>);
    void drop_close_checks();
    void run_webdriver_commands_waiting_for_a_document();
    // The history populations of the navigable whose navigation params the UI process fetches see each change of its
    // ongoing navigation.
    void ongoing_navigation_changed(CanonicalNavigable const&);
    void did_receive_child_navigable_unload_request(WebContentPage& source_page, Web::HTML::CrossProcessId navigable_id);

    void insert(NonnullRefPtr<WebContentPage> reporting_page, CanonicalNavigable& parent, Web::HTML::CrossProcessId frame_id, CanonicalNavigableContainer, Web::HTML::HostedNavigableState, NonnullRefPtr<CanonicalSessionHistoryEntry> active_session_history_entry, NonnullRefPtr<CanonicalDocument>, Web::HTML::CrossProcessId operation_id);
    void adopt_nested_history_for_created_child(CanonicalNavigable const& parent, CanonicalDocument const& container_document, Web::HTML::CrossProcessId child_navigable_id);
    Optional<CanonicalNavigable&> find(Web::HTML::CrossProcessId navigable_id);
    void save_session_history_entry_persisted_state(Badge<WebContentPage>, CanonicalNavigable& navigable, Web::HTML::SessionHistoryEntryPersistedState const& persisted_state) { update_session_history_entry_persisted_state(navigable, persisted_state); }
    Optional<CanonicalNavigable const&> find(Web::HTML::CrossProcessId navigable_id) const;
    void remove(CanonicalNavigable&, Optional<Web::HTML::CrossProcessId> parent_document_state_id = {});
    void remove_page(WebContentPage&);

    Vector<Web::HTML::RemoteNavigableDescriptor> remote_navigable_graph() const;

    void for_each_hosting_page(Function<void(WebContentPage&)> const&) const;
    void represent_group_in(WebContentClient&);
    void represent_group_everywhere();
    void give_stand_in_its_opener(WebContentPage&);
    void did_switch_browsing_context_group();
    bool is_representing_page(WebContentPage const& page) const
    {
        return any_of(m_representing_pages, [&](auto const& representing_page) { return representing_page.ptr() == &page; });
    }
    void forget_representing_page(WebContentPage&);
    void discard_representing_pages();
    void for_each_page_representing(CanonicalNavigable const&, Function<void(WebContentPage&)> const&) const;
    bool hosts(CanonicalNavigable const&, WebContentPage const&) const;
    bool represents(CanonicalNavigable const&, WebContentPage const&) const;
    bool page_hosts_any(WebContentPage const&) const;
    void stop_hosting_in_page(CanonicalNavigable&, NonnullRefPtr<WebContentPage>);
    void release_page_if_unused(NonnullRefPtr<WebContentPage>);
    void end_history_jobs(CanonicalNavigable const&, CanonicalDocument const* populated_document = nullptr);
    // A job that populated a document, which the hosting process then created with an origin of its own, goes on with
    // the document the UI process created in its place.

    Optional<ViewImplementation&> view() const;
    void set_view(Badge<ViewImplementation>, ViewImplementation&);
    RefPtr<WebContentPage> display_page() const;
    ErrorOr<NonnullRefPtr<WebContentPage>> obtain_page_to_host_traversable(RefPtr<WebContentClient> host);
    // A process holds one page per tab, with the tab's whole graph. Launches a process if given none.
    ErrorOr<NonnullRefPtr<WebContentPage>> obtain_page_for_navigable(CanonicalNavigable&, RefPtr<WebContentClient> host, Web::HTML::SessionHistoryEntryDescriptor current_entry, BrowsingSession&);
    void set_page_standing_in_for_lost_document(Badge<ViewImplementation>, NonnullRefPtr<WebContentPage>);
    bool has_page_standing_in_for_lost_document() const { return m_page_standing_in_for_lost_document; }
    void did_activate_document_in(Badge<CanonicalNavigable>, WebContentPage& host);
    void remove_child_navigables_of(CanonicalNavigable&, CanonicalDocument const&);
    void activate_next_document_of_lost_page(WebContentPage&);
    void did_lose_page(WebContentPage&, WebContentProcessLost);

    TraversableSessionHistory const& session_history() const { return m_session_history; }
    void did_replace_document_state_of(CanonicalSessionHistoryEntry const& entry) { m_session_history.did_replace_document_state_of(entry); }
    NonnullRefPtr<CanonicalSessionHistoryEntry> session_history_entry_for(CanonicalNavigable const&, Web::HTML::SameDocumentNavigationEntry const&) const;
    size_t effective_current_session_history_step_index() const;

    StorageJar& session_storage() { return *m_session_storage; }
    void clone_session_storage_from(CanonicalTraversable const&);

    // Fired after every canonical session-history mutation, once the history has reached its post-mutation state.
    Function<void()> on_session_history_changed;

    bool is_created_by_web_content() const { return m_is_created_by_web_content; }
    void set_is_created_by_web_content(bool value) { m_is_created_by_web_content = value; }

    Web::HTML::VisibilityState system_visibility_state() const { return m_system_visibility_state; }
    void set_system_visibility_state(Web::HTML::VisibilityState);

    bool has_system_focus() const { return m_has_system_focus; }
    void set_has_system_focus(bool, RefPtr<WebContentPage> requesting_page);

    bool has_user_attention() const;

    Optional<Web::HTML::CrossProcessId> const& focused_navigable_id() const { return m_focused_navigable_id; }
    void set_focused_navigable(CanonicalNavigable&, WebContentPage& requesting_page);
    RefPtr<WebContentPage> focused_navigable_host() const;
    Web::DevicePixelPoint focused_navigable_host_offset() const;
    Web::DevicePixelPoint local_root_offset(CanonicalNavigable const&) const;

    Optional<BrowserHistoryTraversalDiagnostic> browser_history_traversal_for_testing() const;
    // The entries of the synchronous navigations of a navigable whose finalization is queued.
    Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> queued_same_document_session_history_entries(CanonicalNavigable const&) const;
    ByteString queued_same_document_session_history_entries_for_debug() const;

    void reload(BypassCache, Optional<Utf16String> navigation_id = {}, Optional<Web::HTML::CrossProcessId> only_document = {});
    void stop_loading();
    static CanonicalTraversable& create_a_new_top_level_traversable(Web::HTML::CrossProcessId id, Optional<CanonicalNavigable&> opener, Web::HTML::SessionHistoryEntryDescriptor initial_history_entry, Web::HTML::CrossProcessId document_id, Optional<Web::HTML::EnvironmentId> environment_id = {}, Web::HTML::SandboxingFlagSet popup_sandboxing_flags = {});
    static CanonicalTraversable* traversable_containing(Web::HTML::CrossProcessId navigable_id);
    static CanonicalNavigable* navigable_with_active_browsing_context(CanonicalBrowsingContext const&);
    static void remove_from_user_agent_top_level_traversable_set(CanonicalTraversable&);
    bool update_session_history_entry_navigation_api_state(CanonicalNavigable&, Web::HTML::SessionHistoryEntryIdentity const&, Web::HTML::StorageSerializationRecord navigation_api_state);
    bool update_session_history_entry_scroll_restoration_mode(CanonicalNavigable&, Web::HTML::SessionHistoryEntryIdentity const&, Web::HTML::ScrollRestorationMode scroll_restoration_mode);
    void set_navigable_target_name(CanonicalNavigable&, Web::HTML::CrossProcessId document_id, Utf16String);
    Optional<ReloadRequest> prepare_to_reload(CanonicalNavigable const&, Web::HTML::SessionHistoryEntryIdentity const&, Optional<Web::HTML::StorageSerializationRecord> const& navigation_api_state);
    bool remove_nested_history(CanonicalNavigable const& parent_navigable, Web::HTML::CrossProcessId parent_document_state_id, Web::HTML::CrossProcessId child_navigable_id);
    void traverse_the_history_by_delta(int delta, Function<void()> on_ready = nullptr);
    void traverse_the_history_to_step(i32 step, Function<void()> on_ready = nullptr);
    void reconstruct_the_history_to_step(i32 step);
    ErrorOr<URL::URL> restore_session_history_from_ui_snapshot(SessionHistorySnapshot);
    void copy_session_history_from(CanonicalTraversable const&);
    void recover_from_web_content_process_crash();
    void reset_session_history_for_testing(Web::HTML::SessionHistoryEntryDescriptor);
    bool initialize_session_history_for_testing(Vector<Web::HTML::SessionHistoryEntryDescriptor>, Vector<i32> used_steps, size_t current_used_step_index);

    static StringView browser_history_traversal_stage_to_string(BrowserHistoryTraversalDiagnostic::Stage);

private:
    ViewImplementation* m_view { nullptr };
    void session_history_changed();
    void check_if_unloading_is_canceled(ApplyHistoryStep&, Vector<Web::HTML::CrossProcessId> navigables_that_need_before_unload, Function<void(Web::HTML::CheckIfUnloadingIsCanceledResult)> on_complete);
    void queue_navigation_api_state_clear_task(ApplyHistoryStep&, ChangingNavigable&);
    bool run_changing_navigable_history_step_job(ApplyHistoryStep&, ChangingNavigable&);
    bool update_nonchanging_navigable_history_step_state(ApplyHistoryStep&, Web::HTML::CrossProcessId navigable_id, Web::HTML::HistoryObjectLengthAndIndex);

    HistoryOperation* find_history_operation(Web::HTML::CrossProcessId operation_id);
    ApplyHistoryStep* find_history_step_run(Web::HTML::CrossProcessId operation_id);
    RefPtr<CanonicalNavigation> finalized_navigation(HistoryOperation const&) const;
    Optional<Utf16String> finalized_navigation_id(HistoryOperation const&, Web::HTML::CrossProcessId navigable_id) const;
    bool update_session_history_entry_persisted_state(CanonicalNavigable&, Web::HTML::SessionHistoryEntryPersistedState const&);
    void add_history_operation_completion_endpoint(HistoryOperation&, NonnullRefPtr<WebContentPage>);
    void did_fail_history_navigation_population(HistoryOperation&, ChangingNavigable&);
    void continue_history_navigation_population(Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, WebContentPage& job_page, RefPtr<WebContentPage> host);
    void send_changing_navigable_continuation_task(HistoryOperation&, ChangingNavigable&);
    void send_displayed_document_unload_task(HistoryOperation&, ChangingNavigable&);
    void deactivate_a_document_for_cross_document_navigation(HistoryOperation&, ChangingNavigable&);
    void did_activate_history_entry(HistoryOperation&, ChangingNavigable&, NonnullRefPtr<WebContentPage> source_page, Web::HTML::HostedNavigableState activated_navigable_state, RefPtr<NavigationLoader> population_loader);

    enum class UnloadReason : u8 {
        Navigation,
        ChildNavigableDestruction,
        TraversableClose,
    };
    void unload_a_document_and_its_descendants(CanonicalNavigable&, RefPtr<WebContentPage> continuing_endpoint, UnloadReason, Function<void()> queue_document_unload_task);
    void unload_the_documents_of_child_navigables(CanonicalNavigable const&, UnloadReason, Function<void()> after_child_navigable_unloads);
    void changing_navigable_job_did_not_reply(Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id);
    void did_receive_changing_navigable_history_job_ready(Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::ChangingNavigableHistoryStepJobDisposition, bool update_only);
    void did_receive_changing_navigable_history_job_reached_population(WebContentPage& source_page, Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Optional<Web::HTML::NavigationSourceSnapshot> active_document_source_snapshot_params);
    void did_receive_changing_navigable_continuation_applied(WebContentPage& source_page, Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Optional<Web::HTML::HostedNavigableState> activated_navigable_state, Optional<Web::HTML::SessionHistoryEntryPersistedState> previous_entry_persisted_state);
    void run_document_unload_task(RefPtr<WebContentPage>, Web::HTML::CrossProcessId navigable_id, UnloadReason, Web::HTML::StopHostingAfterUnload, Function<void()> after_unload);

    void stand_in_for_lost_document(CanonicalNavigable&);
    RefPtr<WebContentPage> page_hosting_or_closed_display_page(CanonicalNavigable const&) const;
    RefPtr<WebContentPage> changing_job_endpoint(CanonicalNavigable const&, CanonicalDocumentState const& target_document_state) const;
    NonnullRefPtr<WebContentPage> changing_job_endpoint(ChangingNavigable const&) const;
    void enqueue_history_operation(NonnullOwnPtr<HistoryOperation>);
    void watch_history_steps_ahead_of_close(HistoryOperation& close);
    bool finish_a_running_history_operation();
    HistoryOperation* register_history_operation(NonnullOwnPtr<HistoryOperation>);
    void run_history_operation_at_queue_position(HistoryOperation*, NonnullRefPtr<Core::Promise<Empty>>);
    void run_history_operation(HistoryOperation&);
    // A traversal or a reload runs in as many turns of the queue as it needs, and leaves the queue while it only loads.
    bool has_history_queue_turn(HistoryOperation const&) const;
    void end_history_queue_turn(HistoryOperation&);
    void append_history_queue_turn(HistoryOperation&);
    bool has_run_outside_the_queue() const;
    bool has_to_wait_for(SessionHistoryTraversalQueue::WaitFor) const;
    void traverse_the_history_by_a_delta_at_queue_position(HistoryOperation&, Web::TraverseByDeltaHistoryOperationParameters const&);
    void perform_a_navigation_api_traversal_at_queue_position(HistoryOperation&, Web::NavigationAPITraverseHistoryOperationParameters const&);
    void finalize_a_same_document_navigation(HistoryOperation&, Web::FinalizeSameDocumentNavigationHistoryOperationParameters const&);
    void create_a_new_child_navigable(HistoryOperation&, Web::HTML::CrossProcessId navigable_id);
    HistoryOperation& begin_browser_history_traversal(i32 target_step, bool check_for_cancelation, Function<void()> on_ready);
    HistoryOperation& enqueue_browser_history_traversal(i32 target_step, bool check_for_cancelation, Function<void()> on_ready = nullptr);
    void run_browser_history_traversal_at_queue_position(i32 target_step, bool check_for_cancelation, Function<void()> on_ready, NonnullRefPtr<Core::Promise<Empty>>);
    void did_attempt_to_populate_the_history_entry_document(WebContentPage& source_page, Web::FinalizeCrossDocumentNavigationHistoryOperationParameters const&);
    void navigate_to_a_javascript_url(WebContentPage& source_page, CanonicalNavigable&, CanonicalNavigation&, Web::FinalizeCrossDocumentNavigationHistoryOperationParameters const&);
    void finalize_a_cross_document_navigation(HistoryOperation&);
    void apply_history_step(HistoryOperation&, i32 step, bool check_for_cancelation, Optional<Web::HTML::CrossProcessId> initiator_to_check, Web::HTML::UserNavigationInvolvement, Optional<Web::Bindings::NavigationType>, Optional<Web::HTML::NavigationSourceSnapshot> source_snapshot_params = {});
    void apply_the_push_or_replace_history_step(HistoryOperation&, i32 step, Web::HTML::HistoryHandlingBehavior, Web::HTML::UserNavigationInvolvement);
    void apply_the_reload_history_step(HistoryOperation&, Web::ReloadHistoryOperationParameters const&);
    void apply_the_traverse_history_step(HistoryOperation&, i32 step, Optional<Web::HTML::NavigationSourceSnapshot>, Optional<Web::HTML::CrossProcessId> initiator_to_check, Web::HTML::UserNavigationInvolvement);
    void resume_applying_the_traverse_history_step(HistoryOperation&, i32 step, Web::HTML::UserNavigationInvolvement);
    void update_for_navigable_creation_or_destruction(HistoryOperation&);
    void finish_history_operation(Web::HTML::CrossProcessId operation_id, Web::HistoryOperationOutcome = {});
    void did_not_apply_reload(Web::HTML::CrossProcessId navigable_id, CanonicalSessionHistoryEntry* reloading_entry, Optional<Utf16String> const& navigation_id);
    Optional<Utf16String> reload_navigation_id(Web::HTML::CrossProcessId operation_id) const;

    Optional<i32> browser_ui_target_step() const;
    // Selects the step that a press on Back or Forward leads to from the step that the press before it leads to.
    using TargetStepSelector = Function<Optional<i32>(i32 used_step)>;
    void append_browser_ui_traversal_steps(TargetStepSelector, Function<void()> on_ready);
    void run_browser_ui_traversal_at_queue_position(TargetStepSelector const&, Function<void()> on_ready, NonnullRefPtr<Core::Promise<Empty>>);
    void supersede_running_traversal(i32 target_step, Function<void()> on_ready);
    void abandon_traversal_load();

    RefPtr<CanonicalSessionHistoryEntry> session_history_entry_named(CanonicalNavigable const&, Function<bool(CanonicalSessionHistoryEntry const&)> const& matches);
    RefPtr<CanonicalSessionHistoryEntry> session_history_entry_named(CanonicalNavigable const&, Web::HTML::SessionHistoryEntryIdentity const&);
    void remove_from_index(CanonicalNavigable&);

    HashMap<Web::HTML::CrossProcessId, WeakPtr<CanonicalNavigable>> m_navigable_index;
    TraversableSessionHistory m_session_history;

    // https://storage.spec.whatwg.org/#storage-sheds
    // A traversable navigable's storage shed holds all session storage data.
    NonnullOwnPtr<StorageJar> m_session_storage;

    // https://html.spec.whatwg.org/multipage/document-sequences.html#tn-session-history-traversal-queue
    SessionHistoryTraversalQueue m_history_traversal_queue { [this](auto wait_for) { return has_to_wait_for(wait_for); } };
    u64 m_next_sequence_number { 1 };
    // Traversals and reloads that script asked for before this don't run.
    u64 m_last_user_action { 0 };
    HashMap<Web::HTML::CrossProcessId, NonnullOwnPtr<HistoryOperation>> m_history_operations;
    // NB: Navigation IDs for BiDi reloads belong to their queued history operations.
    struct ReloadNavigation {
        Utf16String id;
        bool activated { false };
    };
    HashMap<Web::HTML::CrossProcessId, ReloadNavigation> m_reload_navigation_ids;
    // The traversal or reload under way, from the browser's UI or a script, if any. It can be loading outside the queue.
    // Or the last press on Back or Forward, waiting for its first turn, whose step the next press counts from.
    HistoryOperation* m_running_traversal { nullptr };
    // Presses on Back and Forward whose steps are still waiting in the queue, in the order of the queue.
    OrderedHashMap<u64, TargetStepSelector> m_queued_presses;
    RefPtr<WebContentPage> m_page_standing_in_for_lost_document;

    // Pages that hold this tab, and host none of it, in a process holding part of a tab of its group.
    Vector<NonnullRefPtr<WebContentPage>> m_representing_pages;

    struct BeforeunloadGroup {
        NonnullRefPtr<WebContentPage> endpoint;
        Vector<Web::HTML::CrossProcessId> document_ids;
        Optional<Web::HTML::UserNavigationInvolvement> user_involvement_for_navigate_event {};
    };
    struct PendingBeforeunloadCheck {
        Optional<Utf16String> navigation_id;
        RefPtr<CanonicalSessionHistoryEntry> target_entry;
        // The step that the traversal goes to. The target entry can be in earlier steps as well.
        i32 target_step { 0 };
        Vector<BeforeunloadGroup> groups;
        size_t next_group { 0 };
        Function<void(bool)> close_preflight;
        RefPtr<ResponsivenessWatch> responsiveness_watch;
        Web::HTML::UnloadPromptShown unload_prompt_shown { Web::HTML::UnloadPromptShown::No };
        Web::HTML::CheckIfUnloadingIsCanceledResult final_status { Web::HTML::CheckIfUnloadingIsCanceledResult::Continue };
        Function<void(Web::HTML::CheckIfUnloadingIsCanceledResult)> on_complete;

        bool is_for_close() const { return close_preflight || (!navigation_id.has_value() && !target_entry); }
    };
    HashMap<Web::HTML::CrossProcessId, PendingBeforeunloadCheck> m_pending_beforeunload_checks;
    Optional<Web::HTML::CrossProcessId> m_close_check_id;
    bool is_close_under_way() const;
    Optional<Web::HTML::CrossProcessId> check_if_unloading_is_canceled(Vector<Web::HTML::CrossProcessId>, PendingBeforeunloadCheck, ApplyHistoryStep const* traversal = nullptr);
    bool answer_beforeunload_prompt(Web::HTML::CrossProcessId, bool accepted);
    void did_receive_beforeunload_check_result(Web::HTML::CrossProcessId check_id, size_t next_group, Web::HTML::CheckIfUnloadingIsCanceledResult, Web::HTML::UnloadPromptShown);
    void watch_page_for_close(Web::HTML::CrossProcessId check_id, PendingBeforeunloadCheck&);
    void dispatch_next_beforeunload_group(Web::HTML::CrossProcessId check_id);

    struct Dialog {
        // Only compared. The dialog ends when this page goes away.
        WebContentPage const* origin;
        Web::PendingDialog kind;
        DialogReply reply;
        Optional<Web::HTML::CrossProcessId> check_id;
    };
    Optional<Dialog> m_dialog;

    // NB: A navigate event that pauses its traversal aborts the navigate events of those paused before it.
    HashMap<Web::HTML::CrossProcessId, PausedTraversal> m_paused_traversals;

    // https://html.spec.whatwg.org/multipage/document-sequences.html#is-created-by-web-content
    bool m_is_created_by_web_content { false };

    // https://html.spec.whatwg.org/multipage/document-sequences.html#system-visibility-state
    Web::HTML::VisibilityState m_system_visibility_state { Web::HTML::VisibilityState::Hidden };

    // https://html.spec.whatwg.org/multipage/interaction.html#system-focus
    bool m_has_system_focus { true };

    Optional<Web::HTML::CrossProcessId> m_focused_navigable_id;

    // NB: Whether the navigables being removed are the descendants of a removed navigable.
    bool m_removing_navigable_descendants { false };
};

}
