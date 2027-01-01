/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/BinarySearch.h>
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

// The index of the last item whose step is less than or equal to step, in items that are in the order of their steps.
template<typename T>
static Optional<size_t> last_index_at_or_before(Vector<T> const& items, i32 step)
{
    auto end = lower_bound_index(items, step, [](auto const& item, i32 step) { return item.step <= step ? -1 : 1; });
    if (end == 0)
        return {};
    return end - 1;
}

template<typename Node, typename Callback>
static void for_each_node(Node& node, Callback const& callback)
{
    callback(node);
    for (auto& child : node.children)
        for_each_node(child, callback);
}

template<typename Matches>
static VisitNode const* find_node(VisitNode const& node, Matches const& matches)
{
    if (matches(node))
        return &node;
    for (auto const& child : node.children) {
        if (auto const* found = find_node(child, matches))
            return found;
    }
    return nullptr;
}

static VisitNode const* find_node_of_document_state(VisitNode const& node, CanonicalDocumentState const& document_state)
{
    return find_node(node, [&](auto const& node) { return node.entry->document_state == &document_state; });
}

static bool select_the_same_entries(VisitNode const& a, VisitNode const& b)
{
    if (a.entry != b.entry || a.children.size() != b.children.size())
        return false;
    for (size_t i = 0; i < a.children.size(); ++i) {
        if (a.children[i].navigable_id != b.children[i].navigable_id || !select_the_same_entries(a.children[i], b.children[i]))
            return false;
    }
    return true;
}

// The closest visit to the one at index that matches, preferring those before it to those after it.
template<typename Matches>
static Visit const* find_closest_visit(Vector<Visit> const& visits, size_t index, Matches const& matches)
{
    for (size_t i = index + 1; i-- > 0;) {
        if (matches(visits[i]))
            return &visits[i];
    }
    for (size_t i = index + 1; i < visits.size(); ++i) {
        if (matches(visits[i]))
            return &visits[i];
    }
    return nullptr;
}

template<typename Callback>
static void for_each_document_state(Vector<Visit> const& visits, Callback const& callback)
{
    HashTable<CanonicalDocumentState const*> seen_document_states;
    for (auto const& visit : visits) {
        for_each_node(visit.top, [&](auto const& node) {
            if (seen_document_states.set(node.entry->document_state.ptr()) == HashSetResult::InsertedNewEntry)
                callback(*node.entry->document_state);
        });
    }
}

namespace {

// The lists of entries that descriptors hold, from which the visits are made.
struct RestoredEntries {
    using NestedHistories = HashMap<CanonicalDocumentState const*, Vector<NestedHistory>>;

    static ErrorOr<RestoredEntries> create(Vector<Web::HTML::SessionHistoryEntryDescriptor> const& descriptors)
    {
        RestoredEntries entries;
        CanonicalSessionHistoryEntry::DocumentStates document_states;
        entries.top_level_entries = TRY(entries.create_list(descriptors, document_states));
        return entries;
    }

    ErrorOr<Vector<SteppedSessionHistoryEntry>> create_list(Vector<Web::HTML::SessionHistoryEntryDescriptor> const& descriptors, CanonicalSessionHistoryEntry::DocumentStates& document_states)
    {
        Vector<SteppedSessionHistoryEntry> list;
        list.ensure_capacity(descriptors.size());
        for (auto const& descriptor : descriptors) {
            auto is_new_document_state = !document_states.contains(descriptor.document_state.id);
            auto entry = TRY(CanonicalSessionHistoryEntry::create_from_descriptor(descriptor, document_states));
            // NB: Entries of one document state share its nested histories.
            if (is_new_document_state) {
                Vector<NestedHistory> histories;
                for (auto const& nested_history : descriptor.document_state.nested_histories)
                    histories.append({ nested_history.id, TRY(create_list(nested_history.entries, document_states)) });
                nested_histories.set(entry->document_state.ptr(), move(histories));
            }
            list.unchecked_append({ descriptor.step, move(entry) });
        }
        return list;
    }

