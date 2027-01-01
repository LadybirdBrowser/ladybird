/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/HashTable.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Vector.h>
#include <AK/WeakPtr.h>
#include <LibCore/Promise.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/Export.h>

namespace WebView {

class CanonicalSessionHistoryEntry;

// The steps resolve the promise they are given once they are complete.
using SessionHistoryTraversalSteps = Function<void(NonnullRefPtr<Core::Promise<Empty>>)>;

// https://html.spec.whatwg.org/multipage/document-sequences.html#tn-session-history-traversal-queue
class WEBVIEW_API SessionHistoryTraversalQueue
    : public Weakable<SessionHistoryTraversalQueue> {
    AK_MAKE_NONCOPYABLE(SessionHistoryTraversalQueue);
    AK_MAKE_NONMOVABLE(SessionHistoryTraversalQueue);

public:
    AK_ALLOC_WITH_KMALLOC;

    // Steps don't hold the queue while they load documents. Others run then, but for those that wait for them.
    enum class WaitFor : u8 {
        Nothing,
        // For steps that count from the position that a traversal is to reach.
        RunningTraversal,
        // For what script asks for, in the order that it does, and for what needs the history to be settled.
        AllLoads,
    };

    // The callback tells whether there is something to wait for.
    explicit SessionHistoryTraversalQueue(Function<bool(WaitFor)> has_to_wait_for = {})
        : m_has_to_wait_for(move(has_to_wait_for))
    {
    }

    struct Item {
        // Present for synchronous navigation steps, empty for plain algorithm steps.
        Optional<Web::HTML::CrossProcessId> target_navigable;
        SessionHistoryTraversalSteps steps;
        u64 sequence_number { 0 };
        // The entry synchronous navigation steps finalize.
        RefPtr<CanonicalSessionHistoryEntry> target_entry;
        WaitFor wait_for { WaitFor::Nothing };
    };

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#tn-append-session-history-traversal-steps
    void append_session_history_traversal_steps(SessionHistoryTraversalSteps, WaitFor = WaitFor::Nothing);

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#tn-append-session-history-sync-nav-steps
    void append_session_history_synchronous_navigation_steps(Web::HTML::CrossProcessId target_navigable, RefPtr<CanonicalSessionHistoryEntry> target_entry, SessionHistoryTraversalSteps);
    void for_each_synchronous_navigation_target_entry(Web::HTML::CrossProcessId target_navigable, Function<void(CanonicalSessionHistoryEntry&)> const&) const;

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#sync-navigations-jump-queue
    Optional<Item> take_first_synchronous_navigation_steps_not_targeting(HashTable<Web::HTML::CrossProcessId> const& excluded_navigables);
    Optional<Item> take_first_synchronous_navigation_steps_not_targeting(Function<bool(Web::HTML::CrossProcessId const&)> const& is_excluded, u64 maximum_sequence_number);

    // Takes the synchronous navigation steps of a navigable that end with those that finalize the given entry, if any do.
    Vector<Item> take_synchronous_navigation_steps_through(Web::HTML::CrossProcessId target_navigable, Web::HTML::SessionHistoryEntryIdentity const& last_target_entry);

    // Runs steps taken from the queue while others are running. The queue goes on once both have ended.
    // Returns whether the steps ended synchronously. If they didn't, on_end is called once they do.
    [[nodiscard]] bool run_nested_steps(Item, Function<void()> on_end);

    // https://html.spec.whatwg.org/multipage/document-sequences.html#tn-running-nested-apply-history-step
    bool is_running_nested_steps() const { return is_pending(m_running_nested_steps); }

    u64 last_enqueued_sequence_number() const { return m_last_enqueued_sequence_number; }

    bool current_item_is_synchronous_navigation_steps() const { return m_current_item_is_synchronous_navigation_steps; }

    bool is_empty() const { return m_algorithm_set.is_empty(); }
    bool is_running_steps() const { return is_pending(m_running_steps) || is_running_nested_steps(); }

    void schedule_processing();

private:
    static bool is_pending(RefPtr<Core::Promise<Empty>> const& steps) { return steps && !steps->is_resolved() && !steps->is_rejected(); }

    void process_queue();

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#session-history-traversal-parallel-queue-algorithm-set
    Vector<Item> m_algorithm_set;
    Function<bool(WaitFor)> m_has_to_wait_for;
    u64 m_last_enqueued_sequence_number { 0 };

    bool m_processing_scheduled { false };
    bool m_current_item_is_synchronous_navigation_steps { false };
    RefPtr<Core::Promise<Empty>> m_running_steps;
    RefPtr<Core::Promise<Empty>> m_running_nested_steps;
};

}
