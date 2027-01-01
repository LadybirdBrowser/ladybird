/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibGC/RootVector.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/DocumentState.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HistoryExecutor.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/Navigation.h>
#include <LibWeb/HTML/NavigationParamsDescriptor.h>
#include <LibWeb/HTML/RemoteNavigable.h>
#include <LibWeb/HTML/SameDocumentNavigationEntry.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/SourceSnapshotParams.h>
#include <LibWeb/HTML/StructuredSerialize.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/Page.h>

namespace Web::HTML {

// The state a changing navigable's history step job retains for its continuation.
struct ChangingNavigableContinuationState : public GC::Cell {
    GC_CELL(ChangingNavigableContinuationState, GC::Cell);
    GC_DECLARE_ALLOCATOR(ChangingNavigableContinuationState);

    GC::Ptr<DOM::Document> displayed_document;
    RefPtr<SessionHistoryEntry> target_entry;
    GC::Ptr<LocalNavigable> navigable;
    bool update_only = false;
    Optional<Bindings::NavigationType> navigation_type;

    GC::Ptr<PendingDocument> pending_document;
    HistoryEntryUpdates history_entry_updates;
    // Whether the embedder holds the parser start of targetEntry's document, if it is new, until it releases it.
    bool hold_parser_start { false };
    GC::Ptr<DOM::Document> target_document;
    // The document prepared by population and its remaining loading steps.
    GC::Ptr<PendingDocument> pending_target_document;
    Optional<DOM::UnloadOfReplacedDocument> unload_of_replaced_document;
    UserNavigationInvolvement user_involvement { UserNavigationInvolvement::None };

    virtual void visit_edges(Cell::Visitor& visitor) override
    {
        Base::visit_edges(visitor);
        visitor.visit(displayed_document);
        visitor.visit(navigable);
        visitor.visit(pending_document);
        visitor.visit(target_document);
        visitor.visit(pending_target_document);
    }
};

GC_DEFINE_ALLOCATOR(ChangingNavigableContinuationState);

// The dequeued continuations that hold the parser start of the document that they activate, by navigable, until they
// activate it.
static HashMap<CrossProcessId, GC::Weak<ChangingNavigableContinuationState>>& continuations_holding_parser_start()
{
    static NeverDestroyed<HashMap<CrossProcessId, GC::Weak<ChangingNavigableContinuationState>>> continuations;
    return *continuations;
}

void HistoryExecutor::cancel_held_parser_start(CrossProcessId navigable_id, CrossProcessId document_id)
{
    auto continuation = continuations_holding_parser_start().get(navigable_id);
    if (!continuation.has_value() || !*continuation)
        return;
    auto& state = **continuation;
    auto document_matches = (state.target_document && state.target_document->id() == document_id)
        || (state.pending_target_document && state.pending_target_document->id() == document_id);
    if (!document_matches)
        return;
    state.hold_parser_start = false;
    continuations_holding_parser_start().remove(navigable_id);
}
GC_DEFINE_ALLOCATOR(HistoryExecutor);

static void discard_pending_document(ChangingNavigableContinuationState const& continuation)
{
    if (auto pending_document = continuation.pending_target_document)
        pending_document->discard();
}

HistoryExecutor::HistoryExecutor(Page& page)
    : m_page(page)
{
}

void HistoryExecutor::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_page);
    for (auto& operation : m_history_operations) {
        visitor.visit(operation.value.pending_document);
        visitor.visit(operation.value.on_complete);
        for (auto& job : operation.value.changing_navigable_jobs) {
            visitor.visit(job.value.continuation);
            visitor.visit(job.value.awaiting_population);
        }
    }
}

HistoryExecutor::HistoryOperationState* HistoryExecutor::find_history_operation(CrossProcessId operation_id)
{
    auto operation = m_history_operations.find(operation_id);
    if (operation == m_history_operations.end())
        return nullptr;
    return &operation->value;
}

HistoryExecutor::HistoryOperationState& HistoryExecutor::ensure_history_operation(CrossProcessId operation_id)
{
    return m_history_operations.ensure(operation_id);
}

CrossProcessId HistoryExecutor::request_history_operation(HistoryOperationParameters parameters, HistoryOperationState&& state)
{
    auto operation_id = record_history_operation(move(state));
    m_page->client().page_did_request_history_operation(operation_id, move(parameters));
    return operation_id;
}

CrossProcessId HistoryExecutor::record_history_operation(HistoryOperationState&& state)
{
    auto operation_id = m_page->client().allocate_cross_process_id();
    m_history_operations.set(operation_id, move(state));
    return operation_id;
}

void HistoryExecutor::revoke_history_operation(CrossProcessId operation_id)
{
    if (m_history_operations.contains(operation_id))
        m_page->client().page_did_revoke_history_operation(operation_id);
}

void HistoryExecutor::append_populated_documents(HistoryOperationState const& operation, GC::RootVector<GC::Ref<PendingDocument>>& populated_documents)
{
    auto append_populated_document = [&](GC::Ptr<PendingDocument> document) {
        if (document)
            populated_documents.append(*document);
    };
    append_populated_document(operation.pending_document);
    for (auto const& job : operation.changing_navigable_jobs) {
        if (job.value.continuation)
            append_populated_document(job.value.continuation->pending_target_document);
    }
}

void HistoryExecutor::abandon_history_operations_of_discarded_page()
{
    GC::RootVector<GC::Ref<PendingDocument>> populated_documents;
    for (auto const& operation : m_history_operations)
        append_populated_documents(operation.value, populated_documents);
    m_history_operations.clear();
    for (auto& document : populated_documents)
        document->discard();
}

