/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/CheckUnloadingCanceledState.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/Navigation.h>
#include <LibWeb/HTML/SessionHistoryEntry.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Platform/Timer.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(CheckUnloadingCanceledState);

CheckUnloadingCanceledState::CheckUnloadingCanceledState(
    GC::Ref<Page> page,
    CrossProcessId check_id,
    UnloadPromptShown unload_prompt_shown,
    GC::Ref<GC::Function<void(Result, UnloadPromptShown)>> callback)
    : m_unload_prompt_shown(unload_prompt_shown)
    , m_page(page)
    , m_check_id(check_id)
    , m_callback(callback)
    , m_timeout(Platform::Timer::create_single_shot(heap(), AK::Duration::from_milliseconds(TIMEOUT_MS), GC::create_function(heap(), GC::captures(*this), [](auto& self) {
        if (!self.m_completed) {
            if (self.m_page->pending_dialog() == Page::PendingDialog::BeforeUnload) {
                self.m_timeout->restart();
                return;
            }
            dbgln("FIXME: check_if_unloading_is_canceled timed out");
            self.finish(Result::Continue);
        }
    })))
{
    m_page->add_unloading_canceled_check({}, *this);
    m_timeout->start();
}

void CheckUnloadingCanceledState::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_page);
    visitor.visit(m_callback);
    visitor.visit(m_timeout);
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#checking-if-unloading-is-canceled
void CheckUnloadingCanceledState::run_traversal_steps(LocalTraversableNavigable& traversable, NonnullRefPtr<SessionHistoryEntry> target_entry, UserNavigationInvolvement user_involvement, bool needs_beforeunload)
{
    // 4.3.4. Queue a global task on the navigation and traversal task source given traversable's active window to perform the following steps:
    queue_global_task(Task::Source::NavigationAndTraversal, relevant_settings_object(*traversable.active_window()), GC::create_function(heap(), GC::captures(*this, traversable, move(target_entry), user_involvement, needs_beforeunload), [](auto& self, auto& traversable, auto& target_entry, auto& user_involvement, auto& needs_beforeunload) {
        // 1. If needsBeforeunload is true:
        if (needs_beforeunload) {
            // 1. Let (unloadPromptShownForThisDocument, unloadPromptCanceledByThisDocument) be the result of running the steps to fire beforeunload given traversable's active document and false.
            auto [unload_prompt_shown_for_this_document, unload_prompt_canceled_by_this_document] = traversable.active_document()->steps_to_fire_beforeunload(false, self.m_check_id);

            // 2. If unloadPromptShownForThisDocument is true, then set unloadPromptShown to true.
            if (unload_prompt_shown_for_this_document)
                self.m_unload_prompt_shown = UnloadPromptShown::Yes;

            // 3. If unloadPromptCanceledByThisDocument is true, then set finalStatus to "canceled-by-beforeunload".
            if (unload_prompt_canceled_by_this_document)
                self.m_final_status = Result::CanceledByBeforeUnload;
        }

        // 2. If finalStatus is "canceled-by-beforeunload", then abort these steps.
        if (self.m_final_status == Result::CanceledByBeforeUnload) {
            self.finish(self.m_final_status);
            return;
        }

        // 3. Let navigation be traversable's active window's navigation API.
        VERIFY(traversable.active_window());
        auto navigation = traversable.active_window()->navigation();

        // 4. Let navigateEventResult be the result of firing a traverse navigate event at navigation given targetEntry and userInvolvementForNavigateEvent.
        auto navigate_event_result = navigation->fire_a_traverse_navigate_event(*target_entry, user_involvement, self.m_check_id);

        // 5. If navigateEventResult is false, then set finalStatus to "canceled-by-navigate".
        if (!navigate_event_result)
            self.m_final_status = Result::CanceledByNavigate;

        // 6. Set eventsFired to true.
        self.finish(self.m_final_status);
    }));
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#checking-if-unloading-is-canceled
void CheckUnloadingCanceledState::fire_beforeunload(Vector<GC::Root<LocalNavigable>> const& navigables)
{
    // 5. Let totalTasks be the size of documentsToFireBeforeunload.
    // 6. Let completedTasks be 0.
    m_remaining_tasks = navigables.size();
    if (m_remaining_tasks == 0) {
        finish(m_final_status);
        return;
    }

    // 7. For each document of documentsToFireBeforeunload, queue a global task on the navigation and traversal task source given document's relevant global object to run the steps:
    for (auto const& navigable : navigables) {
        // AD-HOC: Queue with a null document instead of using queue_global_task. Tasks associated with a document
        //         are only runnable when fully active. In the async state machine, documents can become non
        //         fully-active between queue and execution time, causing the task to be permanently stuck.
        //         A null-document task is always runnable; we check validity inside.
        queue_a_task(Task::Source::NavigationAndTraversal, nullptr, nullptr, GC::create_function(heap(), GC::captures(*this, *navigable->active_document()), [](auto& self, auto& document) {
            if (document.has_been_destroyed() || !document.is_fully_active()) {
                self.did_complete_task();
                return;
            }

            // 1. Let (unloadPromptShownForThisDocument, unloadPromptCanceledByThisDocument) be the result of running the steps to fire beforeunload given document and unloadPromptShown.
            auto [unload_prompt_shown_for_this_document, unload_prompt_canceled_by_this_document] = document.steps_to_fire_beforeunload(self.m_unload_prompt_shown == UnloadPromptShown::Yes, self.m_check_id);

            // 2. If unloadPromptShownForThisDocument is true, then set unloadPromptShown to true.
            if (unload_prompt_shown_for_this_document)
                self.m_unload_prompt_shown = UnloadPromptShown::Yes;

            // 3. If unloadPromptCanceledByThisDocument is true, then set finalStatus to "canceled-by-beforeunload".
            if (unload_prompt_canceled_by_this_document)
                self.m_final_status = Result::CanceledByBeforeUnload;

            // 4. Increment completedTasks.
            self.did_complete_task();
        }));
    }
}

void CheckUnloadingCanceledState::did_complete_task()
{
    VERIFY(m_remaining_tasks > 0);
    if (--m_remaining_tasks > 0)
        return;

    // 8. Wait for completedTasks to be totalTasks.

    // 9. Return finalStatus.
    finish(m_final_status);
}

void CheckUnloadingCanceledState::finish(Result final_result)
{
    if (m_completed)
        return;
    m_completed = true;
    m_timeout->stop();
    m_page->remove_unloading_canceled_check({}, *this);
    m_callback->function()(final_result, m_unload_prompt_shown);
}

}
