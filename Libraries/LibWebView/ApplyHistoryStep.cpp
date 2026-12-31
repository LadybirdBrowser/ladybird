/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebView/Application.h>
#include <LibWebView/ApplyHistoryStep.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/ExtensionWebNavigation.h>
#include <LibWebView/NavigationLoader.h>

namespace WebView {

ApplyHistoryStep::ApplyHistoryStep(
    CanonicalTraversable& traversable,
    HistoryOperation& operation,
    Web::HTML::CrossProcessId operation_id,
    u64 operation_sequence_number,
    i32 step,
    bool check_for_cancelation,
    Optional<Web::HTML::CrossProcessId> initiator_to_check,
    Optional<Web::HTML::NavigationSourceSnapshot> source_snapshot_params,
    Web::HTML::UserNavigationInvolvement user_involvement,
    Optional<Web::Bindings::NavigationType> navigation_type)
    : m_traversable(traversable)
    , m_session_history(traversable.m_session_history)
    , m_session_history_traversal_queue(traversable.m_history_traversal_queue)
    , m_operation(operation)
    , m_operation_id(operation_id)
    , m_operation_sequence_number(operation_sequence_number)
    , m_step(step)
    , m_check_for_cancelation(check_for_cancelation)
    , m_is_forward_traversal(navigation_type == Web::Bindings::NavigationType::Traverse && step > traversable.session_history().current_step())
    , m_initiator_to_check(initiator_to_check)
    , m_source_snapshot_params(move(source_snapshot_params))
    , m_user_involvement(user_involvement)
    , m_navigation_type(navigation_type)
{
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#apply-the-history-step
void ApplyHistoryStep::apply_the_history_step()
{
    // FIXME: 1. Assert: This is running within traversable's session history traversal queue.

    // 2. Let targetStep be the result of getting the used step given traversable and step.
    // NB: This is target_step().

    // 3. If initiatorToCheck is not null, then:
    if (m_initiator_to_check.has_value()) {
        // 1. Assert: sourceSnapshotParams is not null.
        // NB: A traversal with an initiator must also include its sandboxing state. Reject an incomplete request.
        if (!m_source_snapshot_params.has_value()) {
            return_result(Web::HTML::HistoryStepResult::InitiatorDisallowed);
            return;
        }

        // 2. For each navigable of get all navigables whose current session history entry will change or reload:
        //    if initiatorToCheck is not allowed by sandboxing to navigate navigable given sourceSnapshotParams, then
        //    return "initiator-disallowed".
        for (auto& navigable : m_session_history.get_all_navigables_whose_current_session_history_entry_will_change_or_reload(m_traversable, target_step())) {
            if (!initiator_is_allowed_by_sandboxing_to_navigate(navigable)) {
                return_result(Web::HTML::HistoryStepResult::InitiatorDisallowed);
                return;
            }
        }
    }

    // 4. Let navigablesCrossingDocuments be the result of getting all navigables that might experience a
    //    cross-document traversal given traversable and targetStep.
    auto navigables_crossing_documents = m_session_history.get_all_navigables_that_might_experience_a_cross_document_traversal(m_traversable, target_step());

    // 5. If checkForCancelation is true, and the result of checking if unloading is canceled given
    //    navigablesCrossingDocuments, traversable, targetStep, and userInvolvement is not "continue", then return
    //    that result.
    if (!m_check_for_cancelation) {
        continue_after_unload_check();
        return;
    }

    m_traversable.check_if_unloading_is_canceled(*this, move(navigables_crossing_documents),
        [this](Web::HTML::CheckIfUnloadingIsCanceledResult result) {
            switch (result) {
            case Web::HTML::CheckIfUnloadingIsCanceledResult::CanceledByBeforeUnload:
                return_result(Web::HTML::HistoryStepResult::CanceledByBeforeUnload);
                return;
            case Web::HTML::CheckIfUnloadingIsCanceledResult::CanceledByNavigate:
                return_result(Web::HTML::HistoryStepResult::CanceledByNavigate);
                return;
            case Web::HTML::CheckIfUnloadingIsCanceledResult::Continue:
                continue_after_unload_check();
                return;
            }
        });
}

bool ApplyHistoryStep::initiator_is_allowed_by_sandboxing_to_navigate(CanonicalNavigable const& navigable) const
{
    auto initiator = m_traversable.find(*m_initiator_to_check);
    // NB: sourceSnapshotParams's sandboxing flags are its source document's, which the Hub process holds too.
    Web::InitiatorSourceSnapshot source_snapshot_params {
        .sandboxing_flags = m_source_snapshot_params->sandboxing_flags,
        .has_transient_activation = m_source_snapshot_params->has_transient_activation,
    };
    // NB: A removed initiator is no longer related to any navigable in the canonical tree. Apply the sandboxed
    //     navigation flag instead of treating the missing relationship as permission.
    if (!initiator.has_value())
        return !has_flag(source_snapshot_params.sandboxing_flags, Web::HTML::SandboxingFlagSet::SandboxedNavigation);
    source_snapshot_params.sandboxing_flags |= initiator->active_document().active_sandboxing_flag_set();
    return initiator->allowed_by_sandboxing_to_navigate(navigable, source_snapshot_params);
}

void ApplyHistoryStep::continue_after_unload_check()
{
    // 6. Let changingNavigables be the result of get all navigables whose current session history entry will change
    //    or reload given traversable and targetStep.
    auto changing_navigables = m_session_history.get_all_navigables_whose_current_session_history_entry_will_change_or_reload(m_traversable, target_step());

    // AD-HOC: Unconditionally populating a document here could unload and re-navigate a frame because an unrelated
    //         navigable was created or destroyed, which no other engine does. So an update for a navigable's creation
    //         or destruction leaves a navigable alone if a navigation has claimed it, or if the update would change its
    //         document. The navigable that this creation marked as traversing is the exception: it populates the entry
    //         its nested history kept. Each of a document's navigables does so in its own run, which leaves the queue
    //         to load, so they load at the same time. See https://github.com/whatwg/html/issues/12724.
    if (!m_navigation_type.has_value()) {
        changing_navigables.remove_all_matching([&](CanonicalNavigable const& navigable) {
            auto const& target_entry = *m_session_history.get_the_target_history_entry(navigable, target_step());
            auto const* traversal = navigable.ongoing_navigation().get_pointer<OngoingTraversal>();
            auto marked_by_this_run = traversal && traversal->operation_id == m_operation_id;
            auto crosses_documents = !navigable.active_document_is(target_entry) || target_entry.document_state->reload_pending;
            return navigable.ongoing_navigation_id().has_value() || (crosses_documents && !marked_by_this_run);
        });
    }

    // 7. Let nonchangingNavigablesThatStillNeedUpdates be the result of getting all navigables that only need
    //    history object length/index update given traversable and targetStep.
    m_nonchanging_navigables_that_still_need_updates = m_session_history.get_all_navigables_that_only_need_history_object_length_index_update(m_traversable, target_step());

    // AD-HOC: A navigable that a traversal got no document for displays another entry than the step has for it. A push,
    //         a replace or the reload of another navigable isn't about that entry, so it doesn't request it again. The
    //         navigable only needs its history object length and index updated.
    if (m_navigation_type.has_value() && m_navigation_type != Web::Bindings::NavigationType::Traverse) {
        changing_navigables.remove_all_matching([&](CanonicalNavigable const& navigable) {
            auto const& target_entry = *m_session_history.get_the_target_history_entry(navigable, target_step());
            auto reloads_navigable = navigable.active_session_history_entry()->document_state->reload_pending;
            auto has_document_for_this_run = target_entry.document_state->populated_document && !other_run_loading_for(navigable);
            if (navigable.active_document_is(target_entry) || has_document_for_this_run || reloads_navigable)
                return false;
            m_nonchanging_navigables_that_still_need_updates.append(navigable.id());
            return true;
        });
    }

    if (m_navigation_type == Web::Bindings::NavigationType::Traverse) {
        changing_navigables.remove_all_matching([&](CanonicalNavigable const& navigable) {
            return leave_to_other_run(navigable, *m_session_history.get_the_target_history_entry(navigable, target_step()));
        });
    }

    // 8. For each navigable of changingNavigables:
    for (auto& navigable : changing_navigables) {
        // 1. Let targetEntry be the result of getting the target history entry given navigable and targetStep.
        auto* target_entry = m_session_history.get_the_target_history_entry(navigable, target_step());
        VERIFY(target_entry);

        m_changing_navigables.append(make<ChangingNavigable>(navigable, *target_entry));
        auto& changing_navigable = *m_changing_navigables.last();

        // 2. Set navigable's current session history entry to targetEntry.
        // AD-HOC: Not until step 14, where the navigable switches to targetEntry. A navigable displays its current entry,
        //         so one whose document is still loading, or that gets none, keeps the entry that it has.

        // 3. If targetEntry's document is not navigable's active document, then queue a global task on the navigation
        //    and traversal task source of navigable's active window to run these steps:
        if (!navigable.active_document_is(*target_entry))
            m_traversable.queue_navigation_api_state_clear_task(*this, changing_navigable);

        // 4. Set navigable's ongoing navigation to "traversal".
        set_ongoing_navigation_to_traversal(navigable, *target_entry);
    }

    // 12. For each navigable of changingNavigables, queue a global task on the navigation and traversal task source of
    //     navigable's active window to run the steps:
    for (auto& changing_navigable : m_changing_navigables) {
        changing_navigable->target_entry_reload_pending = changing_navigable->target_entry->document_state->reload_pending;
        changing_navigable->target_entry_reload_bypasses_cache = changing_navigable->target_entry->document_state->reload_bypasses_cache;
        changing_navigable->displayed_document = changing_navigable->navigable().active_document();
        if (!m_traversable.run_changing_navigable_history_step_job(*this, *changing_navigable))
            end_changing_navigable_job(*changing_navigable);
    }

    process_changing_navigable_continuations();
}

// The page can write to a document's history after the Hub sends the switch to another of the document's entries, and
// before the page makes it. The page leaves the entry of its last such write then. So these writes come before the
// traversal's step becomes the current one, for the history to be in the order in which the page made the changes.
void ApplyHistoryStep::record_writes_before_switch(ChangingNavigable& changing_navigable, Web::HTML::SessionHistoryEntryIdentity const& previous_entry)
{
    if (m_navigation_type != Web::Bindings::NavigationType::Traverse || !changing_navigable.navigable().active_document_is(*changing_navigable.target_entry))
        return;
    auto writes = m_session_history_traversal_queue.take_synchronous_navigation_steps_through(changing_navigable.id, previous_entry);
    if (writes.is_empty())
        return;
    for (auto& write : writes)
        write.steps(Core::Promise<Empty>::construct());
}

// The process running the job applied its continuation.
void ApplyHistoryStep::did_switch_navigable(ChangingNavigable& changing_navigable)
{
    changing_navigable.navigable().set_current_session_history_entry(changing_navigable.target_entry);

    // AD-HOC: The step becomes the current one with the first navigable that goes there, and not only once the others have
    //         loaded, so that a write in between follows the entry that the user sees.
    if (m_navigation_type == Web::Bindings::NavigationType::Traverse && !m_committed_step.has_value()) {
        m_committed_step = target_step();
        m_session_history.set_current_session_history_step(*m_committed_step);
    }
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#apply-the-history-step
// 12.8. In both cases, let afterDocumentPopulated be the following steps:
// NB: The process running the job reports whether step 4 of the job made changingNavigableContinuation update-only. It
//     skips the navigable instead of running step 1.
void ApplyHistoryStep::after_document_populated(ChangingNavigable& changing_navigable_continuation, bool update_only)
{
    changing_navigable_continuation.update_only = update_only;

    if (!update_only && changing_navigable_continuation.populated_document) {
        if (auto loader = changing_navigable_continuation.population_loader())
            changing_navigable_continuation.history_entry_updates = loader->history_entry_updates();
        if (auto const& reload_url = changing_navigable_continuation.reload_url; reload_url.has_value()) {
            auto& updates = changing_navigable_continuation.history_entry_updates;
            if (!updates.url.has_value())
                updates.url = *reload_url;
            updates.clear_classic_history_api_state = true;
        }
        auto const& target_document = *changing_navigable_continuation.populated_document;
        auto const& old_origin = changing_navigable_continuation.target_entry->document_state->origin;

        // 2. If targetEntry's document's origin is not same origin with oldOrigin, then set targetEntry's classic history
        //    API state to StructuredSerializeForStorage(null).
        if (target_document.origin() != old_origin)
            changing_navigable_continuation.history_entry_updates.clear_classic_history_api_state = true;

        // AD-HOC: Entries that share a document state share its document, so a document of another origin gets a document
        //         state of its own, as one that a redirect led to does.
        // NB: A document with an opaque origin gets a new one each time it loads.
        auto both_origins_are_opaque = old_origin.has_value() && old_origin->is_opaque() && target_document.origin().is_opaque();
        if (auto& updates = changing_navigable_continuation.history_entry_updates;
            target_document.origin() != old_origin
            && !both_origins_are_opaque
            && changing_navigable_continuation.population_loader()
            && !updates.replacement_document_state.has_value()) {
            auto document_state = changing_navigable_continuation.target_entry->document_state->descriptor();
            document_state.id = Application::the().allocate_ui_process_cross_process_id();
            document_state.reload_pending = false;
            document_state.reload_bypasses_cache = false;
            updates.replacement_document_state = move(document_state);
        }

        // 3. If all of the following are true:
        //     - navigable's parent is null;
        //     - targetEntry's document's browsing context is not an auxiliary browsing context whose opener browsing
        //       context is non-null; and
        //     - targetEntry's document's origin is not same origin with oldOrigin,
        //    then set targetEntry's document state's navigable target name to the empty string.
        if (!changing_navigable_continuation.navigable().parent()
            && !(target_document.browsing_context().is_auxiliary() && target_document.browsing_context().opener_browsing_context())
            && target_document.origin() != old_origin) {
            changing_navigable_continuation.history_entry_updates.clear_navigable_target_name = true;
        }
    }

    // 4. Enqueue changingNavigableContinuation on changingNavigableContinuations.
    m_changing_navigable_continuations.append(&changing_navigable_continuation);
    process_changing_navigable_continuations();
}

// The job ends, without activating the document it populated.
void ApplyHistoryStep::end_changing_navigable_job(ChangingNavigable& changing_navigable)
{
    auto& navigable = changing_navigable.navigable();
    changing_navigable.job_ended = true;
    // NB: A load that extensions saw start ends with an error if its document does not become active.
    if (exchange(changing_navigable.extensions_saw_load_start, false))
        ExtensionWebNavigation::navigation_did_fail(navigable, changing_navigable.reload_url.value_or(changing_navigable.target_entry->url));
    if (auto population_loader = changing_navigable.population_loader()) {
        population_loader->cancel();
        population_loader->reclaim_response_body_after_failed_handoff();
    }
    changing_navigable.population = Empty {};
    if (auto document = move(changing_navigable.populated_document))
        navigable.abandon_populated_document(changing_navigable.target_entry->document_state, *document);
    navigable.clear_ongoing_navigation_traversal(m_operation_id);
    navigable.end_handoff(m_operation_id);

    m_changing_navigable_continuations.remove_first_matching([&](auto* continuation) { return continuation == &changing_navigable; });
    if (m_continuation_being_applied == &changing_navigable)
        m_continuation_being_applied = nullptr;

    // 14.12.6. Increment completedChangeJobs.
    // NB: Also for a job that ends without its continuation being applied.
    m_completed_change_jobs++;
}

void ApplyHistoryStep::end_loading_jobs()
{
    for (auto& changing_navigable : m_changing_navigables) {
        // NB: Also one whose document is ready, as it hasn't begun to unload the document that it replaces.
        if (changing_navigable->has_pending_job()
            && !changing_navigable->population.has<Empty>()
            && changing_navigable.ptr() != m_continuation_being_applied) {
            end_changing_navigable_job(*changing_navigable);
        }
    }
}

// NB: The page each update was sent to owes its reply, so an update completes once.
void ApplyHistoryStep::nonchanging_navigable_updated()
{
    // 18.4. Increment completedNonchangingJobs.
    m_completed_nonchanging_jobs++;

    // 19. Wait for completedNonchangingJobs to equal totalNonchangingJobs.
    if (m_completed_nonchanging_jobs == m_nonchanging_navigables_that_still_need_updates.size())
        set_current_session_history_step();
}

void ApplyHistoryStep::process_changing_navigable_continuations()
{
    if (m_continuation_being_applied || m_is_waiting_for_synchronous_navigation_steps)
        return;

    // AD-HOC: The run waits for its loads outside the session history traversal queue, and goes on in it.
    if (!m_traversable.has_history_queue_turn(m_operation)) {
        m_traversable.append_history_queue_turn(m_operation);
        return;
    }

    // 14. While completedChangeJobs does not equal totalChangeJobs:
    while (m_completed_change_jobs != m_changing_navigables.size()) {
        // NOTE: Synchronous navigations that are intended to take place before this traversal jump the queue at this
        //       point, so they can be added to the correct place in traversable's session history entries before this
        //       traversal potentially unloads their document. More details can be found here:
        //       https://html.spec.whatwg.org/multipage/browsing-the-web.html#sync-navigation-steps-queue-jumping-examples
        // 1. If traversable's running nested apply history step is false, then:
        // AD-HOC: Applying synchronous navigation steps can continue asynchronously. Do not let a later synchronous
        //         navigation jump into that application. Both pushes could otherwise derive their target from the same
        //         current history step and the later push could remove the earlier entry as forward history.
        if (!m_session_history_traversal_queue.current_item_is_synchronous_navigation_steps()
            && !m_session_history_traversal_queue.is_running_nested_steps()) {
            // IPC allows WebContent to append more steps while a nested run is pending. Limit this pass to the steps present at its
            // start so a ready continuation cannot be starved.
            if (!m_synchronous_navigation_steps_to_jump_through.has_value())
                m_synchronous_navigation_steps_to_jump_through = m_session_history_traversal_queue.last_enqueued_sequence_number();

            // 1. While traversable's session history traversal queue's algorithm set contains one or more synchronous
            //    navigation steps with a target navigable not contained in navigablesThatMustWaitBeforeHandlingSyncNavigation:
            //    1. Let steps be the first item in traversable's session history traversal queue's algorithm set
            //       that is synchronous navigation steps with a target navigable not contained in
            //       navigablesThatMustWaitBeforeHandlingSyncNavigation.
            //    2. Remove steps from traversable's session history traversal queue's algorithm set.
            // AD-HOC: Steps whose navigable has no session history entries yet stay in the queue, behind the steps that
            //         create its nested history. They would find nothing to replace, and their entry would be lost.
            Function<bool(Web::HTML::CrossProcessId const&)> must_wait = [&](auto const& navigable_id) {
                if (m_navigables_that_must_wait_before_handling_sync_navigation.contains(navigable_id))
                    return true;
                auto navigable = m_traversable.find(navigable_id);
                return navigable.has_value() && !m_session_history.get_session_history_entries(*navigable).has_value();
            };
            for (;;) {
                auto item = m_session_history_traversal_queue.take_first_synchronous_navigation_steps_not_targeting(
                    must_wait,
                    *m_synchronous_navigation_steps_to_jump_through);
                if (!item.has_value())
                    break;

                // 3. Set traversable's running nested apply history step to true.
                // 4. Run steps.
                // 5. Set traversable's running nested apply history step to false.
                auto steps_ended = m_session_history_traversal_queue.run_nested_steps(item.release_value(), [&traversable = m_traversable, operation_id = m_operation_id] {
                    auto* run = traversable.find_history_step_run(operation_id);
                    if (!run)
                        return;
                    run->m_is_waiting_for_synchronous_navigation_steps = false;
                    run->process_changing_navigable_continuations();
                });
                if (!steps_ended) {
                    m_is_waiting_for_synchronous_navigation_steps = true;
                    return;
                }
            }

            m_synchronous_navigation_steps_to_jump_through.clear();

            // AD-HOC: The traversal goes on after such a write, or one made while it loaded, whose entry stays ahead of
            //         its step. So a navigable that the write moved goes to that step too, although it wasn't among
            //         changingNavigables in step 6. One that is in another document since loads its target entry's.
            // NB: A push clears the step that a traversal goes forward to, so no navigable is to go there after one.
            if (m_navigation_type == Web::Bindings::NavigationType::Traverse && !m_is_forward_traversal && !m_committed_step.has_value()) {
                auto navigables = m_session_history.get_all_navigables_whose_current_session_history_entry_will_change_or_reload(m_traversable, target_step());
                // A page that may not navigate one of them may not have its traversal do so either.
                if (m_initiator_to_check.has_value()) {
                    for (auto& navigable : navigables) {
                        if (!this->changing_navigable(navigable.id()) && !initiator_is_allowed_by_sandboxing_to_navigate(navigable)) {
                            return_result(Web::HTML::HistoryStepResult::InitiatorDisallowed);
                            return;
                        }
                    }
                }
                for (auto& navigable : navigables) {
                    auto& target_entry = *m_session_history.get_the_target_history_entry(navigable, target_step());
                    if (this->changing_navigable(navigable.id()) || leave_to_other_run(navigable, target_entry))
                        continue;
                    m_changing_navigables.append(make<ChangingNavigable>(navigable, target_entry));
                    auto& changing_navigable = *m_changing_navigables.last();
                    changing_navigable.displayed_document = navigable.active_document();
                    if (!navigable.active_document_is(target_entry))
                        m_traversable.queue_navigation_api_state_clear_task(*this, changing_navigable);
                    set_ongoing_navigation_to_traversal(navigable, target_entry);
                    if (!m_traversable.run_changing_navigable_history_step_job(*this, changing_navigable))
                        end_changing_navigable_job(changing_navigable);
                }
            }
        }

        // 2. Let changingNavigableContinuation be the result of dequeuing from changingNavigableContinuations.
        // 3. If changingNavigableContinuation is nothing, then continue.
        if (m_changing_navigable_continuations.is_empty()) {
            // AD-HOC: A server can take as long as it likes, so the run doesn't hold the session history traversal queue
            //         while only loads are left. A page's reply that it's ready to load comes first, as until then
            //         another run would find reload pending set.
            auto is_loading_only = all_of(m_changing_navigables, [](auto const& changing_navigable) {
                return !changing_navigable->has_pending_job() || changing_navigable->population.template has<ChangingNavigable::Populating>();
            });
            if (is_loading_only && m_navigation_type != Web::Bindings::NavigationType::Push && m_navigation_type != Web::Bindings::NavigationType::Replace)
                m_traversable.end_history_queue_turn(m_operation);
            return;
        }
        auto& changing_navigable_continuation = *m_changing_navigable_continuations.take_first();

        auto& navigable = changing_navigable_continuation.navigable();

        // AD-HOC: The spec has the continuation activate the target entry the job's task retained, without checking it
        //         against the session history again. But the sync navigations that jumped the queue above ran while the
        //         job was paused, and can have taken that entry out of the session history: A replace (replaceState
        //         during a reload, e.g.) puts a new entry in its slot, and a push clears it away with the rest of the
        //         forward history (pushState during a forward traversal, or while a navigation's own new entry is still
        //         ahead of the current step, e.g.), or with the oldest steps when it caps the session history
        //         (pushState during a reload, e.g.). Activating such an entry gives its doc a navigation API entry list
        //         without the document's own entry in it, and leaves the navigable on an entry that the session history
        //         doesn't have. So this looks the target entry up again. A replacement in the claimed slot is the entry
        //         to activate now. A navigation whose new entry is gone appends it again, after the pushed entry. So does
        //         a traversal forward that loaded a document, as the user or the page asked to see that. Any other
        //         traversal or reload whose slot is gone is stale — the push that cleared the slot owns the visible
        //         outcome.
        //         See https://github.com/whatwg/html/issues/12961.
        //
        //         Gecko/WebKit/Blink don't look a traversal's target up til the traversal runs, which is after any such
        //         pushState(): Gecko ChildSHistory::Go, WebKit ScheduledHistoryNavigation::fire, Blink
        //         NavigationControllerImpl::GoToOffsetFromRenderer. So in those, too, the push wins within a document.
        //         And they don't add a navigation's entry til the navigation commits, which is after any such
        //         pushState() as well: Gecko
        //         CanonicalBrowsingContext::SessionHistoryCommit, WebKit HistoryController::updateForStandardLoad,
        //         Blink NavigationControllerImpl::RendererDidNavigateToNewEntry.
        // NB: navigable's own sync navigations wait from step 8 on. So, none of them can change the entry after this.
        if (auto* target_entry = m_session_history.get_the_target_history_entry(navigable, target_step())) {
            NonnullRefPtr claimed_target_entry = changing_navigable_continuation.target_entry;
            if (is_in_claimed_slot(changing_navigable_continuation, *target_entry)) {
                // A push during a reload leaves the document it pushed from, whose URL the reload loaded. The entry that
                // it pushed takes that URL, for the address to be that of the page, and not the state for its own URL.
                if (target_entry->navigation_api_key != claimed_target_entry->navigation_api_key) {
                    auto& updates = changing_navigable_continuation.history_entry_updates;
                    if (!updates.url.has_value())
                        updates.url = claimed_target_entry->url;
                    updates.clear_classic_history_api_state = true;
                }
                // NB: The job follows a replacement, so that the entry recorded as the navigable's active one is the
                //     entry as the session history has it.
                changing_navigable_continuation.target_entry = *target_entry;
            } else if (m_committed_step.has_value()) {
                // The navigable has gone on from the traversal's step, while its document for it was loading.
                end_changing_navigable_job(changing_navigable_continuation);
                continue;
            } else if (m_navigation_type == Web::Bindings::NavigationType::Push || (m_is_forward_traversal && !navigable.active_document_is(*claimed_target_entry))) {
                append_the_claimed_target_entry_again(navigable, *claimed_target_entry);
            } else if (!m_navigation_type.has_value() || m_navigation_type == Web::Bindings::NavigationType::Traverse || m_navigation_type == Web::Bindings::NavigationType::Reload) {
                return_result(Web::HTML::HistoryStepResult::Applied);
                return;
            }
        }

        // 7. Let (scriptHistoryLength, scriptHistoryIndex) be the result of getting the history object length and
        //    index given traversable and targetStep.
        auto history_object_length_and_index = m_session_history.get_the_history_object_length_and_index(target_step(), *changing_navigable_continuation.target_entry, changing_navigable_continuation.history_entry_updates);

        // 8. Append navigable to navigablesThatMustWaitBeforeHandlingSyncNavigation.
        m_navigables_that_must_wait_before_handling_sync_navigation.set(changing_navigable_continuation.id);

        // 9. Let entriesForNavigationAPI be the result of getting session history entries for the navigation API
        //    given navigable and targetStep.
        auto entries_for_navigation_api = m_session_history.get_session_history_entries_for_the_navigation_api(navigable, target_step(), changing_navigable_continuation.history_entry_updates);
        if (!entries_for_navigation_api.has_value()) {
            // AD-HOC: The canonical mirror is reconciling the navigable, so its continuation cannot be applied.
            end_changing_navigable_job(changing_navigable_continuation);
            continue;
        }

        m_continuation_being_applied = &changing_navigable_continuation;
        changing_navigable_continuation.continuation = ChangingNavigable::Continuation {
            .history_object_length_and_index = history_object_length_and_index,
            .entries_for_navigation_api = entries_for_navigation_api.release_value(),
        };

        // 10. If changingNavigableContinuation's update-only is true, or targetEntry's document is displayedDocument:
        auto target_document = changing_navigable_continuation.target_document(*m_traversable.changing_job_endpoint(changing_navigable_continuation));
        if (changing_navigable_continuation.update_only || target_document == changing_navigable_continuation.displayed_document) {
            // 1. Set navigable's ongoing navigation to null.
            // NB: The canonical traversal claim is released when the continuation is applied. The queued task mirrors
            //     the null transition into the process-local projection.

            // 2. Queue a global task on the navigation and traversal task source given navigable's active window to
            //    perform afterPotentialUnloads.
            m_traversable.send_changing_navigable_continuation_task(m_operation, changing_navigable_continuation);
        }
        // 11. Otherwise:
        else {
            // 1. Assert: navigationType is not null.
            // AD-HOC: Except for a navigable created by a document repopulated for its entry, which displays its initial
            //         about:blank until an update for a navigable's creation or destruction restores the entry its nested
            //         history kept. See https://github.com/whatwg/html/issues/12724.
            VERIFY(m_navigation_type.has_value() || navigable.active_document().is_initial_about_blank());

            // 2. Deactivate displayedDocument, given userInvolvement, targetEntry, navigationType, and
            //    afterPotentialUnloads.
            m_traversable.deactivate_a_document_for_cross_document_navigation(m_operation, changing_navigable_continuation);
        }
        return;
    }

    // A traversal that no navigable had a document for goes nowhere. The tab stays at its step, so that the history goes
    // on from the page that the user sees.
    if (m_navigation_type == Web::Bindings::NavigationType::Traverse && !m_changing_navigables.is_empty() && !m_committed_step.has_value()) {
        m_traversable.finish_history_operation(m_operation_id);
        return;
    }

    update_nonchanging_navigables();
}

// A load settled, or a job ended, while the run was outside the session history traversal queue.
void ApplyHistoryStep::go_on_in_a_later_turn()
{
    // Navigables can have come and gone in the meantime, and those that have switched can have gone on.
    m_navigables_that_must_wait_before_handling_sync_navigation.clear();
    m_nonchanging_navigables_that_still_need_updates.clear();
    m_traversable.for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
        if (!changing_navigable(navigable.id()))
            m_nonchanging_navigables_that_still_need_updates.append(navigable.id());
        return IterationDecision::Continue;
    });
    process_changing_navigable_continuations();
}

// Whether targetEntry is where the entry that the job claimed was: that entry, or what replaced it. A reload is of a
// document, which can have pushed entries since.
bool ApplyHistoryStep::is_in_claimed_slot(ChangingNavigable const& changing_navigable, CanonicalSessionHistoryEntry const& target_entry) const
{
    auto const& claimed_target_entry = *changing_navigable.target_entry;
    return target_entry.document_state == claimed_target_entry.document_state
        && (target_entry.navigation_api_key == claimed_target_entry.navigation_api_key || m_navigation_type == Web::Bindings::NavigationType::Reload);
}

void ApplyHistoryStep::end_jobs_without_a_target()
{
    // NB: What loads for a traversal forward gets a step of its own once it's ready, if a push cleared the one it had.
    if (m_is_forward_traversal && !m_committed_step.has_value())
        return;

    auto ended_a_job = false;
    for (auto& changing_navigable : m_changing_navigables) {
        if (!changing_navigable->has_pending_job())
            continue;
        auto const* target_entry = m_session_history.get_the_target_history_entry(changing_navigable->navigable(), target_step());
        if (!target_entry || is_in_claimed_slot(*changing_navigable, *target_entry))
            continue;
        if (!m_committed_step.has_value()) {
            return_result(Web::HTML::HistoryStepResult::Applied);
            return;
        }
        end_changing_navigable_job(*changing_navigable);
        ended_a_job = true;
    }
    if (ended_a_job)
        process_changing_navigable_continuations();
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-cross-document-navigation
// A pushState that jumped the queue cleared the entry a navigation appended, or that a traversal goes forward to, as
// forward history, and took its step. So, we re-run the appending steps of finalizing a cross-doc navigation, against
// the session history as the push left it.
void ApplyHistoryStep::append_the_claimed_target_entry_again(CanonicalNavigable& navigable, CanonicalSessionHistoryEntry& claimed_target_entry)
{
    // 9.1. Clear the forward session history of traversable.
    // 9.2. Set targetStep to traversable's current session history step + 1.
    // 9.3. Set historyEntry's step to targetStep.
    // 9.4. Append historyEntry to targetEntries.
    m_step = m_session_history.push_session_history_entry(navigable, claimed_target_entry);
}

void ApplyHistoryStep::update_nonchanging_navigables()
{
    // NB: The run goes on each time that one of its jobs ends, which several can do once they are all complete.
    if (m_updated_nonchanging_navigables)
        return;
    m_updated_nonchanging_navigables = true;

    // 17. Let (scriptHistoryLength, scriptHistoryIndex) be the result of getting the history object length and index
    //     given traversable and targetStep.
    auto history_object_length_and_index = m_session_history.get_the_history_object_length_and_index(target_step());

    // AD-HOC: A navigable that has switched needs an update too if the history has changed since.
    for (auto const& changing_navigable : m_changing_navigables) {
        auto const& continuation = changing_navigable->continuation;
        if (continuation.has_value() && continuation->history_object_length_and_index != history_object_length_and_index)
            m_nonchanging_navigables_that_still_need_updates.append(changing_navigable->id);
    }

    // 18. For each navigable of nonchangingNavigablesThatStillNeedUpdates, queue a global task on the navigation and
    //     traversal task source given navigable's active window to run the steps:
    for (auto navigable_id : m_nonchanging_navigables_that_still_need_updates) {
        if (!m_traversable.update_nonchanging_navigable_history_step_state(*this, navigable_id, history_object_length_and_index))
            m_completed_nonchanging_jobs++;
    }

    // 19. Wait for completedNonchangingJobs to equal totalNonchangingJobs.
    if (m_completed_nonchanging_jobs == m_nonchanging_navigables_that_still_need_updates.size())
        set_current_session_history_step();
}

void ApplyHistoryStep::set_current_session_history_step()
{
    // AD-HOC: A reload, a replace, and an update for a navigable's creation or destruction apply to the step that was
    //         current when they started. A synchronous push that jumped the queue since then has moved the current step
    //         on, and it stays there.
    //         See https://github.com/whatwg/html/issues/12576.
    auto moves_current_step = m_navigation_type == Web::Bindings::NavigationType::Traverse || m_navigation_type == Web::Bindings::NavigationType::Push;
    if (!m_committed_step.has_value() && (moves_current_step || m_session_history.get_the_used_step(m_session_history.current_step()) == target_step())) {
        // 20. Set traversable's current session history step to targetStep.
        m_committed_step = target_step();
        m_session_history.set_current_session_history_step(*m_committed_step);
    }

    // 21. Return "applied".
    return_result(Web::HTML::HistoryStepResult::Applied);
}

void ApplyHistoryStep::abandon()
{
    for (auto& changing_navigable : m_changing_navigables) {
        if (changing_navigable->has_pending_job())
            end_changing_navigable_job(*changing_navigable);
    }
}

void ApplyHistoryStep::return_result(Web::HTML::HistoryStepResult result)
{
    m_traversable.finish_history_operation(m_operation_id, result);
}

// The document the job populated, or the one targetEntry's document state holds if the job's process hosts it.
RefPtr<CanonicalDocument> ChangingNavigable::target_document(WebContentPage const& job_page) const
{
    if (populated_document)
        return populated_document;
    if (auto const& document = target_entry->document_state->document; document && document->host().ptr() == &job_page)
        return document;
    return {};
}

RefPtr<NavigationLoader> ChangingNavigable::population_loader() const
{
    if (auto const* populating = population.get_pointer<Populating>())
        return populating->loader;
    return {};
}

Web::HTML::SessionHistoryEntryDescriptor ChangingNavigable::target_entry_descriptor(TraversableSessionHistory const& history) const
{
    auto descriptor = history.entry_descriptor(*target_entry);
    descriptor.document_state.reload_pending = target_entry_reload_pending;
    descriptor.document_state.reload_bypasses_cache = target_entry_reload_bypasses_cache;
    return descriptor;
}

void ApplyHistoryStep::set_ongoing_navigation_to_traversal(CanonicalNavigable& navigable, CanonicalSessionHistoryEntry const& target_entry)
{
    // AD-HOC: As in browsers, a push or replace leaves the ongoing navigation alone: a newer navigation goes on, and
    //         commits after it. So does a same-document traversal, where the spec sets "traversal" and so drops the
    //         navigation. See https://github.com/whatwg/html/issues/12581.
    // NB: An update for a navigable's creation or destruction changes the document of no navigable but one its creation
    //     already marked as traversing.
    if (m_navigation_type != Web::Bindings::NavigationType::Traverse && m_navigation_type != Web::Bindings::NavigationType::Reload)
        return;
    if (navigable.active_document_is(target_entry) && !target_entry.document_state->reload_pending)
        return;

    // AD-HOC: A navigation admitted after a reload goes on, as the newest, and the reload leaves the navigable to it,
    //         its target entry being current already. A traversal that crosses documents has made current an entry
    //         whose document only it activates, and aborts the navigation, as specified. The specification's traversal
    //         queue does not model Ladybird's independently admitted UI-process navigations.
    //         See https://github.com/whatwg/html/issues/12581.
    if (m_navigation_type == Web::Bindings::NavigationType::Reload) {
        auto ongoing_navigation_id = navigable.ongoing_navigation_id();
        auto ongoing_navigation = ongoing_navigation_id.has_value() ? navigable.navigation_with_id(*ongoing_navigation_id) : nullptr;
        if (ongoing_navigation && ongoing_navigation->sequence_number > m_operation_sequence_number)
            return;
    }

    // The marker cancels navigation-start requests that arrive while this operation is on the traversal queue, matching
    // navigate()'s "if navigable's ongoing navigation is 'traversal', then return".
    navigable.set_ongoing_navigation_to_traversal(m_operation_id);
}

ApplyHistoryStep* ApplyHistoryStep::other_run_loading_for(CanonicalNavigable const& navigable) const
{
    auto const* traversal = navigable.ongoing_navigation().get_pointer<OngoingTraversal>();
    return traversal && traversal->operation_id != m_operation_id ? m_traversable.find_history_step_run(traversal->operation_id) : nullptr;
}

// A frame that a traversal restored can still be loading. It goes on if this run is to a step with the same entry for it.
// The run that loads another entry ends.
bool ApplyHistoryStep::leave_to_other_run(CanonicalNavigable const& navigable, CanonicalSessionHistoryEntry const& target_entry)
{
    auto* run = other_run_loading_for(navigable);
    if (!run)
        return false;
    if (auto const* job = run->changing_navigable(navigable.id()); job && job->target_entry.ptr() == &target_entry)
        return true;
    m_traversable.finish_history_operation(run->m_operation_id);
    return false;
}

ChangingNavigable* ApplyHistoryStep::changing_navigable(Web::HTML::CrossProcessId navigable_id) const
{
    auto it = m_changing_navigables.find_if([&](auto const& changing_navigable) { return changing_navigable->id == navigable_id; });
    return it == m_changing_navigables.end() ? nullptr : it->ptr();
}

}