void HistoryExecutor::complete_ui_history_operation(CrossProcessId operation_id, HistoryOperationOutcome outcome, Optional<i32> target_entry_step)
{
    auto operation = m_history_operations.find(operation_id);
    if (operation == m_history_operations.end())
        return;
    auto changing_navigable_ids = operation->value.changing_navigable_jobs.keys();
    auto local_target_navigable_id = operation->value.local_target_navigable_id;
    auto local_target_entry = move(operation->value.local_target_entry);
    auto on_complete = operation->value.on_complete;

    // AD-HOC: A canceled or stale operation discards the documents it was to create.
    GC::RootVector<GC::Ref<PendingDocument>> populated_documents;
    append_populated_documents(operation->value, populated_documents);
    m_history_operations.remove(operation);

    // AD-HOC: A canceled or stale operation can leave a claimed navigable whose continuation was never applied.
    for (auto navigable_id : changing_navigable_ids) {
        if (auto navigable = local_navigable_with_id(navigable_id))
            navigable->clear_ongoing_history_traversal();
    }

    for (auto& document : populated_documents)
        document->discard();

    if (target_entry_step.has_value()
        && local_target_navigable_id.has_value()
        && local_target_entry
        && !local_target_entry->step_value().has_value()) {
        if (auto navigable = local_navigable_with_id(*local_target_navigable_id);
            navigable && !navigable->is_top_level_traversable()) {
            local_target_entry->set_step(*target_entry_step);
        }
    }
    if (on_complete)
        on_complete->function()(move(outcome));
}

extern "C" void web_html_history_traverse_the_history_by_delta(DOM::Document*, i32 delta);

