/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AnyOf.h>
#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/Vector.h>
#include <LibWebCommon/HTML/ApplyHistoryStep.h>
#include <LibWebCommon/HTML/HistoryHandlingBehavior.h>
#include <LibWebCommon/HTML/SessionHistoryEntryDescriptor.h>
#include <LibWebCommon/HTML/UserNavigationInvolvement.h>
#include <LibWebView/CanonicalSessionHistoryEntry.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView {

inline constexpr size_t MAX_NESTED_HISTORY_DEPTH = 16;

// The entry that a visit selects for a navigable, and below it, those for the child navigables of the entry's document.
// The nodes for a document state's child navigables are the same ones, in creation order, in every visit that selects an
// entry of that document state.
struct VisitNode {
    // Unused for the traversable itself.
    Web::HTML::CrossProcessId navigable_id;
    NonnullRefPtr<CanonicalSessionHistoryEntry> entry;
    Vector<VisitNode> children;
};

// What one used step displays. The step identifies the visit for as long as it exists, whatever its position.
struct Visit {
    i32 step { 0 };
    VisitNode top;
};

// An entry with its step, which is that of the first visit that selects it.
struct SteppedSessionHistoryEntry {
    i32 step { 0 };
    NonnullRefPtr<CanonicalSessionHistoryEntry> entry;
};

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#nested-history
struct NestedHistory {
    Web::HTML::CrossProcessId id;
    Vector<SteppedSessionHistoryEntry> entries;
};

// NB: The UI process holds the traversable's session history, so that it survives WebContent process swaps and crash
//     recovery. Entries cross to WebContent and to session storage as descriptors.
//
// AD-HOC: The specification has a list of entries for each navigable, and a step for each entry. This has the list of
//         used steps instead, each with the entries it selects. The entries of a navigable, their steps, and the nested
//         histories of a document state are derived from that.
//
// https://html.spec.whatwg.org/multipage/document-sequences.html#tn-session-history-entries
// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-all-used-history-steps
class WEBVIEW_API TraversableSessionHistory {
public:
    struct TraversalTarget {
        size_t target_step_index { 0 };
        bool changes_top_level_entry { false };
    };

    explicit TraversableSessionHistory(NonnullRefPtr<CanonicalSessionHistoryEntry> initial_history_entry);
    TraversableSessionHistory(TraversableSessionHistory&&) = default;
    TraversableSessionHistory& operator=(TraversableSessionHistory&&) = default;

    size_t size() const { return top_level_entries().size(); }
    size_t used_step_count() const { return m_visits.size(); }
    i32 current_step() const { return m_current_session_history_step; }
    // The index in the used steps of the used step the current step resolves to.
    size_t current_used_step_index() const;
    // The step that traversing the history by delta applies, if there is one.
    [[nodiscard]] Optional<i32> step_at_delta(int delta) const;
    // The step delta away from used_step, if both are used.
    [[nodiscard]] Optional<i32> step_at_delta_from(i32 used_step, int delta) const;
    size_t current_top_level_entry_index() const;

    bool initialize_for_testing(Vector<Web::HTML::SessionHistoryEntryDescriptor>, Vector<i32> used_steps, size_t current_used_step_index);
    [[nodiscard]] ErrorOr<void> restore_from_ui_snapshot(Vector<Web::HTML::SessionHistoryEntryDescriptor> entries, Vector<i32> used_steps, size_t current_used_step_index, Function<Web::HTML::CrossProcessId()> allocate_cross_process_id, Vector<Web::HTML::CrossProcessId> const& document_states_holding_local_file_content = {});
    // A copy for another traversable, whose document states and navigables have identities of their own.
    [[nodiscard]] TraversableSessionHistory copy_with_fresh_ids(Function<Web::HTML::CrossProcessId()> const& allocate_cross_process_id) const;
    // Appends a nested history of entry to parent_document_state's. Changes nothing if parent_navigable has no entry of it.
    [[nodiscard]] bool add_nested_history(CanonicalNavigable const& parent_navigable, CanonicalDocumentState const& parent_document_state, Web::HTML::CrossProcessId child_navigable_id, NonnullRefPtr<CanonicalSessionHistoryEntry>);
    bool remove_nested_history(CanonicalNavigable const& parent_navigable, Web::HTML::CrossProcessId parent_document_state_id, Web::HTML::CrossProcessId child_navigable_id);
    // Gives a nested history of parent_document_state's to another navigable.
    void set_nested_history_id(CanonicalDocumentState const& parent_document_state, Web::HTML::CrossProcessId id, Web::HTML::CrossProcessId new_id);
    // The nested histories of the document state an entry had don't apply to the one it has now.
    void did_replace_document_state_of(CanonicalSessionHistoryEntry const&);
    void clear_the_forward_session_history();
    // Clears the forward session history, then appends entry to navigable's session history entries at the step after
    // the current one, which it returns. If the current step doesn't display navigable, the new one displays what
    // navigable was last displayed in.
    i32 push_session_history_entry(CanonicalNavigable const&, NonnullRefPtr<CanonicalSessionHistoryEntry>);
    // Replaces entry_to_replace in navigable's session history entries with entry, at its step. Changes nothing if
    // entry_to_replace is not among them. A step that then displays the same as the one before it is no longer used.
    bool replace_session_history_entry(CanonicalNavigable const&, CanonicalSessionHistoryEntry const& entry_to_replace, NonnullRefPtr<CanonicalSessionHistoryEntry>);
    void update_directive_state_value(Web::HTML::CrossProcessId, Optional<String>);
    Vector<Web::HTML::SessionHistoryEntryDescriptor> entries() const;
    Web::HTML::SessionHistoryEntryDescriptor entry_descriptor(CanonicalSessionHistoryEntry const&) const;
    // The traversable's entries. One that is returned to after another, without a traversal, is listed at both steps.
    Vector<SteppedSessionHistoryEntry> top_level_entries() const;
    Vector<NestedHistory> nested_histories(CanonicalDocumentState const&) const;
    [[nodiscard]] Optional<i32> step_of(CanonicalSessionHistoryEntry const&) const;
    Vector<Web::HTML::CrossProcessId> document_states_holding_local_file_content() const;
    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-all-used-history-steps
    Vector<i32> used_steps() const;