    template<typename Callback>
    void for_each_list(Callback const& callback) const
    {
        callback(top_level_entries);
        for (auto const& [document_state, histories] : nested_histories) {
            for (auto const& history : histories)
                callback(history.entries);
        }
    }

    bool are_ordered() const
    {
        auto ordered = true;
        for_each_list([&](auto const& list) {
            Optional<i32> previous_step;
            for (auto const& [step, entry] : list) {
                if (step < 0 || (previous_step.has_value() && step <= *previous_step))
                    ordered = false;
                previous_step = step;
            }
        });
        return ordered;
    }

    Vector<i32> used_steps() const
    {
        HashTable<i32> steps;
        for_each_list([&](auto const& list) {
            for (auto const& [step, entry] : list)
                steps.set(step);
        });
        auto sorted_steps = steps.values();
        quick_sort(sorted_steps);
        return sorted_steps;
    }

    // The node for a navigable with the entries of list at step, and whether an entry below it is of that very step.
    Optional<VisitNode> node_at_step(Web::HTML::CrossProcessId navigable_id, Vector<SteppedSessionHistoryEntry> const& list, i32 step, bool& reaches_step) const
    {
        auto index = last_index_at_or_before(list, step);
        if (!index.has_value())
            return {};
        reaches_step |= list[*index].step == step;
        VisitNode node { navigable_id, list[*index].entry, {} };
        for (auto const& history : nested_histories.get(node.entry->document_state.ptr()).value()) {
            if (auto child = node_at_step(history.id, history.entries, step, reaches_step); child.has_value())
                node.children.append(child.release_value());
        }
        return node;
    }

    ErrorOr<Vector<Visit>> visits_at(Vector<i32> const& steps) const
    {
        Vector<Visit> visits;
        visits.ensure_capacity(steps.size());
        for (auto step : steps) {
            // NB: A step found only below an entry that the step doesn't display is not reachable.
            auto reaches_step = false;
            auto top = node_at_step({}, top_level_entries, step, reaches_step);
            if (!top.has_value() || !reaches_step)
                return Error::from_string_literal("Session history snapshot has a used step that is not reachable");
            visits.unchecked_append({ step, top.release_value() });
        }
        return visits;
    }