// NB: Called by Bindings/Rust/src/html/history.rs.
void web_html_history_traverse_the_history_by_delta(DOM::Document* document, i32 delta)
{
    document->page().history_executor().traverse_the_history_by_delta(delta, *document);
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#traverse-the-history-by-a-delta
void HistoryExecutor::traverse_the_history_by_delta(int delta, DOM::Document& source_document)
{
    // 1. Let sourceSnapshotParams and initiatorToCheck be null.
    // 2. Let userInvolvement be "browser UI".
    // 3. If sourceDocument is given:
    // NB: sourceDocument is always given here. The UI process traverses the history for the browser UI.

    // 1. Set sourceSnapshotParams to the result of snapshotting source snapshot params given sourceDocument.
    auto source_snapshot_params = snapshot_source_snapshot_params(source_document);

    // 2. Set initiatorToCheck to sourceDocument's node navigable.
    auto initiator_to_check = source_document.navigable();

    // 3. Set userInvolvement to "none".
    // NB: The Hub supplies this as it applies the step.

    // 4. Append the following session history traversal steps to traversable:
    // NB: This page only needs a record of the operation if it gets a job.
    auto& client = m_page->client();
    client.page_did_request_history_operation(client.allocate_cross_process_id(),
        TraverseByDeltaHistoryOperationParameters {
            .delta = delta,
            .initiator_to_check = initiator_to_check->id(),
            .source_snapshot_params = create_navigation_source_snapshot(*source_snapshot_params),
        });
}

void HistoryExecutor::finalize_same_document_navigation(GC::Ref<LocalNavigable> target_navigable, NonnullRefPtr<SessionHistoryEntry> target_entry, RefPtr<SessionHistoryEntry> entry_to_replace, HistoryHandlingBehavior history_handling, UserNavigationInvolvement user_involvement, Optional<SessionHistoryEntryPersistedState> previous_entry_persisted_state, SameDocumentNavigationKind kind)
{
    if (target_navigable->has_been_destroyed())
        return;

    // 2. If targetNavigable's active session history entry is not targetEntry, then return.
    if (target_navigable->active_session_history_entry() != target_entry)
        return;

    Optional<SessionHistoryEntryIdentity> entry_to_replace_identity;
    if (entry_to_replace)
        entry_to_replace_identity = session_history_entry_identity(*entry_to_replace);

    // NB: Script can run between a directive state's creation and this, and the Hub requires a process to introduce
    //     the IDs it allocates in order.
    if (auto& directive_state = *target_entry->directive_state(); !directive_state.optional_cross_process_id().has_value())
        directive_state.set_cross_process_id(m_page->client().allocate_cross_process_id());

    auto parameters = FinalizeSameDocumentNavigationHistoryOperationParameters {
        .navigable_id = target_navigable->id(),
        .document_id = target_navigable->active_document()->id(),
        .target_entry = create_same_document_navigation_entry(target_entry),
        .entry_to_replace = move(entry_to_replace_identity),
        .previous_entry_persisted_state = move(previous_entry_persisted_state),
        .history_handling = history_handling,
        .user_involvement = user_involvement,
        .kind = kind,
    };

    request_history_operation(
        move(parameters),
        {
            .local_target_navigable_id = target_navigable->id(),
            .local_target_entry = target_entry,
        });
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#checking-if-unloading-is-canceled
void HistoryExecutor::run_ui_beforeunload_check(CrossProcessId check_id, Vector<CrossProcessId> document_ids, Optional<Utf16String> navigation_id, Optional<SessionHistoryEntryDescriptor> target_entry_descriptor, Optional<UserNavigationInvolvement> user_involvement_for_navigate_event, UnloadPromptShown unload_prompt_shown, GC::Ref<GC::Function<void(CheckIfUnloadingIsCanceledResult, UnloadPromptShown)>> on_complete)
{
    Vector<GC::Root<LocalNavigable>> navigables;
    navigables.ensure_capacity(document_ids.size());
    for (auto document_id : document_ids) {
        // The navigating document may already have been replaced here, either by a stand-in after a crash or
        // by a document being activated when the navigation started. The navigation stays with its navigable.
        bool is_navigation_target = navigation_id.has_value() && document_id == document_ids.first();
        for (auto& navigable : all_local_navigables()) {
            if (navigable.has_been_destroyed() || &navigable.page() != m_page.ptr())
                continue;
            auto document = navigable.active_document();
            if (document && (is_navigation_target ? navigable.has_navigation_parked_for_population(*navigation_id) : document->optional_id() == document_id)) {
                navigables.append(navigable);
                break;
            }
        }
        if (is_navigation_target && navigables.is_empty())
            break;
    }

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
    // NB: Only the last page, hosting the navigating document, can continue the navigation.
    using Result = CheckIfUnloadingIsCanceledResult;
    if (navigation_id.has_value()) {
        if (navigables.is_empty() || !navigables.first()->active_window()) {
            on_complete->function()(Result::CanceledByNavigate, unload_prompt_shown);
            return;
        }
        auto& navigable = *navigables.first();
        on_complete = GC::create_function(navigable.heap(), GC::captures(navigable, navigation_id.release_value(), on_complete), [](auto& navigable, auto& navigation_id, auto& on_complete, Result result, UnloadPromptShown shown) {
            // 25.2. If unloadPromptCanceled is not "continue", or navigable's ongoing navigation is no longer navigationId:
            if (result != Result::Continue) {
                on_complete->function()(result, shown);
                return;
            }
            if (navigable.has_been_destroyed() || !navigable.active_document() || !navigable.active_window() || navigable.ongoing_navigation() != navigation_id) {
                on_complete->function()(Result::CanceledByNavigate, shown);
                return;
            }

            // 25.3. Queue a global task on the navigation and traversal task source given navigable's active
            //       window to abort a document and its descendants given navigable's active document.
            queue_global_task(Task::Source::NavigationAndTraversal, relevant_settings_object(*navigable.active_window()), GC::create_function(navigable.heap(), GC::captures(*navigable.active_document()), [](auto& document) {
                document.abort_a_document_and_its_descendants();
            }));
            on_complete->function()(result, shown);
        });
    }

    // The UI process sends a target entry only for step 4.3.4. The traversable may have changed hosts since then.
    if (target_entry_descriptor.has_value() && m_page->has_top_level_traversable()) {
        auto* traversable = as_if<LocalTraversableNavigable>(*m_page->top_level_traversable());
        if (traversable && !traversable->has_been_destroyed() && traversable->active_window()) {
            auto target_entry = traversable->resolve_local_session_history_entry(target_entry_descriptor.release_value());
            DOM::RustFFI::rust_html_check_if_unloading_is_canceled_by_traversal(m_page.ptr(), &check_id, traversable->active_document().ptr(),
                reinterpret_cast<DOM::RustFFI::SessionHistoryEntry const*>(target_entry.ptr()), static_cast<DOM::RustFFI::UserNavigationInvolvement>(user_involvement_for_navigate_event.value()),
                !navigables.is_empty(), unload_prompt_shown == UnloadPromptShown::Yes, on_complete.ptr());
            return;
        }
    }

    GC::RootVector<DOM::Node const*> documents;
    documents.ensure_capacity(navigables.size());
    for (auto const& navigable : navigables)
        documents.unchecked_append(navigable->active_document().ptr());
    DOM::RustFFI::rust_html_check_if_unloading_is_canceled(m_page.ptr(), &check_id, documents.span(), unload_prompt_shown == UnloadPromptShown::Yes, on_complete.ptr());
}

// Whether a push cleared the entry that a traversal within the displayed document goes to, after the Hub sent the switch
// to it.
static bool is_same_document_traversal_to_cleared_entry(Optional<Bindings::NavigationType> navigation_type, SessionHistoryEntry const& target_entry, DOM::Document const& displayed_document)
{
    if (navigation_type != Bindings::NavigationType::Traverse || target_entry.document_state()->document_id() != displayed_document.unique_id())
        return false;
    auto navigation = displayed_document.window()->navigation();
    if (navigation->has_entries_and_events_disabled())
        return false;
    bool has_target_entry = false;
    navigation->for_each_entry([&](SessionHistoryEntry& entry) {
        has_target_entry |= &entry == &target_entry;
    });
    return !has_target_entry;
}

static bool is_same_document_push_or_replace(Optional<Bindings::NavigationType> navigation_type, SessionHistoryEntry const& target_entry, DOM::Document const& displayed_document)
{
    if (navigation_type != Bindings::NavigationType::Push
        && navigation_type != Bindings::NavigationType::Replace) {
        return false;
    }

    return target_entry.document_state()->document_id() == displayed_document.unique_id();
}

static void queue_apply_history_step_task(GC::Ref<LocalNavigable> navigable, GC::Ref<GC::Function<void()>> steps, GC::Ptr<GC::Function<void()>> discard_steps = {})
{
    // AD-HOC: Queue the task with navigable's active Document instead of using queue_global_task(active_window). During
    //         initial about:blank Window reuse, active_window()->associated_document() can already be the pending
    //         Document, but the apply-history task must run against the current active Document.
    // NB: The task does not run while the Document is not fully active, as once its navigable is destroyed, which leaves
    //     its job without a reply. The UI process ends the jobs of a navigable it removes, and of a document another
    //     operation replaces.
    queue_a_task(Task::Source::NavigationAndTraversal, nullptr, navigable->active_document(), steps, Task::Priority::Normal, discard_steps);
}

void HistoryExecutor::resume_history_navigation_population(CrossProcessId operation_id, NavigationPopulation population, GC::Ref<OnChangingNavigableHistoryStepJobComplete> on_complete)
{
    auto* operation = find_history_operation(operation_id);
    if (operation) {
        auto job = operation->changing_navigable_jobs.get(population.navigable_id);
        if (job.has_value() && job->awaiting_population) {
            GC::Ref continuation = *exchange(job->awaiting_population, nullptr);
            run_population_steps(*continuation->navigable, move(population), after_document_populated_steps(operation_id, continuation, on_complete));
            return;
        }
    }
    on_complete->function()(ChangingNavigableHistoryStepJobDisposition::Skipped, false, {});
}

void HistoryExecutor::enqueue_changing_navigable_continuation(CrossProcessId operation_id, GC::Ref<ChangingNavigableContinuationState> continuation, GC::Ref<OnChangingNavigableHistoryStepJobComplete> on_complete)
{
    if (auto* operation = find_history_operation(operation_id))
        operation->changing_navigable_jobs.get(continuation->navigable->id())->continuation = continuation;
    else
        discard_pending_document(continuation);

    on_complete->function()(ChangingNavigableHistoryStepJobDisposition::Ready, continuation->update_only, {});
}

// In both cases of step 12.8 of apply the history step, afterDocumentPopulated, for a changing navigable continuation.
GC::Ref<HistoryExecutor::AfterDocumentPopulated> HistoryExecutor::after_document_populated_steps(CrossProcessId operation_id, GC::Ref<ChangingNavigableContinuationState> changing_navigable_continuation, GC::Ref<OnChangingNavigableHistoryStepJobComplete> on_complete)
{
    return GC::create_function(heap(), GC::captures(*this, operation_id, changing_navigable_continuation, on_complete), [](auto& self, auto& operation_id, auto& changing_navigable_continuation, auto& on_complete, GC::Ptr<PendingDocument> document) {
        // NB: Population that produces no document leaves targetEntry's document as it was.
        if (document)
            changing_navigable_continuation->pending_target_document = document;

        // 1. If targetEntry's document is null, then set changingNavigableContinuation's update-only to true.
        // AD-HOC: Skip the navigable instead. It keeps its page, which would otherwise take on the URL and state of an
        //         entry it isn't the document of.
        if (!changing_navigable_continuation->target_document && !changing_navigable_continuation->pending_target_document) {
            on_complete->function()(ChangingNavigableHistoryStepJobDisposition::Skipped, false, {});
            return;
        }

        // NB: The UI process runs steps 2 and 3.

        // 4. Enqueue changingNavigableContinuation on changingNavigableContinuations.
        self.enqueue_changing_navigable_continuation(operation_id, *changing_navigable_continuation, on_complete);
    });
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#attempt-to-populate-the-history-entry's-document
// NB: The steps from step 5 on, for the navigation params the UI process obtained, with completionSteps queuing
//     afterDocumentPopulated.
void HistoryExecutor::run_population_steps(GC::Ref<LocalNavigable> navigable, NavigationPopulation population, GC::Ref<AfterDocumentPopulated> after_document_populated)
{
    if (navigable->has_been_destroyed() || !navigable->active_window() || !navigable->can_reuse_window_for_population(population)) {
        after_document_populated->function()(nullptr);
        return;
    }
    auto prepared = navigable->prepare_navigation_population(move(population));
    if (prepared.is_error()) {
        after_document_populated->function()(nullptr);
        return;
    }
    auto document = prepared.release_value();
    queue_apply_history_step_task(*navigable, GC::create_function(navigable->heap(), GC::captures(after_document_populated, document), [](auto& after_document_populated, auto& document) {
        after_document_populated->function()(document);
    }),
        GC::create_function(navigable->heap(), GC::captures(document), [](auto& document) {
            if (document)
                document->discard();
        }));
}

// Steps 8.1 and 8.2 of apply the history step, and the ongoing navigation step 8.4 gives navigable, as the UI process ran
// them for a navigable this process hosts.
NonnullRefPtr<SessionHistoryEntry> HistoryExecutor::claim_ui_target_entry(LocalNavigable& navigable, RefPtr<SessionHistoryEntry> local_target_entry, SessionHistoryEntryDescriptor target_entry_descriptor, Optional<Bindings::NavigationType> navigation_type, Optional<Utf16String> const& finalized_navigation_id, bool ongoing_navigation_is_traversal)
{
    if (local_target_entry) {
        apply_session_history_entry_descriptor_from_ui_process(*local_target_entry, target_entry_descriptor, navigable.active_session_history_entry());
        apply_session_history_document_state_descriptor_from_ui_process(*local_target_entry->document_state(), target_entry_descriptor.document_state, navigable.active_session_history_entry());
    } else {
        local_target_entry = navigable.resolve_local_session_history_entry(move(target_entry_descriptor));
    }

    // 8.1. Let targetEntry be the result of getting the target history entry given navigable and targetStep.
    // NB: The UI coordinator already ran that step against canonical history and sent the selected entry with this
    //     job. Retain that exact local entry instead of repeating the global-step lookup in WebContent.
    NonnullRefPtr claimed_target_entry = local_target_entry.release_nonnull();

    // 8.2. Set navigable's current session history entry to targetEntry.
    // NB: The UI process did, and it alone keeps the current session history entry.

    // NB: The UI process ran step 8.4 of apply the history step, "Set navigable's ongoing navigation to 'traversal'".
    //     Mirror its result here.
    // AD-HOC: A push or replace leaves a newer navigation's ID in place, as that navigation goes on and commits after
    //         this one, and nulls the ID of the navigation it finalizes. See https://github.com/whatwg/html/issues/12581.
    if (ongoing_navigation_is_traversal) {
        navigable.set_ongoing_navigation_without_informing_navigation_api(HTML::LocalNavigable::Traversal::Tag);

        // AD-HOC: Only step 12 of navigate stops an iframe's lazy loading, but the update for a navigable's creation
        //         also traverses a child that a repopulated document created, to the entry its restored nested history
        //         holds. That entry's document takes the place of the one the iframe's src would load, so the iframe
        //         stops lazy loading here too — or its lazy load resumption steps would navigate the restored
        //         document away once the iframe is scrolled into view.
        if (!navigation_type.has_value()) {
            if (auto container = navigable.container(); container && container->is_html_iframe_element())
                DOM::RustFFI::rust_html_iframe_element_stop_lazy_loading(container.ptr());
        }
    } else if (finalized_navigation_id.has_value() && navigable.ongoing_navigation() == *finalized_navigation_id) {
        navigable.set_ongoing_navigation_without_informing_navigation_api(Empty {});
    }

    return claimed_target_entry;
}

void HistoryExecutor::run_ui_changing_navigable_history_job(CrossProcessId operation_id, CrossProcessId navigable_id, SessionHistoryEntryDescriptor target_entry_descriptor, UserNavigationInvolvement user_involvement, Optional<Bindings::NavigationType> navigation_type, Optional<Utf16String> finalized_navigation_id, bool ongoing_navigation_is_traversal, HistoryStepPopulation population, GC::Ref<OnChangingNavigableHistoryStepJobComplete> on_complete)
{
    auto& operation = ensure_history_operation(operation_id);
    // The job for the navigation this process finalizes takes the document it populated, and the entry a javascript: URL
    // created. Otherwise the job creates the entry.
    // NB: The update for a navigable's creation targets an entry the navigable retains, not the one the request gave.
    RefPtr<SessionHistoryEntry> local_target_entry;
    GC::Ptr<PendingDocument> pending_document;
    if (operation.local_target_navigable_id == navigable_id && navigation_type.has_value()) {
        local_target_entry = operation.local_target_entry;
        pending_document = operation.pending_document;
    }

    // AD-HOC: This process can destroy a navigable, or unload its document, before the UI process removes it, which
    //         leaves no active window to queue the task on.
    auto navigable = local_navigable_with_id(navigable_id);
    if (!navigable || navigable->has_been_destroyed() || !navigable->active_window()) {
        on_complete->function()(ChangingNavigableHistoryStepJobDisposition::Skipped, false, {});
        return;
    }

    auto claimed_target_entry = claim_ui_target_entry(*navigable, move(local_target_entry), move(target_entry_descriptor), navigation_type, finalized_navigation_id, ongoing_navigation_is_traversal);

    operation.changing_navigable_jobs.ensure(navigable_id);

    queue_apply_history_step_task(*navigable, GC::create_function(heap(), GC::captures(*this, operation_id, navigation_type, user_involvement, population, pending_document, move(claimed_target_entry), navigable, on_complete), [](auto& self, auto& operation_id, auto& navigation_type, auto& user_involvement, auto& population, auto& pending_document, auto& claimed_target_entry, auto& navigable, auto& on_complete) {
        // 1. Let displayedEntry be navigable's active session history entry.
        auto displayed_entry = navigable->active_session_history_entry();

        // 2. Let targetEntry be navigable's current session history entry.
        // AD-HOC: The entry this job claimed, rather. A synchronous navigation that jumps the queue during this run's
        //         apply-history-step re-claims the navigable before this task runs, and the run still applies its
        //         claimed target entry once the jumped navigation's nested run completes.
        RefPtr<SessionHistoryEntry> target_entry = claimed_target_entry;

        // 3. Let changingNavigableContinuation be a changing navigable continuation state with:
        auto changing_navigable_continuation = GC::Heap::the().allocate<ChangingNavigableContinuationState>();
        changing_navigable_continuation->displayed_document = navigable->active_document();
        changing_navigable_continuation->target_entry = target_entry;
        changing_navigable_continuation->navigable = navigable;
        changing_navigable_continuation->update_only = false;
        changing_navigable_continuation->navigation_type = navigation_type;
        changing_navigable_continuation->user_involvement = user_involvement;
        changing_navigable_continuation->pending_document = pending_document;

        // NB: targetEntry's document, as this process has it: the document the finalized navigation populated, or the
        //     active document if targetEntry's document state has it. Any other is null until population.
        changing_navigable_continuation->pending_target_document = pending_document;
        if (!pending_document && target_entry->document_state()->document_id() == navigable->active_document_id())
            changing_navigable_continuation->target_document = navigable->active_document();

        // 4. If displayedEntry is targetEntry and targetEntry's document state's reload pending is false, then:
        // AD-HOC: A same-document push or replace is update-only too. Its document displays its entry already, or a
        //         newer one a synchronous navigation that jumped the queue pushed or replaced, which the continuation
        //         then leaves displayed.
        if ((displayed_entry == target_entry && !target_entry->document_state()->reload_pending())
            || is_same_document_push_or_replace(navigation_type, *target_entry, *changing_navigable_continuation->displayed_document)) {
            // 1. Set changingNavigableContinuation's update-only to true.
            changing_navigable_continuation->update_only = true;
            // NB: displayedDocument is targetEntry's document.
            changing_navigable_continuation->target_document = navigable->active_document();

            // 2. Enqueue changingNavigableContinuation on changingNavigableContinuations.
            self.enqueue_changing_navigable_continuation(operation_id, *changing_navigable_continuation, on_complete);

            // 3. Abort these steps.
            return;
        }

        // 5. Switch on navigationType:
        if (navigation_type.has_value()) {
            switch (navigation_type.value()) {
            case Bindings::NavigationType::Reload:
                // - "reload": Assert: targetEntry's document state's reload pending is true.
                // AD-HOC: A reload applies the current step to every navigable, so one whose document does not show
                //         its entry for that step yet, as when a traversal before the reload has not finished, changes
                //         too, without reload pending.
                break;
            case Bindings::NavigationType::Traverse:
                // - "traverse": Assert: targetEntry's document state's ever populated is true.
                // AD-HOC: document.open() on an initial about:blank clears its is initial about:blank without
                //         populating its entry, so the next navigation pushes a new entry rather than replacing it,
                //         and traversing back reaches an entry that was never populated.
                break;
            case Bindings::NavigationType::Replace:
                // FIXME: Add ever populated check
                // - "replace": Assert: targetEntry's step is displayedEntry's step and targetEntry's document state's ever populated is false.
                break;
            case Bindings::NavigationType::Push:
                // FIXME: Add ever populated check, and fix the bug where top level traversable's step is not updated when a child navigable navigates
                // - "push": Assert: targetEntry's step is displayedEntry's step + 1 and targetEntry's document state's ever populated is false.
                // NB: A pushState() that jumps the traversal queue while this job is paused takes targetEntry's step:
                //     It clears targetEntry away as forward history, and appends its own entry at that step. So, the
                //     two steps can be equal here — and that's no reason to drop the push. The UI process appends
                //     targetEntry again, after the pushed entry, when it processes this job's continuation
                //     (ApplyHistoryStep::process_changing_navigable_continuations). Gecko/WebKit/Blink keep such a load
                //     as well, and add its entry after the pushed one when it commits: A pushState() leaves the pending
                //     load alone in Gecko nsDocShell::UpdateURLAndHistory, WebKit FrameLoader::updateURLAndHistory, and
                //     Blink RenderFrameHostImpl::DidCommitSameDocumentNavigation.
                VERIFY(target_entry != displayed_entry);
                break;
            }
        }

        // 6. Let oldOrigin be targetEntry's document state's origin.
        auto old_origin = target_entry->document_state()->origin();

        // 7. If all of the following are true:
        //   * navigationType is "traverse";
        //   * navigable is not traversable;
        //   * targetEntry is not displayedEntry; and
        //   * oldOrigin is the same as displayedEntry's document state's origin,
        // then:
        if (navigation_type == Bindings::NavigationType::Traverse
            && !navigable->is_traversable()
            && target_entry != displayed_entry
            && old_origin == displayed_entry->document_state()->origin()) {
            // 1. Let navigation be navigable's active window's navigation API.
            auto navigation = navigable->active_window()->navigation();

            // 2. Fire a traverse navigate event at navigation given targetEntry and userInvolvement.
            navigation->fire_a_traverse_navigate_event(*target_entry, user_involvement);
        }

        // 8. If targetEntry's document is null, or targetEntry's document state's reload pending is true:
        // NB: The UI process decides this, and runs the substeps but for step 4's snapshot of navigable's active document.
        if (population != HistoryStepPopulation::None) {
            auto* operation = self.find_history_operation(operation_id);
            if (!operation)
                return;
            auto& job = operation->changing_navigable_jobs.ensure(navigable->id());
            job.awaiting_population = changing_navigable_continuation;

            // 4. If potentiallyTargetSpecificSourceSnapshotParams is null, then set it to the result of snapshotting source snapshot params given navigable's active document.
            Optional<NavigationSourceSnapshot> active_document_source_snapshot_params;
            if (population == HistoryStepPopulation::SnapshotActiveDocument)
                active_document_source_snapshot_params = create_navigation_source_snapshot(*snapshot_source_snapshot_params(navigable->active_document()));

            // 5. Set targetEntry's document state's reload pending to false.
            // NB: This process's copy of targetEntry, which the UI process clears in its session history.
            target_entry->document_state()->set_reload_pending(false);
            target_entry->document_state()->set_reload_bypasses_cache(false);

            on_complete->function()({}, false, move(active_document_source_snapshot_params));
        }
        // Otherwise, run afterDocumentPopulated immediately.
        else {
            self.after_document_populated_steps(operation_id, *changing_navigable_continuation, on_complete)->function()(nullptr);
        }
    }));
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#attempt-to-populate-the-history-entry's-document
// NB: The UI process chose this process to host the document it populated for a changing navigable's job, which another
//     process ran. This process creates the document, and holds the continuation that activates it.
void HistoryExecutor::populate_ui_history_entry_document(CrossProcessId operation_id, SessionHistoryEntryDescriptor target_entry_descriptor, Optional<Bindings::NavigationType> navigation_type, bool ongoing_navigation_is_traversal, NavigationPopulation population, GC::Ref<OnChangingNavigableHistoryStepJobComplete> on_complete)
{
    auto& operation = ensure_history_operation(operation_id);
    auto navigable_id = population.navigable_id;
    auto navigable = local_navigable_with_id(navigable_id);
    if (!navigable || navigable->has_been_destroyed() || !navigable->active_window()) {
        on_complete->function()(ChangingNavigableHistoryStepJobDisposition::Skipped, false, {});
        return;
    }
    operation.changing_navigable_jobs.ensure(navigable_id);

    auto changing_navigable_continuation = heap().allocate<ChangingNavigableContinuationState>();
    changing_navigable_continuation->displayed_document = navigable->active_document();
    changing_navigable_continuation->target_entry = claim_ui_target_entry(*navigable, {}, move(target_entry_descriptor), navigation_type, {}, ongoing_navigation_is_traversal);
    changing_navigable_continuation->navigable = navigable;
    changing_navigable_continuation->navigation_type = navigation_type;
    changing_navigable_continuation->user_involvement = population.user_involvement;

    run_population_steps(*navigable, move(population), after_document_populated_steps(operation_id, *changing_navigable_continuation, on_complete));
}

// Step 5.2 of deactivate a document for a cross-document navigation: set navigable's ongoing navigation to null.
// NB: This mirrors it for the navigable whose job this operation's continuation is, and leaves a newer navigation's.
void HistoryExecutor::clear_ui_changing_navigable_ongoing_traversal(CrossProcessId operation_id, CrossProcessId navigable_id)
{
    auto* operation = find_history_operation(operation_id);
    auto job = operation ? operation->changing_navigable_jobs.get(navigable_id) : OptionalNone {};
    if (!job.has_value() || !job->continuation)
        return;
    job->continuation->navigable->clear_ongoing_history_traversal();
}

// Steps 14.4 to 14.9 and step 14.12 of apply the history step, for the changing navigable continuation the UI process
// dequeued.
Optional<HistoryExecutor::DequeuedChangingNavigableContinuation> HistoryExecutor::dequeue_ui_changing_navigable_continuation(CrossProcessId operation_id, CrossProcessId navigable_id, SessionHistoryEntryIdentity target_entry_identity, HistoryObjectLengthAndIndex history_object_length_and_index, Vector<SessionHistoryEntryDescriptor> entry_descriptors_for_navigation_api, HistoryEntryUpdates updates, bool hold_parser_start, GC::Ref<OnChangingNavigableContinuationApplied> on_complete)
{
    auto* operation = find_history_operation(operation_id);
    VERIFY(operation);
    auto job = operation->changing_navigable_jobs.take(navigable_id);
    VERIFY(job.has_value() && job->continuation);
    GC::Ref continuation = *job->continuation;

    // NB: From here on, the continuation either creates targetEntry's document or discards it. Completing the
    //     operation no longer does.
    if (operation->pending_document == continuation->pending_target_document)
        operation->pending_document = nullptr;

    // 4. Let displayedDocument be changingNavigableContinuation's displayed document.
    auto displayed_document = continuation->displayed_document;

    // 5. Let targetEntry be changingNavigableContinuation's target entry.
    auto& target_entry = continuation->target_entry;

    // 6. Let navigable be changingNavigableContinuation's navigable.
    auto navigable = continuation->navigable;

    // AD-HOC: This process can destroy the navigable, an ancestor of it, or the displayed document, before the UI
    //         process removes it.
    if (navigable->is_in_a_destroyed_subtree() || !displayed_document->navigable()) {
        discard_pending_document(continuation);
        return {};
    }

    // 7. Let (scriptHistoryLength, scriptHistoryIndex) be the result of getting the history object length and index given traversable and targetStep.
    auto script_history_length = history_object_length_and_index.script_history_length;
    auto script_history_index = history_object_length_and_index.script_history_index;

    // 9. Let entriesForNavigationAPI be the result of getting session history entries for the navigation API given navigable and targetStep.
    // NB: The UI process got these, and sent their descriptors.
    auto entries_for_navigation_api = navigable->session_history_entries_for_navigation_api_from_ui_process(move(entry_descriptors_for_navigation_api), *target_entry);

    // AD-HOC: The UI process looked targetEntry up again, and follows the entry a sync navigation that jumped the queue
    //         put in its slot. That entry is in entriesForNavigationAPI. See https://github.com/whatwg/html/issues/12961.
    if (session_history_entry_identity(*target_entry) != target_entry_identity) {
        auto updated_target_entry = entries_for_navigation_api.find_if([&](auto const& entry) {
            return session_history_entry_identity(*entry) == target_entry_identity;
        });
        VERIFY(updated_target_entry != entries_for_navigation_api.end());
        target_entry = *updated_target_entry;
    }

    // 12. In both cases, let afterPotentialUnloads be the following steps:
    continuation->history_entry_updates = move(updates);
    continuation->hold_parser_start = hold_parser_start;
    if (hold_parser_start) {
        continuations_holding_parser_start().remove_all_matching([](auto const&, auto const& held) { return !held; });
        continuations_holding_parser_start().set(navigable_id, continuation);
    }
    bool const update_only = continuation->update_only;
    auto after_potential_unload = GC::create_function(heap(), GC::captures(navigable, update_only, target_entry, continuation, GC::Ref { *displayed_document }, script_history_length, script_history_index, move(entries_for_navigation_api), continuation->navigation_type, on_complete), [](auto& navigable, auto& update_only, auto& target_entry, auto& continuation, auto& displayed_document, auto& script_history_length, auto& script_history_index, auto& entries_for_navigation_api, auto& navigation_type, auto& on_complete) {
        if (auto held = continuations_holding_parser_start().get(navigable->id()); held.has_value() && held->ptr().ptr() == continuation.ptr())
            continuations_holding_parser_start().remove(navigable->id());

        // AD-HOC: A provisional navigable stands in for a navigable another process hosts, which is destroyed as soon
        //         as its container is removed, e.g. while displayedDocument unloads. The provisional navigable is only
        //         discarded once that navigable's subtree has unloaded, and has no container to take over until then.
        if (auto provisional_for = navigable->provisional_for(); provisional_for && provisional_for->is_in_a_destroyed_subtree()) {
            discard_pending_document(continuation);
            on_complete->function()({}, {});
            return;
        }

        // AD-HOC: This process can destroy the navigable, or an ancestor of it, while displayedDocument unloads.
        if (navigable->is_in_a_destroyed_subtree()) {
            discard_pending_document(continuation);
            on_complete->function()({}, {});
            return;
        }

        // NB: Only step 14.10 applies a same-document push or replace: its targetEntry's document is displayedDocument.
        if (is_same_document_push_or_replace(navigation_type, *target_entry, displayed_document)
            && navigable->active_session_history_entry() != target_entry) {
            discard_pending_document(continuation);
            on_complete->function()({}, {});
            return;
        }

        // The push wins, as the document can't go to an entry that its history doesn't have.
        if (is_same_document_traversal_to_cleared_entry(navigation_type, *target_entry, displayed_document)) {
            discard_pending_document(continuation);
            on_complete->function()({}, {});
            return;
        }

        // AD-HOC: What populating targetEntry's document changed in it, and steps 2 and 3 of afterDocumentPopulated, which
        //         the UI process ran, are applied after potential unloads: For a reload, targetEntry is displayedDocument's
        //         entry. See https://github.com/whatwg/html/issues/9869.
        if (!update_only)
            apply_history_entry_updates(*target_entry, continuation->history_entry_updates);

        // A reused initial Window stays associated with displayedDocument until unload finishes.
        if (continuation->pending_target_document && !update_only) {
            continuation->target_document = continuation->pending_target_document->take_document_for_activation();
            if (continuation->unload_of_replaced_document.has_value())
                continuation->target_document->take_unload_timing_of_replaced_document(*continuation->unload_of_replaced_document);
        }

        // 1. Let previousEntry be navigable's active session history entry.
        auto previous_entry = navigable->active_session_history_entry();

        // NB: previousEntry's document is unloaded before updateDocument runs, so the fact navigation.activation needs
        //     from it is captured from the document that was displayed when this step began. A provisional navigable's
        //     entry is its stand-in's, which, like an initial about:blank's, gives navigation.activation no old entry.
        auto previous_entry_document_is_initial_about_blank = displayed_document->is_initial_about_blank() || navigable->is_provisional();

        GC::Ref<DOM::Document> resolved_document = *continuation->target_document;

        // 2. If changingNavigableContinuation's update-only is false, then activate history entry targetEntry for navigable.
        Optional<HostedNavigableState> activated_navigable_state;
        if (!update_only) {
            navigable->activate_history_entry(*target_entry, *resolved_document);

            // https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-cross-document-navigation
            // 2. Set navigable's is delaying load events to false.
            // AD-HOC: Not until the navigation's document is active. Before, the container document sees the displayed
            //         document instead, and an initial about:blank is ready for post-load tasks, so nothing would delay
            //         the container's load event.
            if (continuation->pending_document)
                navigable->set_delaying_load_events(false);

            activated_navigable_state = navigable->hosted_state();
        }
        auto previous_entry_persisted_state = !update_only && previous_entry
            ? create_session_history_entry_persisted_state(*previous_entry)
            : Optional<SessionHistoryEntryPersistedState> {};

        // 3. Let updateDocument be an algorithm step which performs update document for history step application given
        //    targetEntry's document, targetEntry, changingNavigableContinuation's update-only, scriptHistoryLength,
        //    scriptHistoryIndex, navigationType, entriesForNavigationAPI, and previousEntry.
        auto update_document = GC::create_function(GC::Heap::the(), GC::captures(script_history_length, script_history_index, entries_for_navigation_api, target_entry, update_only, navigation_type, previous_entry, previous_entry_document_is_initial_about_blank, resolved_document, navigable, continuation), [](auto& script_history_length, auto& script_history_index, auto& entries_for_navigation_api, auto& target_entry, auto& update_only, auto& navigation_type, auto& previous_entry, auto& previous_entry_document_is_initial_about_blank, auto& resolved_document, auto& navigable, auto& continuation) {
            // NB: The specification initializes the navigation API entries for every newly activated document.
            //     Gating this on a non-null navigationType left documents activated by a creation/destruction
            //     update without an initialized navigation API entry list, which crashes the first same-document
            //     update on them (for example a document.open() on a child that finished loading while the
            //     creation update was still queued).
            resolved_document->update_for_history_step_application(*target_entry, update_only, script_history_length, script_history_index, navigation_type, entries_for_navigation_api, previous_entry, previous_entry_document_is_initial_about_blank, target_entry->document_state()->initiator_origin(), continuation->user_involvement);

            if (update_only)
                navigable->notify_navigation_observers_navigation_complete();
        });

        auto target_entry_document_is_displayed_document = target_entry->document_state()->document_id() == displayed_document->unique_id();
        auto target_entry_document_is_new = !resolved_document->latest_entry();

        // 4. If targetEntry's document is equal to displayedDocument, then perform updateDocument.
        if (target_entry_document_is_displayed_document) {
            update_document->function()();
        }
        // 5. Otherwise, queue a global task on the navigation and traversal task source given targetEntry's document's relevant global object to perform updateDocument
        // AD-HOC: For a new document, perform updateDocument in this task instead, below. The document is active from
        //         here on, so script in another document, such as its parent's, can reach its navigation API, which has
        //         entries and events enabled and has to have its entries by then. Its own scripts still wait for a task:
        //         The parser starts in one.
        //         Spec issue: https://github.com/whatwg/html/issues/13424
        else if (!target_entry_document_is_new) {
            queue_global_task(Task::Source::NavigationAndTraversal, relevant_settings_object(*resolved_document), update_document);
        }

        // 6. Increment completedChangeJobs.
        on_complete->function()(move(activated_navigable_state), move(previous_entry_persisted_state));

        // NB: This follows step 6, which tells the UI process that this process hosts the navigable, so the UI process
        //     accepts the events updateDocument reports for it.
        if (!target_entry_document_is_displayed_document && target_entry_document_is_new) {
            if (continuation->hold_parser_start)
                resolved_document->hold_parser_start();
            update_document->function()();
        }
    });

    return DequeuedChangingNavigableContinuation { continuation, after_potential_unload };
}

// 10. If changingNavigableContinuation's update-only is true, or targetEntry's document is displayedDocument:
void HistoryExecutor::apply_ui_changing_navigable_continuation(CrossProcessId operation_id, CrossProcessId navigable_id, SessionHistoryEntryIdentity target_entry_identity, HistoryObjectLengthAndIndex history_object_length_and_index, Vector<SessionHistoryEntryDescriptor> entries_for_navigation_api, HistoryEntryUpdates updates, bool hold_parser_start, GC::Ref<OnChangingNavigableContinuationApplied> on_complete)
{
    auto dequeued = dequeue_ui_changing_navigable_continuation(operation_id, navigable_id, target_entry_identity, history_object_length_and_index, move(entries_for_navigation_api), move(updates), hold_parser_start, on_complete);
    if (!dequeued.has_value()) {
        on_complete->function()({}, {});
        return;
    }
    auto navigable = dequeued->continuation->navigable;

    // 1. Set navigable's ongoing navigation to null.
    // NB: This mirrors the UI process's transition in the local projection.
    navigable->clear_ongoing_history_traversal();

    // 2. Queue a global task on the navigation and traversal task source given navigable's active window to perform
    //    afterPotentialUnloads.
    queue_apply_history_step_task(*navigable, dequeued->after_potential_unloads);
}

// 11. Otherwise:
//     2. Deactivate displayedDocument, given userInvolvement, targetEntry, navigationType, and afterPotentialUnloads.
// NB: The UI process has unloaded every descendant subtree of displayedDocument. This is the task that unload a document
//     and its descendants queues last, for displayedDocument.
void HistoryExecutor::unload_displayed_document_and_apply_ui_changing_navigable_continuation(CrossProcessId operation_id, CrossProcessId navigable_id, SessionHistoryEntryIdentity target_entry_identity, HistoryObjectLengthAndIndex history_object_length_and_index, Vector<SessionHistoryEntryDescriptor> entries_for_navigation_api, HistoryEntryUpdates updates, bool hold_parser_start, GC::Ref<OnChangingNavigableContinuationApplied> on_complete)
{
    auto dequeued = dequeue_ui_changing_navigable_continuation(operation_id, navigable_id, target_entry_identity, history_object_length_and_index, move(entries_for_navigation_api), move(updates), hold_parser_start, on_complete);
    if (!dequeued.has_value()) {
        on_complete->function()({}, {});
        return;
    }

    // 6. Queue a global task on the navigation and traversal task source given document's relevant global object to
    //    perform the following steps:
    // NB: Use a null document so this remains runnable after displayedDocument becomes non-fully-active.
    queue_a_task(Task::Source::NavigationAndTraversal, nullptr, nullptr,
        GC::create_function(heap(), GC::captures(GC::Ref { *dequeued->continuation->displayed_document }, dequeued->continuation, dequeued->after_potential_unloads), [](auto& displayed_document, auto& continuation, auto& after_potential_unloads) {
            // FIXME: 1. If firePageSwapSteps is given, then run firePageSwapSteps.

            // 2. Unload document, passing along newDocument if it is not null.
            // NB: A reused Window takes over the unload times when its new Document is created.
            if (auto pending_document = continuation->pending_target_document) {
                if (pending_document->takes_over_window_of(displayed_document))
                    displayed_document->set_window_is_taken_over_after_unload();
                if (auto document = pending_document->document())
                    displayed_document->unload(document);
                else
                    displayed_document->unload({}, &continuation->unload_of_replaced_document);
            } else {
                displayed_document->unload(continuation->target_document);
            }

            // 3. If afterAllUnloads was given, then run it.
            after_potential_unloads->function()();
        }));
}

}

// NB: What checking if unloading is canceled asks of C++, see Rust/src/html/unloading_check.rs.
namespace Web {

bool DOM::RustFFI::web_html_page_shows_unload_prompt(void* page)
{
    return static_cast<Page*>(page)->pending_dialog() == Page::PendingDialog::BeforeUnload;
}

void DOM::RustFFI::web_html_finish_unloading_check(void* on_complete, UnloadingCheckResult result, bool unload_prompt_shown)
{
    using Result = HTML::CheckIfUnloadingIsCanceledResult;
    static_assert(to_underlying(UnloadingCheckResult::CanceledByBeforeUnload) == to_underlying(Result::CanceledByBeforeUnload));
    static_assert(to_underlying(UnloadingCheckResult::CanceledByNavigate) == to_underlying(Result::CanceledByNavigate));
    static_assert(to_underlying(UnloadingCheckResult::Continue) == to_underlying(Result::Continue));
    auto& callback = *static_cast<GC::Function<void(Result, HTML::UnloadPromptShown)>*>(on_complete);
    callback.function()(static_cast<Result>(result), unload_prompt_shown ? HTML::UnloadPromptShown::Yes : HTML::UnloadPromptShown::No);
}

}