    [[nodiscard]] bool has_only_top_level_used_steps() const;
    [[nodiscard]] Optional<TraversalTarget> traversal_target_for_step(i32 step) const;
    [[nodiscard]] Optional<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>> get_session_history_entries(CanonicalNavigable const&) const;
    [[nodiscard]] i32 get_the_used_step(i32 step) const;
    [[nodiscard]] CanonicalSessionHistoryEntry* get_the_target_history_entry(CanonicalNavigable const&, i32 step) const;
    [[nodiscard]] Web::HTML::HistoryObjectLengthAndIndex get_the_history_object_length_and_index(i32 step) const;
    // As it will be once target_entry_updates are applied to target_entry.
    [[nodiscard]] Web::HTML::HistoryObjectLengthAndIndex get_the_history_object_length_and_index(i32 step, CanonicalSessionHistoryEntry const& target_entry, Web::HTML::HistoryEntryUpdates const& target_entry_updates) const;
    [[nodiscard]] Optional<Vector<Web::HTML::SessionHistoryEntryDescriptor>> get_session_history_entries_for_the_navigation_api(CanonicalNavigable const&, i32 target_step, Web::HTML::HistoryEntryUpdates const& target_entry_updates = {}) const;
    [[nodiscard]] Vector<CanonicalNavigable&> get_all_navigables_whose_current_session_history_entry_will_change_or_reload(CanonicalNavigable& traversable, i32 target_step) const;
    [[nodiscard]] Vector<Web::HTML::CrossProcessId> get_all_navigables_that_might_experience_a_cross_document_traversal(CanonicalNavigable const& traversable, i32 target_step) const;
    [[nodiscard]] Vector<Web::HTML::CrossProcessId> get_all_navigables_that_only_need_history_object_length_index_update(CanonicalNavigable const& traversable, i32 target_step) const;
    void set_current_session_history_step(i32 step)
    {
        VERIFY(any_of(m_visits, [&](auto const& visit) { return visit.step == step; }));
        m_current_session_history_step = step;
    }
    [[nodiscard]] CanonicalSessionHistoryEntry& current_entry() const;
    [[nodiscard]] CanonicalSessionHistoryEntry* entry_at(size_t index) const;
    [[nodiscard]] CanonicalSessionHistoryEntry* top_level_entry_for_step(i32 step) const;

private:
    // Where a navigable's nodes are: the top of each visit, or the child with its ID of each node that selects an entry
    // of the document state holding it.
    struct NodePosition {
        CanonicalDocumentState const* parent_document_state { nullptr };
        Web::HTML::CrossProcessId navigable_id;
    };

    TraversableSessionHistory(Vector<Visit> visits, i32 current_session_history_step);

    Optional<NodePosition> find_node_position(CanonicalNavigable const&) const;
    static VisitNode const* node_at(Visit const&, NodePosition const&);
    static VisitNode* node_at(Visit& visit, NodePosition const& position) { return const_cast<VisitNode*>(node_at(static_cast<Visit const&>(visit), position)); }
    static void select_position(VisitNode& target, VisitNode const& source, NodePosition const&);

    Vector<SteppedSessionHistoryEntry> entries_at(NodePosition const&) const;
    size_t index_of_used_step(i32 step) const;
    void remove_repeated_visits();

    // Never empty, and in the order of their steps.
    Vector<Visit> m_visits;

    // https://html.spec.whatwg.org/multipage/document-sequences.html#tn-current-session-history-step
    // NB: A step that removing a navigable or replacing an entry made unused stays until applying the history step
    //     resolves it to the used step at or before it, as getting the used step does.
    i32 m_current_session_history_step { 0 };
};

struct SessionHistorySnapshot {
    Vector<Web::HTML::SessionHistoryEntryDescriptor> entries;
    Vector<i32> used_steps;
    size_t current_used_step_index { 0 };
    Vector<Web::HTML::CrossProcessId> document_states_holding_local_file_content;
};

WEBVIEW_API ErrorOr<void> validate_snapshot_is_restorable(Vector<Web::HTML::SessionHistoryEntryDescriptor> const& entries, Vector<i32> const& used_steps, size_t current_used_step_index);
WEBVIEW_API URL::URL display_url_for_session_history_entry(Web::HTML::SessionHistoryEntryDescriptor const&, bool include_fragment_directive = true);

}
