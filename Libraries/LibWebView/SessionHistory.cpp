/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/AnyOf.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/NumericLimits.h>
#include <AK/QuickSort.h>
#include <AK/StringBuilder.h>
#include <LibURL/Parser.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/SessionHistory.h>

namespace WebView {

URL::URL display_url_for_session_history_entry(Web::HTML::SessionHistoryEntryDescriptor const& entry, bool include_fragment_directive)
{
    auto displayed_url = entry.url;
    if (!include_fragment_directive || !entry.directive_state_value.has_value())
        return displayed_url;

    StringBuilder fragment;
    if (displayed_url.fragment().has_value())
        fragment.append(*displayed_url.fragment());
    fragment.append(":~:"sv);
    fragment.append(*entry.directive_state_value);
    auto fragment_string = MUST(fragment.to_string());
    displayed_url.set_fragment(fragment_string.bytes_as_string_view());
    return displayed_url;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-all-used-history-steps
static Vector<i32> get_all_used_history_steps(Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const& traversable_session_history_entries)
{
    // 1. Assert: this is running within traversable's session history traversal queue.

    // 2. Let steps be an empty ordered set of non-negative integers.
    OrderedHashTable<i32> steps;

    // 3. Let entryLists be the ordered set « traversable's session history entries ».
    Vector<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const*> entry_lists { &traversable_session_history_entries };

    // 4. For each entryList of entryLists:
    for (size_t i = 0; i < entry_lists.size(); ++i) {
        auto const* entry_list = entry_lists[i];

        // 1. For each entry of entryList:
        for (auto const& entry : *entry_list) {
            // 1. Append entry's step to steps.
            steps.set(entry->step);

            // 2. For each nestedHistory of entry's document state's nested histories, append
            //    nestedHistory's entries list to entryLists.
            for (auto const& nested_history : entry->document_state->nested_histories) {
                if (!entry_lists.contains_slow(&nested_history.entries))
                    entry_lists.append(&nested_history.entries);
            }
        }
    }

    // 5. Return steps, sorted.
    auto sorted_steps = steps.values();
    quick_sort(sorted_steps);
    return sorted_steps;
}

static bool entries_have_nested_histories(Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const& entries)
{
    for (auto const& entry : entries) {
        if (!entry->document_state->nested_histories.is_empty())
            return true;
    }
    return false;
}

static Optional<size_t> top_level_entry_index_for_step(Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const& entries, i32 step)
{
    Optional<size_t> result;
    for (size_t i = 0; i < entries.size(); ++i) {
        if (entries[i]->step > step)
            break;
        result = i;
    }
    return result;
}

static ErrorOr<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>> entries_from_descriptors(Vector<Web::HTML::SessionHistoryEntryDescriptor> const& descriptors)
{
    CanonicalSessionHistoryEntry::DocumentStates document_states;
    Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> entries;
    entries.ensure_capacity(descriptors.size());
    for (auto const& descriptor : descriptors)
        entries.unchecked_append(TRY(CanonicalSessionHistoryEntry::create_from_descriptor(descriptor, document_states)));
    return entries;
}

static bool steps_are_valid(Vector<i32> const& steps)
{
    Optional<i32> previous_step;
    for (auto const& step : steps) {
        if (step < 0)
            return false;
        if (previous_step.has_value() && step <= *previous_step)
            return false;
        previous_step = step;
    }
    return true;
}

static bool entries_are_valid(Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const& entries)
{
    Optional<i32> previous_step;
    for (auto const& entry : entries) {
        if (entry->step < 0)
            return false;
        if (previous_step.has_value() && entry->step <= *previous_step)
            return false;
        for (auto const& nested_history : entry->document_state->nested_histories) {
            if (!entries_are_valid(nested_history.entries))
                return false;
        }
        previous_step = entry->step;
    }
    return true;
}

static bool nesting_depth_is_valid(Vector<Web::HTML::SessionHistoryEntryDescriptor> const& entries, size_t depth = 0)
{
    if (depth > MAX_NESTED_HISTORY_DEPTH)
        return false;

    for (auto const& entry : entries) {
        for (auto const& nested_history : entry.document_state.nested_histories) {
            if (!nesting_depth_is_valid(nested_history.entries, depth + 1))
                return false;
        }
    }
    return true;
}

static CanonicalSessionHistoryEntry* entry_for_step_in_entry_list(Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const& entries, i32 step)
{
    CanonicalSessionHistoryEntry* result = nullptr;
    for (auto const& entry : entries) {
        if (entry->step > step)
            break;
        result = entry.ptr();
    }
    return result;
}

// A step found only under an inactive nested sibling (off the greatest-step<=target path) is not reachable.
static bool active_path_reaches_step(CanonicalSessionHistoryEntry const& active_entry, i32 step)
{
    if (active_entry.step == step)
        return true;
    for (auto const& nested_history : active_entry.document_state->nested_histories) {
        auto const* active_nested_entry = entry_for_step_in_entry_list(nested_history.entries, step);
        if (active_nested_entry && active_path_reaches_step(*active_nested_entry, step))
            return true;
    }
    return false;
}

ErrorOr<void> validate_snapshot_is_restorable(Vector<Web::HTML::SessionHistoryEntryDescriptor> const& descriptors, Vector<i32> const& used_steps, size_t current_used_step_index)
{
    if (descriptors.is_empty() || used_steps.is_empty() || current_used_step_index >= used_steps.size() || !nesting_depth_is_valid(descriptors))
        return Error::from_string_literal("Session history snapshot is structurally invalid");

    auto entries_or_error = entries_from_descriptors(descriptors);
    if (entries_or_error.is_error())
        return Error::from_string_literal("Session history snapshot is structurally invalid");
    auto entries = entries_or_error.release_value();
    if (!entries_are_valid(entries) || !steps_are_valid(used_steps) || get_all_used_history_steps(entries) != used_steps)
        return Error::from_string_literal("Session history snapshot is structurally invalid");

    for (auto step : used_steps) {
        auto top_level_entry_index = top_level_entry_index_for_step(entries, step);
        if (!top_level_entry_index.has_value() || !active_path_reaches_step(*entries[*top_level_entry_index], step))
            return Error::from_string_literal("Session history snapshot has a used step that is not reachable");
    }

    auto current_top_level_entry_index = top_level_entry_index_for_step(entries, used_steps[current_used_step_index]);
    if (!entries[*current_top_level_entry_index]->document_state->ever_populated)
        return Error::from_string_literal("Session history snapshot's current entry has no document state");

    return {};
}

// AD-HOC: The back counterpart of clearing the forward session history, which removes every step before step.
// See: https://github.com/whatwg/html/issues/8620#issuecomment-1352745250
static void clear_back_session_history_entries(Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>& entries, i32 step)
{
    // 1. Let entryLists be the ordered set « traversable's session history entries ».
    Vector<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>*> entry_lists { &entries };

    // 2. For each entryList of entryLists:
    while (!entry_lists.is_empty()) {
        auto* entry_list = entry_lists.take_first();

        // 1. Let shownEntry be the last session history entry of entryList that has a step less than or equal to
        //    step, if any.
        RefPtr<CanonicalSessionHistoryEntry> shown_entry;
        for (auto& entry : *entry_list) {
            if (entry->step <= step)
                shown_entry = entry;
        }

        // 2. Remove every session history entry other than shownEntry from entryList that has a step less than step.
        entry_list->remove_all_matching([&](auto const& entry) {
            return entry != shown_entry && entry->step < step;
        });

        // 3. If shownEntry is non-null, then set shownEntry's step to step.
        if (shown_entry)
            shown_entry->step = step;

        // 4. For each entry of entryList:
        for (auto& entry : *entry_list) {
            // 1. For each nestedHistory of entry's document state's nested histories, append
            //    nestedHistory's entries list to entryLists.
            for (auto& nested_history : entry->document_state->nested_histories) {
                if (!entry_lists.contains_slow(&nested_history.entries))
                    entry_lists.append(&nested_history.entries);
            }
        }
    }
}

bool TraversableSessionHistory::initialize_for_testing(Vector<Web::HTML::SessionHistoryEntryDescriptor> entries, Vector<i32> used_steps, size_t current_used_step_index)
{
    if (entries.is_empty() || current_used_step_index >= used_steps.size())
        return false;
    auto canonical_entries = entries_from_descriptors(entries);
    if (canonical_entries.is_error() || get_all_used_history_steps(canonical_entries.value()) != used_steps)
        return false;

    m_entries = canonical_entries.release_value();
    m_current_session_history_step = used_steps[current_used_step_index];
    return true;
}

TraversableSessionHistory::TraversableSessionHistory(NonnullRefPtr<CanonicalSessionHistoryEntry> initial_history_entry)
{
    m_entries.append(move(initial_history_entry));
}

static void assign_fresh_ids_to_restored_entries(Vector<Web::HTML::SessionHistoryEntryDescriptor>& entries, Function<Web::HTML::CrossProcessId()> const& allocate_cross_process_id, HashMap<Web::HTML::CrossProcessId, Web::HTML::CrossProcessId>& assigned_ids)
{
    for (auto& entry : entries) {
        entry.document_state.id = assigned_ids.ensure(entry.document_state.id, [&] { return allocate_cross_process_id(); });
        for (auto& nested_history : entry.document_state.nested_histories) {
            nested_history.id = assigned_ids.ensure(nested_history.id, [&] { return allocate_cross_process_id(); });
            assign_fresh_ids_to_restored_entries(nested_history.entries, allocate_cross_process_id, assigned_ids);
        }
    }
}

static void for_each_document_state(Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const& entries, Function<void(CanonicalDocumentState&)> const& callback)
{
    for (auto const& entry : entries) {
        callback(*entry->document_state);
        for (auto const& nested_history : entry->document_state->nested_histories)
            for_each_document_state(nested_history.entries, callback);
    }
}

ErrorOr<void> TraversableSessionHistory::restore_from_ui_snapshot(Vector<Web::HTML::SessionHistoryEntryDescriptor> entries, Vector<i32> used_steps, size_t current_used_step_index, Function<Web::HTML::CrossProcessId()> allocate_cross_process_id, Vector<Web::HTML::CrossProcessId> const& document_states_holding_local_file_content, Vector<Web::HTML::CrossProcessId> const& document_states_with_browser_html)
{
    TRY(validate_snapshot_is_restorable(entries, used_steps, current_used_step_index));

    HashMap<Web::HTML::CrossProcessId, Web::HTML::CrossProcessId> assigned_ids;
    assign_fresh_ids_to_restored_entries(entries, allocate_cross_process_id, assigned_ids);
    m_entries = TRY(entries_from_descriptors(entries));
    m_current_session_history_step = used_steps[current_used_step_index];

    auto set_flag_on_restored_document_states = [&](Vector<Web::HTML::CrossProcessId> const& ids, bool CanonicalDocumentState::* flag) {
        HashTable<Web::HTML::CrossProcessId> restored_ids;
        for (auto id : ids) {
            if (auto restored_id = assigned_ids.get(id); restored_id.has_value())
                restored_ids.set(*restored_id);
        }
        if (restored_ids.is_empty())
            return;
        for_each_document_state(m_entries, [&](CanonicalDocumentState& document_state) {
            if (restored_ids.contains(document_state.id))
                document_state.*flag = true;
        });
    };
    set_flag_on_restored_document_states(document_states_holding_local_file_content, &CanonicalDocumentState::held_local_file_content);
    set_flag_on_restored_document_states(document_states_with_browser_html, &CanonicalDocumentState::is_browser_html);
    return {};
}

bool TraversableSessionHistory::remove_nested_history(CanonicalNavigable const& parent_navigable, Web::HTML::CrossProcessId parent_document_state_id, Web::HTML::CrossProcessId child_navigable_id)
{
    // https://html.spec.whatwg.org/multipage/document-sequences.html#destroy-a-child-navigable
    // Let parentDocState be container's node navigable's active session history entry's document state. The live
    // parent entry was read before these traversal steps were appended, so use the reported stable document-state
    // identity instead of resolving the UI's current step again when the IPC request arrives.
    auto parent_entries = get_session_history_entries(parent_navigable);
    if (!parent_entries.has_value())
        return false;
    auto parent_entry = parent_entries->find_if([&](auto const& entry) { return entry->document_state->id == parent_document_state_id; });
    if (parent_entry == parent_entries->end())
        return false;

    // Remove the nested history from parentDocState's nested histories whose id equals navigable's id.
    (*parent_entry)->document_state->nested_histories.remove_all_matching([child_navigable_id](auto const& nested_history) {
        return nested_history.id == child_navigable_id;
    });

    return true;
}

static Vector<CanonicalNavigable const*> inclusive_descendants(CanonicalNavigable const& traversable)
{
    Vector<CanonicalNavigable const*> navigables { &traversable };
    for (size_t i = 0; i < navigables.size(); ++i) {
        for (auto const& child : navigables[i]->children())
            navigables.append(child.ptr());
    }
    return navigables;
}

static CanonicalNavigable const& traversable_of(CanonicalNavigable const& navigable)
{
    auto const* traversable = &navigable;
    while (traversable->parent())
        traversable = traversable->parent();
    return *traversable;
}

bool TraversableSessionHistory::others_display_their_entries_at(i32 step, CanonicalNavigable const& traversable, IsChanging const& is_changing) const
{
    return all_of(inclusive_descendants(traversable), [&](auto const* navigable) {
        auto const* displayed_entry = navigable->active_session_history_entry().ptr();
        // NB: The initial about:blank of a navigable whose history is being reconstructed isn't among its entries.
        auto entries = get_session_history_entries(*navigable);
        if (is_changing(*navigable) || !entries.has_value() || !any_of(*entries, [&](auto const& entry) { return entry.ptr() == displayed_entry; }))
            return true;
        return get_the_target_history_entry(*navigable, step) == displayed_entry;
    });
}

void TraversableSessionHistory::remove_entries_after(CanonicalNavigable const& navigable, CanonicalSessionHistoryEntry const& last_entry)
{
    auto entries = get_session_history_entries(navigable);
    if (!entries.has_value())
        return;
    const_cast<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>&>(*entries).remove_all_matching([&](auto const& entry) { return entry->step > last_entry.step; });
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#clear-the-forward-session-history
void TraversableSessionHistory::clear_the_forward_session_history(CanonicalNavigable const& pushing_navigable, IsChanging const& is_changing)
{
    // 1. Assert: this is running within navigable's session history traversal queue.

    // 2. Let step be the navigable's current session history step.
    // AD-HOC: While a traversal runs, no single step describes what every navigable displays. So each navigable keeps
    //         its entries up to the one that it displays, or that the traversal is taking it forward to. The spec would
    //         clear the displayed entries of a navigable whose traversal comes after step has changed.
    //         See https://github.com/whatwg/html/issues/12576.
    auto step = m_current_session_history_step;
    HashMap<Web::HTML::CrossProcessId, i32> last_steps_to_keep;
    auto const& traversable = traversable_of(pushing_navigable);
    for (auto const* navigable_pointer : inclusive_descendants(traversable)) {
        auto const& navigable = *navigable_pointer;
        auto contains_pushing_navigable = false;
        for (auto const* ancestor = &pushing_navigable; ancestor; ancestor = ancestor->parent())
            contains_pushing_navigable |= ancestor == &navigable;

        auto const* entry = navigable.active_session_history_entry().ptr();
        if (!contains_pushing_navigable && is_changing(navigable)) {
            auto const* target_entry = get_the_target_history_entry(navigable, step);
            if (target_entry && navigable.current_session_history_entry_is(*target_entry) && entry && target_entry->step > entry->step)
                entry = target_entry;
        }
        auto entries = get_session_history_entries(navigable);
        if (entries.has_value() && any_of(*entries, [&](auto const& candidate) { return candidate.ptr() == entry; }))
            last_steps_to_keep.set(navigable.id(), entry->step);
    }

    // 3. Let entryLists be the ordered set « navigable's session history entries ».
    struct EntryList {
        Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>* entries { nullptr };
        i32 last_step_to_keep { 0 };
    };
    Vector<EntryList> entry_lists { { &m_entries, last_steps_to_keep.get(traversable.id()).value_or(step) } };

    // 4. For each entryList of entryLists:
    for (size_t i = 0; i < entry_lists.size(); ++i) {
        auto [entries, last_step_to_keep] = entry_lists[i];

        // 1. Remove every session history entry from entryList that has a step greater than step.
        entries->remove_all_matching([&](auto const& entry) { return entry->step > last_step_to_keep; });

        // 2. For each entry of entryList:
        for (auto& entry : *entries) {
            // 1. For each nestedHistory of entry's document state's nested histories, append
            //    nestedHistory's entries list to entryLists.
            for (auto& nested_history : entry->document_state->nested_histories) {
                if (any_of(entry_lists, [&](auto const& entry_list) { return entry_list.entries == &nested_history.entries; }))
                    continue;
                auto last_nested_step_to_keep = last_steps_to_keep.get(nested_history.id).value_or(max(step, entry->step));
                entry_lists.append({ &nested_history.entries, last_nested_step_to_keep });
            }
        }
    }
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-cross-document-navigation, step 9
// https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-same-document-navigation, step 5
i32 TraversableSessionHistory::push_session_history_entry(CanonicalNavigable const& navigable, NonnullRefPtr<CanonicalSessionHistoryEntry> entry, IsChanging const& is_changing)
{
    // 1. Clear the forward session history of traversable.
    clear_the_forward_session_history(navigable, is_changing);

    // 2. Set targetStep to traversable's current session history step + 1.
    // AD-HOC: After every step that is left, rather, which can be greater than the current one.
    auto last_step = max(m_current_session_history_step, used_steps().last());
    VERIFY(last_step < NumericLimits<i32>::max());
    auto target_step = last_step + 1;

    // 3. Set historyEntry's step to targetStep.
    entry->step = target_step;

    // 4. Append historyEntry to targetEntries.
    auto target_entries = get_session_history_entries(navigable);
    VERIFY(target_entries.has_value());
    // NB: targetEntries is a list of this session history.
    const_cast<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>&>(*target_entries).append(move(entry));

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-history-interface:implementation-defined
    // Cap the session history to 50 steps. See: https://github.com/whatwg/html/issues/8620
    if (auto steps = used_steps(); steps.size() > 50)
        clear_back_session_history_entries(m_entries, steps[steps.size() - 50]);

    return target_step;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-cross-document-navigation, step 10
// https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-same-document-navigation, step 5
bool TraversableSessionHistory::replace_session_history_entry(CanonicalNavigable const& navigable, CanonicalSessionHistoryEntry const& entry_to_replace, NonnullRefPtr<CanonicalSessionHistoryEntry> entry)
{
    auto target_entries = get_session_history_entries(navigable);
    if (!target_entries.has_value())
        return false;
    // NB: targetEntries is a list of this session history.
    auto& entries = const_cast<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>&>(*target_entries);
    auto existing_entry = entries.find_if([&](auto const& entry) { return entry.ptr() == &entry_to_replace; });
    if (existing_entry == entries.end())
        return false;

    // 1. Replace entryToReplace with historyEntry in targetEntries.
    // 2. Set historyEntry's step to entryToReplace's step.
    entry->step = entry_to_replace.step;
    *existing_entry = move(entry);

    return true;
}

void TraversableSessionHistory::update_directive_state_value(Web::HTML::CrossProcessId directive_state_id, Optional<String> directive_state_value)
{
    if (directive_state_id.namespace_id == 0 || directive_state_id.local_id == 0)
        return;

    Vector<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>*> entry_lists { &m_entries };

    for (size_t i = 0; i < entry_lists.size(); ++i) {
        auto* entries = entry_lists[i];
        for (auto& entry : *entries) {
            if (entry->directive_state_id == directive_state_id)
                entry->directive_state_value = directive_state_value;

            for (auto& nested_history : entry->document_state->nested_histories) {
                if (!entry_lists.contains_slow(&nested_history.entries))
                    entry_lists.append(&nested_history.entries);
            }
        }
    }
}

size_t TraversableSessionHistory::current_top_level_entry_index() const
{
    return top_level_entry_index_for_step(m_entries, m_current_session_history_step).value();
}

// The index of the greatest used step that is less than or equal to step.
// AD-HOC: Use the least step if clearing the back session history removed every step up to step.
//         See: https://github.com/whatwg/html/issues/8620
static size_t index_of_used_step(Vector<i32> const& steps, i32 step)
{
    size_t index = 0;
    while (index + 1 < steps.size() && steps[index + 1] <= step)
        ++index;
    return index;
}

static Optional<i32> used_step_at_index(Vector<i32> const& steps, i64 index)
{
    if (index < 0 || static_cast<size_t>(index) >= steps.size())
        return {};
    return steps[static_cast<size_t>(index)];
}

size_t TraversableSessionHistory::current_used_step_index() const
{
    return index_of_used_step(used_steps(), current_step());
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#traverse-the-history-by-a-delta
// NB: These are the first four session history traversal steps that step 4 appends. The caller runs the fifth.
Optional<i32> TraversableSessionHistory::step_at_delta(int delta) const
{
    // 1. Let allSteps be the result of getting all used history steps for traversable.
    auto all_steps = used_steps();

    // 2. Let currentStepIndex be the index of traversable's current session history step within allSteps.
    // AD-HOC: Removing a nested history can leave the current step out of allSteps until the update for the navigable's
    //         destruction runs. Count from the used step that the current step resolves to.
    auto current_step_index = index_of_used_step(all_steps, current_step());

    // 3. Let targetStepIndex be currentStepIndex plus delta.
    auto target_step_index = static_cast<i64>(current_step_index) + delta;

    // 4. If allSteps[targetStepIndex] does not exist, then abort these steps.
    return used_step_at_index(all_steps, target_step_index);
}

Optional<i32> TraversableSessionHistory::step_at_delta_from(i32 used_step, int delta) const
{
    auto all_steps = used_steps();
    auto used_step_index = all_steps.find_first_index(used_step);
    if (!used_step_index.has_value())
        return {};
    return used_step_at_index(all_steps, static_cast<i64>(*used_step_index) + delta);
}

static Vector<Web::HTML::CrossProcessId> document_states_with_flag(Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const& entries, bool CanonicalDocumentState::* flag)
{
    Vector<Web::HTML::CrossProcessId> ids;
    HashTable<Web::HTML::CrossProcessId> seen_ids;
    for_each_document_state(entries, [&](CanonicalDocumentState& document_state) {
        if (document_state.*flag && seen_ids.set(document_state.id) == HashSetResult::InsertedNewEntry)
            ids.append(document_state.id);
    });
    return ids;
}

Vector<Web::HTML::CrossProcessId> TraversableSessionHistory::document_states_holding_local_file_content() const
{
    return document_states_with_flag(m_entries, &CanonicalDocumentState::held_local_file_content);
}

Vector<Web::HTML::CrossProcessId> TraversableSessionHistory::document_states_with_browser_html() const
{
    return document_states_with_flag(m_entries, &CanonicalDocumentState::is_browser_html);
}

Vector<Web::HTML::SessionHistoryEntryDescriptor> TraversableSessionHistory::entries() const
{
    Vector<Web::HTML::SessionHistoryEntryDescriptor> entries;
    entries.ensure_capacity(m_entries.size());
    for (auto const& entry : m_entries)
        entries.unchecked_append(entry->descriptor());
    return entries;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-all-used-history-steps
Vector<i32> TraversableSessionHistory::used_steps() const
{
    return get_all_used_history_steps(m_entries);
}

bool TraversableSessionHistory::has_only_top_level_used_steps() const
{
    if (entries_have_nested_histories(m_entries))
        return false;

    auto used_steps = this->used_steps();
    if (m_entries.size() != used_steps.size())
        return false;

    for (size_t i = 0; i < m_entries.size(); ++i) {
        if (m_entries[i]->step != used_steps[i])
            return false;
    }
    return true;
}

Optional<TraversableSessionHistory::TraversalTarget> TraversableSessionHistory::traversal_target_for_step(i32 step) const
{
    auto target_step_index = used_steps().find_first_index(step);
    if (!target_step_index.has_value())
        return {};

    auto const* target_top_level_entry = top_level_entry_for_step(step);
    VERIFY(target_top_level_entry);

    return TraversalTarget {
        .target_step_index = *target_step_index,
        .changes_top_level_entry = target_top_level_entry != &current_entry(),
    };
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-session-history-entries
static Optional<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const&> get_session_history_entries(Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const& traversable_session_history_entries, CanonicalNavigable const& navigable)
{
    // 1. Let traversable be navigable's traversable navigable.
    // NB: The caller has already resolved navigable through its CanonicalTraversable.

    // FIXME: 2. Assert: this is running within traversable's session history traversal queue.

    // 3. If navigable is traversable, return traversable's session history entries.
    if (navigable.is_top_level_traversable())
        return traversable_session_history_entries;

    // 4. Let docStates be an empty ordered set of document states.
    Vector<CanonicalDocumentState const*> document_states;
    HashTable<CanonicalDocumentState const*> document_states_in_the_set;
    auto append_document_state = [&](CanonicalSessionHistoryEntry const& entry) {
        if (document_states_in_the_set.set(entry.document_state.ptr()) == HashSetResult::InsertedNewEntry)
            document_states.append(entry.document_state.ptr());
    };

    // 5. For each entry of traversable's session history entries, append entry's document state to docStates.
    for (auto const& entry : traversable_session_history_entries)
        append_document_state(*entry);

    // 6. For each docState of docStates:
    for (size_t i = 0; i < document_states.size(); ++i) {
        auto const& document_state = *document_states[i];

        // 1. For each nestedHistory of docState's nested histories:
        for (auto const& nested_history : document_state.nested_histories) {
            // 1. If nestedHistory's id equals navigable's id, return nestedHistory's entries.
            if (nested_history.id == navigable.id())
                return nested_history.entries;

            // 2. For each entry of nestedHistory's entries, append entry's document state to docStates.
            for (auto const& entry : nested_history.entries)
                append_document_state(*entry);
        }
    }

    // AD-HOC: A navigable has no entries until the update for its creation has run. Nor does one created in a frame's
    //         initial about:blank while the frame repopulates the entries its nested history kept, as that document is
    //         about to be replaced.
    return {};
}

Optional<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const&> TraversableSessionHistory::get_session_history_entries(CanonicalNavigable const& navigable) const
{
    return WebView::get_session_history_entries(m_entries, navigable);
}

CanonicalSessionHistoryEntry& TraversableSessionHistory::current_entry() const
{
    return *m_entries[current_top_level_entry_index()];
}

CanonicalSessionHistoryEntry* TraversableSessionHistory::entry_at(size_t index) const
{
    if (index >= m_entries.size())
        return nullptr;
    return m_entries[index].ptr();
}

CanonicalSessionHistoryEntry* TraversableSessionHistory::top_level_entry_for_step(i32 step) const
{
    auto index = top_level_entry_index_for_step(m_entries, step);
    if (!index.has_value())
        return nullptr;
    return m_entries[*index].ptr();
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-the-used-step
i32 TraversableSessionHistory::get_the_used_step(i32 step) const
{
    // 1. Let steps be the result of getting all used history steps within traversable.
    auto steps = used_steps();

    // 2. Return the greatest item in steps that is less than or equal to step.
    return steps[index_of_used_step(steps, step)];
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-the-target-history-entry
CanonicalSessionHistoryEntry* TraversableSessionHistory::get_the_target_history_entry(CanonicalNavigable const& navigable, i32 step) const
{
    // 1. Let entries be the result of getting session history entries for navigable.
    auto entries = get_session_history_entries(navigable);
    if (!entries.has_value())
        return nullptr;

    // 2. Return the item in entries that has the greatest step less than or equal to step.
    CanonicalSessionHistoryEntry* target_entry = nullptr;
    for (auto const& entry : *entries) {
        if (entry->step <= step && (!target_entry || entry->step > target_entry->step))
            target_entry = entry.ptr();
    }
    return target_entry;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-the-history-object-length-and-index
Web::HTML::HistoryObjectLengthAndIndex TraversableSessionHistory::get_the_history_object_length_and_index(i32 step) const
{
    // 1. Let steps be the result of getting all used history steps within traversable.
    auto steps = used_steps();

    // 2. Let scriptHistoryLength be the size of steps.
    auto script_history_length = steps.size();

    // 3. Assert: steps contains step.
    auto script_history_index = steps.find_first_index(step);
    VERIFY(script_history_index.has_value());

    // 4. Let scriptHistoryIndex be the index of step in steps.
    // 5. Return (scriptHistoryLength, scriptHistoryIndex).
    return Web::HTML::HistoryObjectLengthAndIndex {
        .script_history_length = script_history_length,
        .script_history_index = *script_history_index,
    };
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-session-history-entries-for-the-navigation-api
Optional<Vector<Web::HTML::SessionHistoryEntryDescriptor>> TraversableSessionHistory::get_session_history_entries_for_the_navigation_api(CanonicalNavigable const& navigable, i32 target_step) const
{
    // 1. Let rawEntries be the result of getting session history entries for navigable.
    auto raw_entries = get_session_history_entries(navigable);
    if (!raw_entries.has_value())
        return {};

    // 2. Let entriesForNavigationAPI be a new empty list.
    Vector<Web::HTML::SessionHistoryEntryDescriptor> entries_for_navigation_api;

    // 3. Let startingIndex be the index of the session history entry in rawEntries who has the greatest step less
    //    than or equal to targetStep.
    Optional<size_t> starting_index;
    Optional<i32> greatest_step;
    for (size_t i = 0; i < raw_entries->size(); ++i) {
        auto const& entry = raw_entries->at(i);
        if (entry->step <= target_step && (!greatest_step.has_value() || entry->step > *greatest_step)) {
            starting_index = i;
            greatest_step = entry->step;
        }
    }
    if (!starting_index.has_value())
        return entries_for_navigation_api;

    // 4. Append rawEntries[startingIndex] to entriesForNavigationAPI.
    entries_for_navigation_api.append(raw_entries->at(*starting_index)->descriptor());

    // 5. Let startingOrigin be rawEntries[startingIndex]'s document state's origin.
    auto const& starting_entry = *raw_entries->at(*starting_index);
    auto const& starting_origin = starting_entry.document_state->origin;

    // 6. Let i be startingIndex − 1.
    auto i = static_cast<i64>(*starting_index) - 1;

    // 7. While i > 0:
    // AD-HOC: Implement "while i >= 0" to avoid dropping a same-origin rawEntries[0].
    //         https://github.com/whatwg/html/issues/12644
    while (i >= 0) {
        auto const& entry = *raw_entries->at(static_cast<size_t>(i));

        // 1. If rawEntries[i]'s document state's origin is not same origin with startingOrigin, then break.
        auto const& entry_origin = entry.document_state->origin;
        if (entry.document_state != starting_entry.document_state
            && (!starting_origin.has_value() || !entry_origin.has_value()
                || !entry_origin->is_same_origin(*starting_origin))) {
            break;
        }

        // 2. Prepend rawEntries[i] to entriesForNavigationAPI.
        entries_for_navigation_api.prepend(entry.descriptor());

        // 3. Set i to i − 1.
        --i;
    }

    // 8. Set i to startingIndex + 1.
    i = static_cast<i64>(*starting_index) + 1;

    // 9. While i < rawEntries's size:
    while (i < static_cast<i64>(raw_entries->size())) {
        auto const& entry = *raw_entries->at(static_cast<size_t>(i));

        // 1. If rawEntries[i]'s document state's origin is not same origin with startingOrigin, then break.
        auto const& entry_origin = entry.document_state->origin;
        if (entry.document_state != starting_entry.document_state
            && (!starting_origin.has_value() || !entry_origin.has_value()
                || !entry_origin->is_same_origin(*starting_origin))) {
            break;
        }

        // 2. Append rawEntries[i] to entriesForNavigationAPI.
        entries_for_navigation_api.append(entry.descriptor());

        // 3. Set i to i + 1.
        ++i;
    }

    // 10. Return entriesForNavigationAPI.
    return entries_for_navigation_api;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#get-all-navigables-whose-current-session-history-entry-will-change-or-reload
Vector<CanonicalNavigable&> TraversableSessionHistory::get_all_navigables_whose_current_session_history_entry_will_change_or_reload(CanonicalNavigable& traversable, i32 target_step) const
{
    // 1. Let results be an empty list.
    Vector<CanonicalNavigable&> results;

    // 2. Let navigablesToCheck be « traversable ».
    Vector<CanonicalNavigable*> navigables_to_check { &traversable };

    // 3. For each navigable of navigablesToCheck:
    while (!navigables_to_check.is_empty()) {
        auto* navigable = navigables_to_check.take_first();

        // 1. Let targetEntry be the result of getting the target history entry given navigable and targetStep.
        auto const* target_entry = get_the_target_history_entry(*navigable, target_step);
        if (!target_entry)
            continue;

        // 2. If targetEntry is not navigable's current session history entry or targetEntry's document state's reload
        //    pending is true, then append navigable to results.
        if (!navigable->current_session_history_entry_is(*target_entry) || target_entry->document_state->reload_pending)
            results.append(*navigable);

        // 3. If targetEntry's document is navigable's active document, and targetEntry's document state's reload
        //    pending is false, then extend navigablesToCheck with the child navigables of navigable.
        if (navigable->active_document_is(*target_entry) && !target_entry->document_state->reload_pending) {
            for (auto const& child : navigable->children())
                navigables_to_check.append(child.ptr());
        }
    }

    // 4. Return results.
    return results;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-all-navigables-that-might-experience-a-cross-document-traversal
Vector<Web::HTML::CrossProcessId> TraversableSessionHistory::get_all_navigables_that_might_experience_a_cross_document_traversal(CanonicalNavigable const& traversable, i32 target_step) const
{
    // 1. Let results be an empty list.
    Vector<Web::HTML::CrossProcessId> results;

    // 2. Let navigablesToCheck be « traversable ».
    Vector<CanonicalNavigable const*> navigables_to_check { &traversable };

    // 3. For each navigable of navigablesToCheck:
    while (!navigables_to_check.is_empty()) {
        auto const* navigable = navigables_to_check.take_first();

        // 1. Let targetEntry be the result of getting the target history entry given navigable and targetStep.
        auto const* target_entry = get_the_target_history_entry(*navigable, target_step);
        if (!target_entry)
            continue;

        // 2. If targetEntry's document is not navigable's active document or targetEntry's document state's reload
        //    pending is true, then append navigable to results.
        if (!navigable->active_document_is(*target_entry) || target_entry->document_state->reload_pending) {
            results.append(navigable->id());
        }

        // 3. Otherwise, extend navigablesToCheck with navigable's child navigables.
        else {
            for (auto const& child : navigable->children())
                navigables_to_check.append(child.ptr());
        }
    }

    // 4. Return results.
    return results;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-all-navigables-that-only-need-history-object-length/index-update
Vector<Web::HTML::CrossProcessId> TraversableSessionHistory::get_all_navigables_that_only_need_history_object_length_index_update(CanonicalNavigable const& traversable, i32 target_step) const
{
    // 1. Let results be an empty list.
    Vector<Web::HTML::CrossProcessId> results;

    // 2. Let navigablesToCheck be « traversable ».
    Vector<CanonicalNavigable const*> navigables_to_check { &traversable };

    // 3. For each navigable of navigablesToCheck:
    while (!navigables_to_check.is_empty()) {
        auto const* navigable = navigables_to_check.take_first();

        // 1. Let targetEntry be the result of getting the target history entry given navigable and targetStep.
        auto const* target_entry = get_the_target_history_entry(*navigable, target_step);
        if (!target_entry)
            continue;

        // 2. If targetEntry is navigable's current session history entry and targetEntry's document state's reload
        //    pending is false:
        if (navigable->current_session_history_entry_is(*target_entry) && !target_entry->document_state->reload_pending) {
            // 1. Append navigable to results.
            results.append(navigable->id());

            // 2. Extend navigablesToCheck with navigable's child navigables.
            for (auto const& child : navigable->children())
                navigables_to_check.append(child.ptr());
        }
    }

    // 4. Return results.
    return results;
}

}
