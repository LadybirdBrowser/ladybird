/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebView/CanonicalSessionHistoryEntry.h>

namespace WebView {

NonnullRefPtr<CanonicalDocumentState> CanonicalDocumentState::create(Web::HTML::CrossProcessId id)
{
    return adopt_ref(*new CanonicalDocumentState(id));
}

NonnullRefPtr<CanonicalDocumentState> CanonicalDocumentState::create(Web::HTML::CrossProcessId id, NonnullRefPtr<CanonicalDocument> document)
{
    auto document_state = create(id);
    document_state->document = move(document);
    return document_state;
}

CanonicalDocumentState::CanonicalDocumentState(Web::HTML::CrossProcessId id)
    : id(id)
{
}

CanonicalDocumentState::~CanonicalDocumentState() = default;

Web::HTML::SessionHistoryDocumentStateDescriptor CanonicalDocumentState::descriptor() const
{
    return {
        .id = id,
        .history_policy_container = history_policy_container,
        .request_referrer = request_referrer,
        .request_referrer_policy = request_referrer_policy,
        .initiator_origin = initiator.map([](auto const& creator) { return creator.origin; }),
        .origin = origin,
        .about_base_url = about_base_url,
        .resource = resource,
        .navigation_same_site_status = navigation_same_site_status,
        .reload_pending = reload_pending,
        .reload_bypasses_cache = reload_bypasses_cache,
        .ever_populated = ever_populated,
        .user_agent_initiated = user_agent_initiated,
        .navigable_target_name = navigable_target_name,
        .nested_histories = {},
    };
}

NonnullRefPtr<CanonicalDocumentState> CanonicalDocumentState::copy_with_id(Web::HTML::CrossProcessId id) const
{
    auto copy = create(id);
    copy->history_policy_container = history_policy_container;
    copy->request_referrer = request_referrer;
    copy->request_referrer_policy = request_referrer_policy;
    copy->initiator = initiator;
    copy->origin = origin;
    copy->about_base_url = about_base_url;
    copy->resource = resource;
    copy->navigation_same_site_status = navigation_same_site_status;
    copy->reload_pending = reload_pending;
    copy->reload_bypasses_cache = reload_bypasses_cache;
    copy->ever_populated = ever_populated;
    copy->user_agent_initiated = user_agent_initiated;
    copy->navigable_target_name = navigable_target_name;
    copy->held_local_file_content = held_local_file_content;
    copy->held_extension_uuid = held_extension_uuid;
    return copy;
}

void CanonicalDocumentState::record_populated_document(CanonicalDocument const& document)
{
    if (document.creation_url().scheme() == "file"sv)
        held_local_file_content = true;
    if (auto const& uuid = document.extension_uuid(); uuid.has_value())
        held_extension_uuid = *uuid;
}

// NB: A renderer's update leaves the origins recorded by the Hub alone.
static void update_document_state_from_descriptor(CanonicalDocumentState& document_state, Web::HTML::SessionHistoryDocumentStateDescriptor const& descriptor)
{
    document_state.history_policy_container = descriptor.history_policy_container;
    document_state.request_referrer = descriptor.request_referrer;
    document_state.request_referrer_policy = descriptor.request_referrer_policy;
    document_state.about_base_url = descriptor.about_base_url;
    document_state.resource = descriptor.resource;
    document_state.navigation_same_site_status = descriptor.navigation_same_site_status;
    document_state.reload_pending = descriptor.reload_pending;
    document_state.reload_bypasses_cache = descriptor.reload_bypasses_cache;
    document_state.ever_populated = descriptor.ever_populated;
    document_state.user_agent_initiated = descriptor.user_agent_initiated;
    document_state.navigable_target_name = descriptor.navigable_target_name;
}

NonnullRefPtr<CanonicalDocumentState> CanonicalDocumentState::create_from_descriptor(Web::HTML::SessionHistoryDocumentStateDescriptor const& descriptor, Optional<DocumentCreator> initiator)
{
    auto state = create(descriptor.id);
    state->initiator = move(initiator);
    state->origin = descriptor.origin;
    update_document_state_from_descriptor(state, descriptor);
    return state;
}

// Whether a document state is among the entries of its own nested histories, which a stored snapshot's descriptors
// naming one another's document states can make it.
static bool has_document_state_cycle(Web::HTML::SessionHistoryDocumentStateDescriptor const& document_state, Vector<Web::HTML::CrossProcessId>& ancestors)
{
    if (ancestors.contains_slow(document_state.id))
        return true;
    ancestors.append(document_state.id);
    for (auto const& nested_history : document_state.nested_histories) {
        for (auto const& entry : nested_history.entries) {
            if (has_document_state_cycle(entry.document_state, ancestors))
                return true;
        }
    }
    ancestors.take_last();
    return false;
}

static ErrorOr<NonnullRefPtr<CanonicalSessionHistoryEntry>> entry_from_descriptor(Web::HTML::SessionHistoryEntryDescriptor const& descriptor, NonnullRefPtr<CanonicalDocumentState> document_state)
{
    Vector<Web::HTML::CrossProcessId> ancestors;
    if (has_document_state_cycle(descriptor.document_state, ancestors))
        return Error::from_string_literal("A session history entry's document state is among its nested histories' entries");
    auto entry = CanonicalSessionHistoryEntry::create(move(document_state));
    entry->url = descriptor.url;
    entry->classic_history_api_state = descriptor.classic_history_api_state;
    entry->navigation_api_state = descriptor.navigation_api_state;
    entry->navigation_api_key = descriptor.navigation_api_key;
    entry->navigation_api_id = descriptor.navigation_api_id;
    entry->scroll_restoration_mode = descriptor.scroll_restoration_mode;
    entry->scroll_position_data = descriptor.scroll_position_data;
    entry->directive_state_id = descriptor.directive_state_id;
    entry->directive_state_value = descriptor.directive_state_value;
    return entry;
}

ErrorOr<NonnullRefPtr<CanonicalSessionHistoryEntry>> CanonicalSessionHistoryEntry::create_from_descriptor(Web::HTML::SessionHistoryEntryDescriptor const& descriptor, Optional<DocumentCreator> initiator)
{
    return entry_from_descriptor(descriptor, CanonicalDocumentState::create_from_descriptor(descriptor.document_state, move(initiator)));
}

ErrorOr<NonnullRefPtr<CanonicalSessionHistoryEntry>> CanonicalSessionHistoryEntry::create_from_descriptor(Web::HTML::SessionHistoryEntryDescriptor const& descriptor)
{
    auto initiator = descriptor.document_state.initiator_origin.map([](auto const& origin) { return DocumentCreator { origin }; });
    return create_from_descriptor(descriptor, move(initiator));
}

ErrorOr<NonnullRefPtr<CanonicalSessionHistoryEntry>> CanonicalSessionHistoryEntry::create_from_descriptor(Web::HTML::SessionHistoryEntryDescriptor const& descriptor, DocumentStates& document_states, UpdateDocumentState update_document_state)
{
    auto id = descriptor.document_state.id;
    if (auto existing = document_states.find(id); existing != document_states.end()) {
        auto entry = TRY(entry_from_descriptor(descriptor, existing->value));
        if (update_document_state == UpdateDocumentState::Yes)
            update_document_state_from_descriptor(*entry->document_state, descriptor.document_state);
        return entry;
    }
    auto entry = TRY(create_from_descriptor(descriptor));
    document_states.set(id, entry->document_state);
    return entry;
}

NonnullRefPtr<CanonicalSessionHistoryEntry> CanonicalSessionHistoryEntry::create(NonnullRefPtr<CanonicalDocumentState> document_state)
{
    return adopt_ref(*new CanonicalSessionHistoryEntry(move(document_state)));
}

CanonicalSessionHistoryEntry::CanonicalSessionHistoryEntry(NonnullRefPtr<CanonicalDocumentState> document_state)
    : document_state(move(document_state))
{
}

CanonicalSessionHistoryEntry::~CanonicalSessionHistoryEntry() = default;

Web::HTML::SessionHistoryEntryDescriptor CanonicalSessionHistoryEntry::descriptor(i32 step) const
{
    return {
        .step = step,
        .url = url,
        .document_state = document_state->descriptor(),
        .classic_history_api_state = classic_history_api_state,
        .navigation_api_state = navigation_api_state,
        .navigation_api_key = navigation_api_key,
        .navigation_api_id = navigation_api_id,
        .scroll_restoration_mode = scroll_restoration_mode,
        .scroll_position_data = scroll_position_data,
        .directive_state_id = directive_state_id,
        .directive_state_value = directive_state_value,
    };
}

NonnullRefPtr<CanonicalSessionHistoryEntry> CanonicalSessionHistoryEntry::copy_with_document_state(NonnullRefPtr<CanonicalDocumentState> document_state) const
{
    auto copy = create(move(document_state));
    copy->url = url;
    copy->classic_history_api_state = classic_history_api_state;
    copy->navigation_api_state = navigation_api_state;
    copy->navigation_api_key = navigation_api_key;
    copy->navigation_api_id = navigation_api_id;
    copy->scroll_restoration_mode = scroll_restoration_mode;
    copy->scroll_position_data = scroll_position_data;
    copy->directive_state_id = directive_state_id;
    copy->directive_state_value = directive_state_value;
    return copy;
}

}