    Vector<SteppedSessionHistoryEntry> top_level_entries;
    NestedHistories nested_histories;
};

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

static ErrorOr<Vector<Visit>> visits_from_snapshot(Vector<Web::HTML::SessionHistoryEntryDescriptor> const& descriptors, Vector<i32> const& used_steps, size_t current_used_step_index)
{
    if (descriptors.is_empty() || used_steps.is_empty() || current_used_step_index >= used_steps.size() || !nesting_depth_is_valid(descriptors))
        return Error::from_string_literal("Session history snapshot is structurally invalid");

    // NB: The used steps of the entries are in order, and none is negative.
    auto entries_or_error = RestoredEntries::create(descriptors);
    if (entries_or_error.is_error() || !entries_or_error.value().are_ordered() || entries_or_error.value().used_steps() != used_steps)
        return Error::from_string_literal("Session history snapshot is structurally invalid");
    auto visits = TRY(entries_or_error.value().visits_at(used_steps));
    if (!visits[current_used_step_index].top.entry->document_state->ever_populated)
        return Error::from_string_literal("Session history snapshot's current entry has no document state");

    return visits;
}

ErrorOr<void> validate_snapshot_is_restorable(Vector<Web::HTML::SessionHistoryEntryDescriptor> const& descriptors, Vector<i32> const& used_steps, size_t current_used_step_index)
{
    TRY(visits_from_snapshot(descriptors, used_steps, current_used_step_index));
    return {};
}

bool TraversableSessionHistory::initialize_for_testing(Vector<Web::HTML::SessionHistoryEntryDescriptor> descriptors, Vector<i32> used_steps, size_t current_used_step_index)
{
    if (descriptors.is_empty() || current_used_step_index >= used_steps.size())
        return false;
    auto entries = RestoredEntries::create(descriptors);
    if (entries.is_error() || entries.value().used_steps() != used_steps)
        return false;

    auto visits = entries.value().visits_at(used_steps);
    if (visits.is_error())
        return false;
    m_visits = visits.release_value();
    m_current_session_history_step = used_steps[current_used_step_index];
    return true;
}

TraversableSessionHistory::TraversableSessionHistory(NonnullRefPtr<CanonicalSessionHistoryEntry> initial_history_entry)
{
    m_visits.append({ 0, { {}, move(initial_history_entry), {} } });
}

TraversableSessionHistory::TraversableSessionHistory(Vector<Visit> visits, i32 current_session_history_step)
    : m_visits(move(visits))
    , m_current_session_history_step(current_session_history_step)
{
}

ErrorOr<void> TraversableSessionHistory::restore_from_ui_snapshot(Vector<Web::HTML::SessionHistoryEntryDescriptor> entries, Vector<i32> used_steps, size_t current_used_step_index, Function<Web::HTML::CrossProcessId()> allocate_cross_process_id, Vector<Web::HTML::CrossProcessId> const& document_states_holding_local_file_content)
{
    m_visits = TRY(visits_from_snapshot(entries, used_steps, current_used_step_index));
    m_current_session_history_step = used_steps[current_used_step_index];

    HashTable<Web::HTML::CrossProcessId> ids_holding_local_file_content;
    for (auto id : document_states_holding_local_file_content)
        ids_holding_local_file_content.set(id);
    for_each_document_state(m_visits, [&](CanonicalDocumentState& document_state) {
        document_state.held_local_file_content = ids_holding_local_file_content.contains(document_state.id);
        document_state.id = allocate_cross_process_id();
    });

    HashMap<Web::HTML::CrossProcessId, Web::HTML::CrossProcessId> assigned_navigable_ids;
    for (auto& visit : m_visits) {
        for (auto& child : visit.top.children) {
            for_each_node(child, [&](VisitNode& node) {
                node.navigable_id = assigned_navigable_ids.ensure(node.navigable_id, [&] { return allocate_cross_process_id(); });
            });
        }
    }
    return {};
}

Optional<TraversableSessionHistory::NodePosition> TraversableSessionHistory::find_node_position(CanonicalNavigable const& navigable) const
{
    if (navigable.is_top_level_traversable())
        return NodePosition {};

    for (auto const& visit : m_visits) {
        auto const* parent = find_node(visit.top, [&](auto const& node) {
            return any_of(node.children, [&](auto const& child) { return child.navigable_id == navigable.id(); });
        });
        if (parent)
            return NodePosition { parent->entry->document_state.ptr(), navigable.id() };
    }
    return {};
}

VisitNode const* TraversableSessionHistory::node_at(Visit const& visit, NodePosition const& position)
{
    if (!position.parent_document_state)
        return &visit.top;
    auto const* parent = find_node_of_document_state(visit.top, *position.parent_document_state);
    if (!parent)
        return nullptr;
    auto child = parent->children.find_if([&](auto const& child) { return child.navigable_id == position.navigable_id; });
    return child == parent->children.end() ? nullptr : &*child;
}

// The entries selected at position, each once, in the order of their steps.
Vector<SteppedSessionHistoryEntry> TraversableSessionHistory::entries_at(NodePosition const& position) const
{
    Vector<SteppedSessionHistoryEntry> entries;
    HashTable<CanonicalSessionHistoryEntry const*> seen_entries;
    for (auto const& visit : m_visits) {
        if (auto const* node = node_at(visit, position); node && seen_entries.set(node->entry.ptr()) == HashSetResult::InsertedNewEntry)
            entries.append({ visit.step, node->entry });
    }
    return entries;
}

Vector<SteppedSessionHistoryEntry> TraversableSessionHistory::top_level_entries() const
{
    Vector<SteppedSessionHistoryEntry> entries;
    for (auto const& visit : m_visits) {
        if (entries.is_empty() || entries.last().entry != visit.top.entry)
            entries.append({ visit.step, visit.top.entry });
    }
    return entries;
}

Vector<NestedHistory> TraversableSessionHistory::nested_histories(CanonicalDocumentState const& document_state) const
{
    Vector<NestedHistory> nested_histories;
    for (auto const& visit : m_visits) {
        auto const* node = find_node_of_document_state(visit.top, document_state);
        if (!node)
            continue;
        for (auto const& child : node->children) {
            if (!any_of(nested_histories, [&](auto const& nested_history) { return nested_history.id == child.navigable_id; }))
                nested_histories.append({ child.navigable_id, entries_at({ &document_state, child.navigable_id }) });
        }
    }
    return nested_histories;
}

Optional<i32> TraversableSessionHistory::step_of(CanonicalSessionHistoryEntry const& entry) const
{
    for (auto const& visit : m_visits) {
        if (find_node(visit.top, [&](auto const& node) { return node.entry == &entry; }))
            return visit.step;
    }
    return {};
}

void TraversableSessionHistory::remove_repeated_visits()
{
    // NB: The first of equal visits stays, as its step is that of the entries they select. The current step then stands
    //     for it, even if the current step's own visit is the one removed.
    for (size_t i = m_visits.size() - 1; i > 0; --i) {
        if (select_the_same_entries(m_visits[i - 1].top, m_visits[i].top))
            m_visits.remove(i);
    }
}

bool TraversableSessionHistory::add_nested_history(CanonicalNavigable const& parent_navigable, CanonicalDocumentState const& parent_document_state, Web::HTML::CrossProcessId child_navigable_id, NonnullRefPtr<CanonicalSessionHistoryEntry> entry)
{
    auto parent_position = find_node_position(parent_navigable);
    if (!parent_position.has_value())
        return false;
    auto added = false;
    for (auto& visit : m_visits) {
        if (auto* parent = node_at(visit, *parent_position); parent && parent->entry->document_state == &parent_document_state) {
            parent->children.append({ child_navigable_id, entry, {} });
            added = true;
        }
    }
    return added;
}

bool TraversableSessionHistory::remove_nested_history(CanonicalNavigable const& parent_navigable, Web::HTML::CrossProcessId parent_document_state_id, Web::HTML::CrossProcessId child_navigable_id)
{
    // https://html.spec.whatwg.org/multipage/document-sequences.html#destroy-a-child-navigable
    // Let parentDocState be container's node navigable's active session history entry's document state. The live
    // parent entry was read before these traversal steps were appended, so use the reported stable document-state
    // identity instead of resolving the UI's current step again when the IPC request arrives.
    auto parent_position = find_node_position(parent_navigable);
    if (!parent_position.has_value())
        return false;

    // Remove the nested history from parentDocState's nested histories whose id equals navigable's id.
    auto found_parent_document_state = false;
    for (auto& visit : m_visits) {
        auto* parent = node_at(visit, *parent_position);
        if (!parent || parent->entry->document_state->id != parent_document_state_id)
            continue;
        found_parent_document_state = true;
        parent->children.remove_all_matching([&](auto const& child) { return child.navigable_id == child_navigable_id; });
    }
    remove_repeated_visits();
    return found_parent_document_state;
}

void TraversableSessionHistory::set_nested_history_id(CanonicalDocumentState const& parent_document_state, Web::HTML::CrossProcessId id, Web::HTML::CrossProcessId new_id)
{
    for (auto& visit : m_visits) {
        if (auto* node = node_at(visit, { &parent_document_state, id }))
            node->navigable_id = new_id;
    }
}

void TraversableSessionHistory::did_replace_document_state_of(CanonicalSessionHistoryEntry const& entry)
{
    for (auto& visit : m_visits) {
        for_each_node(visit.top, [&](VisitNode& node) {
            if (node.entry == &entry)
                node.children.clear();
        });
    }
    remove_repeated_visits();
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#clear-the-forward-session-history
void TraversableSessionHistory::clear_the_forward_session_history()
{
    m_visits.shrink(index_of_used_step(m_current_session_history_step) + 1);
}

// Has target select the navigable at position, which source does, along with the ancestors that display it. Navigables
// that target already selects an entry of the same document state for stay as they are.
void TraversableSessionHistory::select_position(VisitNode& target, VisitNode const& source, NodePosition const& position)
{
    if (target.entry->document_state != source.entry->document_state) {
        target.entry = source.entry;
        target.children = source.children;
        return;
    }
    for (auto const& source_child : source.children) {
        auto is_at_position = source.entry->document_state == position.parent_document_state && source_child.navigable_id == position.navigable_id;
        if (!is_at_position && !find_node_of_document_state(source_child, *position.parent_document_state))
            continue;
        auto target_child = target.children.find_if([&](auto const& child) { return child.navigable_id == source_child.navigable_id; });
        if (target_child == target.children.end())
            target.children.append(source_child);
        else if (!is_at_position)
            select_position(*target_child, source_child, position);
        return;
    }
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-cross-document-navigation, step 9
// https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-same-document-navigation, step 5
i32 TraversableSessionHistory::push_session_history_entry(CanonicalNavigable const& navigable, NonnullRefPtr<CanonicalSessionHistoryEntry> entry)
{
    auto position = find_node_position(navigable);
    VERIFY(position.has_value());

    // AD-HOC: A traversal that gets no document leaves navigable on display at a step that doesn't display it. The new
    //         step then displays navigable where the closest step does. That can be one that clearing the forward
    //         session history removes, so find it first.
    auto current_index = index_of_used_step(m_current_session_history_step);
    auto visit = m_visits[current_index];
    if (!node_at(visit, *position))
        select_position(visit.top, find_closest_visit(m_visits, current_index, [&](auto const& visit) { return node_at(visit, *position); })->top, *position);
    auto& node = *node_at(visit, *position);
    if (node.entry->document_state != entry->document_state) {
        // NB: Only a document that such a traversal left on display has child navigables already.
        auto const* displaying_visit = find_closest_visit(m_visits, current_index, [&](auto const& visit) { return find_node_of_document_state(visit.top, *entry->document_state); });
        node.children = displaying_visit ? find_node_of_document_state(displaying_visit->top, *entry->document_state)->children : Vector<VisitNode> {};
    }

    // 1. Clear the forward session history of traversable.
    clear_the_forward_session_history();

    // 2. Set targetStep to traversable's current session history step + 1.
    VERIFY(m_current_session_history_step < NumericLimits<i32>::max());
    auto target_step = m_current_session_history_step + 1;

    // 3. Set historyEntry's step to targetStep.
    // 4. Append historyEntry to targetEntries.
    visit.step = target_step;
    node.entry = move(entry);
    m_visits.append(move(visit));

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-history-interface:implementation-defined
    // Cap the session history to 50 steps. See: https://github.com/whatwg/html/issues/8620
    if (m_visits.size() > 50)
        m_visits.remove(0, m_visits.size() - 50);

    return target_step;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-cross-document-navigation, step 10
// https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-same-document-navigation, step 5
bool TraversableSessionHistory::replace_session_history_entry(CanonicalNavigable const& navigable, CanonicalSessionHistoryEntry const& entry_to_replace, NonnullRefPtr<CanonicalSessionHistoryEntry> entry)
{
    auto position = find_node_position(navigable);
    if (!position.has_value())
        return false;

    // 1. Replace entryToReplace with historyEntry in targetEntries.
    // 2. Set historyEntry's step to entryToReplace's step.
    auto replaced = false;
    for (auto& visit : m_visits) {
        auto* node = node_at(visit, *position);
        if (!node || node->entry != &entry_to_replace)
            continue;
        if (node->entry->document_state != entry->document_state)
            node->children.clear();
        node->entry = entry;
        replaced = true;
    }
    if (replaced)
        remove_repeated_visits();
    return replaced;
}

void TraversableSessionHistory::update_directive_state_value(Web::HTML::CrossProcessId directive_state_id, Optional<String> directive_state_value)
{
    if (directive_state_id.namespace_id == 0 || directive_state_id.local_id == 0)
        return;

    for (auto& visit : m_visits) {
        for_each_node(visit.top, [&](VisitNode& node) {
            if (node.entry->directive_state_id == directive_state_id)
                node.entry->directive_state_value = directive_state_value;
        });
    }
}

size_t TraversableSessionHistory::current_top_level_entry_index() const
{
    return last_index_at_or_before(top_level_entries(), m_visits[current_used_step_index()].step).value();
}

// The index of the greatest used step that is less than or equal to step.
// AD-HOC: Use the least step if clearing the back session history removed every step up to step.
//         See: https://github.com/whatwg/html/issues/8620
size_t TraversableSessionHistory::index_of_used_step(i32 step) const
{
    return last_index_at_or_before(m_visits, step).value_or(0);
}

size_t TraversableSessionHistory::current_used_step_index() const
{
    return index_of_used_step(current_step());
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#traverse-the-history-by-a-delta
// NB: These are the first four session history traversal steps that step 4 appends. The caller runs the fifth.
Optional<i32> TraversableSessionHistory::step_at_delta(int delta) const
{
    // 1. Let allSteps be the result of getting all used history steps for traversable.
    // 2. Let currentStepIndex be the index of traversable's current session history step within allSteps.
    // AD-HOC: Removing a nested history can leave the current step out of allSteps until the update for the navigable's
    //         destruction runs. Count from the used step that the current step resolves to.
    // 3. Let targetStepIndex be currentStepIndex plus delta.
    // 4. If allSteps[targetStepIndex] does not exist, then abort these steps.
    return step_at_delta_from(get_the_used_step(current_step()), delta);
}

Optional<i32> TraversableSessionHistory::step_at_delta_from(i32 used_step, int delta) const
{
    auto steps = used_steps();
    auto index = steps.find_first_index(used_step);
    if (!index.has_value())
        return {};
    auto target_index = static_cast<i64>(*index) + delta;
    if (target_index < 0 || static_cast<size_t>(target_index) >= steps.size())
        return {};
    return steps[target_index];
}

Vector<Web::HTML::CrossProcessId> TraversableSessionHistory::document_states_holding_local_file_content() const
{
    Vector<Web::HTML::CrossProcessId> ids;
    for_each_document_state(m_visits, [&](CanonicalDocumentState& document_state) {
        if (document_state.held_local_file_content)
            ids.append(document_state.id);
    });
    return ids;
}

Vector<Web::HTML::SessionHistoryEntryDescriptor> TraversableSessionHistory::entries() const
{
    Vector<Web::HTML::SessionHistoryEntryDescriptor> entries;
    for (auto const& [step, entry] : top_level_entries())
        entries.append(entry->descriptor(step));
    return entries;
}

Web::HTML::SessionHistoryEntryDescriptor TraversableSessionHistory::entry_descriptor(CanonicalSessionHistoryEntry const& entry) const
{
    // NB: An entry that isn't in the session history yet has no step.
    return entry.descriptor(step_of(entry).value_or(0));
}

TraversableSessionHistory TraversableSessionHistory::copy_with_fresh_ids(Function<Web::HTML::CrossProcessId()> const& allocate_cross_process_id) const
{
    HashMap<CanonicalDocumentState const*, NonnullRefPtr<CanonicalDocumentState>> copied_document_states;
    HashMap<CanonicalSessionHistoryEntry const*, NonnullRefPtr<CanonicalSessionHistoryEntry>> copied_entries;
    HashMap<Web::HTML::CrossProcessId, Web::HTML::CrossProcessId> assigned_navigable_ids;

    auto visits = m_visits;
    for (auto& visit : visits) {
        for_each_node(visit.top, [&](VisitNode& node) {
            node.entry = copied_entries.ensure(node.entry.ptr(), [&] {
                auto const& document_state = *node.entry->document_state;
                return node.entry->copy_with_document_state(copied_document_states.ensure(&document_state, [&] {
                    return document_state.copy_with_id(allocate_cross_process_id());
                }));
            });
            if (&node != &visit.top)
                node.navigable_id = assigned_navigable_ids.ensure(node.navigable_id, [&] { return allocate_cross_process_id(); });
        });
    }
    return { move(visits), get_the_used_step(m_current_session_history_step) };
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-all-used-history-steps
Vector<i32> TraversableSessionHistory::used_steps() const
{
    Vector<i32> steps;
    steps.ensure_capacity(m_visits.size());
    for (auto const& visit : m_visits)
        steps.unchecked_append(visit.step);
    return steps;
}

bool TraversableSessionHistory::has_only_top_level_used_steps() const
{
    return size() == m_visits.size() && all_of(m_visits, [](auto const& visit) { return visit.top.children.is_empty(); });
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
Optional<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>> TraversableSessionHistory::get_session_history_entries(CanonicalNavigable const& navigable) const
{
    // AD-HOC: A navigable has no entries until the update for its creation has run. Nor does one created in a frame's
    //         initial about:blank while the frame repopulates the entries its nested history kept, as that document is
    //         about to be replaced.
    auto position = find_node_position(navigable);
    if (!position.has_value())
        return {};

    Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> entries;
    for (auto& [step, entry] : entries_at(*position))
        entries.append(move(entry));
    return entries;
}

CanonicalSessionHistoryEntry& TraversableSessionHistory::current_entry() const
{
    return const_cast<CanonicalSessionHistoryEntry&>(*m_visits[current_used_step_index()].top.entry);
}

CanonicalSessionHistoryEntry* TraversableSessionHistory::entry_at(size_t index) const
{
    auto entries = top_level_entries();
    if (index >= entries.size())
        return nullptr;
    return entries[index].entry.ptr();
}

CanonicalSessionHistoryEntry* TraversableSessionHistory::top_level_entry_for_step(i32 step) const
{
    auto index = last_index_at_or_before(m_visits, step);
    if (!index.has_value())
        return nullptr;
    return const_cast<CanonicalSessionHistoryEntry*>(m_visits[*index].top.entry.ptr());
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-the-used-step
i32 TraversableSessionHistory::get_the_used_step(i32 step) const
{
    // 1. Let steps be the result of getting all used history steps within traversable.
    // 2. Return the greatest item in steps that is less than or equal to step.
    return m_visits[index_of_used_step(step)].step;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-the-target-history-entry
CanonicalSessionHistoryEntry* TraversableSessionHistory::get_the_target_history_entry(CanonicalNavigable const& navigable, i32 step) const
{
    // 1. Let entries be the result of getting session history entries for navigable.
    auto position = find_node_position(navigable);
    if (!position.has_value())
        return nullptr;

    // 2. Return the item in entries that has the greatest step less than or equal to step.
    // NB: That is the entry the step selects, or if the step doesn't display navigable, the last one that was selected
    //     before it.
    auto index = last_index_at_or_before(m_visits, step);
    if (!index.has_value())
        return nullptr;
    for (size_t i = *index + 1; i-- > 0;) {
        if (auto const* node = node_at(m_visits[i], *position))
            return const_cast<CanonicalSessionHistoryEntry*>(node->entry.ptr());
    }
    return nullptr;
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

Web::HTML::HistoryObjectLengthAndIndex TraversableSessionHistory::get_the_history_object_length_and_index(i32 step, CanonicalSessionHistoryEntry const& target_entry, Web::HTML::HistoryEntryUpdates const& target_entry_updates) const
{
    auto const& replacement_document_state = target_entry_updates.replacement_document_state;
    if (!replacement_document_state.has_value() || replacement_document_state->id == target_entry.document_state->id)
        return get_the_history_object_length_and_index(step);

    TraversableSessionHistory updated_history { m_visits, m_current_session_history_step };
    updated_history.did_replace_document_state_of(target_entry);
    return updated_history.get_the_history_object_length_and_index(updated_history.get_the_used_step(step));
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-session-history-entries-for-the-navigation-api
Optional<Vector<Web::HTML::SessionHistoryEntryDescriptor>> TraversableSessionHistory::get_session_history_entries_for_the_navigation_api(CanonicalNavigable const& navigable, i32 target_step, Web::HTML::HistoryEntryUpdates const& target_entry_updates) const
{
    // 1. Let rawEntries be the result of getting session history entries for navigable.
    auto position = find_node_position(navigable);
    if (!position.has_value())
        return {};
    auto raw_entries = entries_at(*position);

    // 2. Let entriesForNavigationAPI be a new empty list.
    Vector<Web::HTML::SessionHistoryEntryDescriptor> entries_for_navigation_api;

    // 3. Let startingIndex be the index of the session history entry in rawEntries who has the greatest step less
    //    than or equal to targetStep.
    auto const* target_entry = get_the_target_history_entry(navigable, target_step);
    auto starting_index = raw_entries.find_first_index_if([&](auto const& raw_entry) { return raw_entry.entry == target_entry; });
    if (!starting_index.has_value())
        return entries_for_navigation_api;

    // 4. Append rawEntries[startingIndex] to entriesForNavigationAPI.
    auto const& [starting_step, starting_entry_ref] = raw_entries[*starting_index];
    auto const& starting_entry = *starting_entry_ref;
    entries_for_navigation_api.append(starting_entry.descriptor(starting_step));

    // 5. Let startingOrigin be rawEntries[startingIndex]'s document state's origin.
    // NB: The spec sets this origin when it populates the entry's document. We only apply it on activation, see
    //     CanonicalNavigable::activate_history_entry().
    auto const& starting_origin = target_entry_updates.origin.has_value() ? target_entry_updates.origin : starting_entry.document_state->origin;
    auto is_same_origin_with_starting_entry = [&](CanonicalSessionHistoryEntry const& entry) {
        if (entry.document_state == starting_entry.document_state && !target_entry_updates.replacement_document_state.has_value())
            return true;
        auto const& entry_origin = entry.document_state->origin;
        return starting_origin.has_value() && entry_origin.has_value() && entry_origin->is_same_origin(*starting_origin);
    };

    // 6. Let i be startingIndex − 1.
    auto i = static_cast<i64>(*starting_index) - 1;

    // 7. While i > 0:
    // AD-HOC: Implement "while i >= 0" to avoid dropping a same-origin rawEntries[0].
    //         https://github.com/whatwg/html/issues/12644
    while (i >= 0) {
        auto const& [step, entry_ref] = raw_entries[static_cast<size_t>(i)];
        auto const& entry = *entry_ref;

        // 1. If rawEntries[i]'s document state's origin is not same origin with startingOrigin, then break.
        if (!is_same_origin_with_starting_entry(entry))
            break;

        // 2. Prepend rawEntries[i] to entriesForNavigationAPI.
        entries_for_navigation_api.prepend(entry.descriptor(step));

        // 3. Set i to i − 1.
        --i;
    }

    // 8. Set i to startingIndex + 1.
    i = static_cast<i64>(*starting_index) + 1;

    // 9. While i < rawEntries's size:
    while (i < static_cast<i64>(raw_entries.size())) {
        auto const& [step, entry_ref] = raw_entries[static_cast<size_t>(i)];
        auto const& entry = *entry_ref;

        // 1. If rawEntries[i]'s document state's origin is not same origin with startingOrigin, then break.
        if (!is_same_origin_with_starting_entry(entry))
            break;

        // 2. Append rawEntries[i] to entriesForNavigationAPI.
        entries_for_navigation_api.append(entry.descriptor(step));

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
