/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NumericLimits.h>
#include <AK/StringBuilder.h>
#include <LibCore/EventLoop.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalSessionHistoryEntry.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/HistoryDebug.h>
#include <LibWebView/SessionHistory.h>
#include <LibWebView/WebContentClient.h>

static NonnullRefPtr<WebView::CanonicalSessionHistoryEntry> initial_history_entry()
{
    return MUST(WebView::CanonicalSessionHistoryEntry::create_from_descriptor(Web::HTML::create_initial_session_history_entry_descriptor({}, {}, {}, {})));
}

static void give_active_document(WebView::CanonicalNavigable& navigable)
{
    navigable.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).document)));
}

static Web::HTML::CrossProcessId navigable_id(StringView id)
{
    if (id == "frame-1"sv)
        return { 1, 1 };
    if (id == "frame"sv)
        return { 1, 2 };
    if (id == "child"sv)
        return { 1, 3 };
    if (id == "grandchild"sv)
        return { 1, 4 };
    if (id == "1"sv)
        return { 2, 1 };
    VERIFY_NOT_REACHED();
}

static Web::HTML::CrossProcessId test_document_state_id(u64 local_id)
{
    VERIFY(local_id > 0);
    return { 3, local_id };
}

static Web::HTML::CrossProcessId allocate_test_ui_process_document_state_id()
{
    static Web::HTML::CrossProcessIdAllocator allocator { .namespace_id = 4 };
    return allocator.allocate();
}

static Web::HTML::SessionHistoryNestedHistoryDescriptor nested_history(StringView id, Vector<Web::HTML::SessionHistoryEntryDescriptor> entries)
{
    return {
        .id = navigable_id(id),
        .entries = move(entries),
    };
}

static URL::URL parse_url(StringView url)
{
    auto parsed_url = URL::Parser::basic_parse(url);
    VERIFY(parsed_url.has_value());
    return parsed_url.release_value();
}

static Web::HTML::StorageSerializationRecord state_record(u8 byte)
{
    return Web::HTML::StorageSerializationRecord { MUST(ByteBuffer::copy({ &byte, 1 })) };
}

// Each test entry has a document state of its own, unless a test gives it one.
static u64 s_next_test_document_state_local_id = 1000000;

static Web::HTML::SessionHistoryEntryDescriptor create_test_entry(i32 step, URL::URL url)
{
    return {
        .step = step,
        .url = move(url),
        .document_state = {
            .id = test_document_state_id(s_next_test_document_state_local_id++),
            .history_policy_container = Web::HTML::DocumentStateClient::Tag,
            .request_referrer = Web::Fetch::Infrastructure::RequestReferrer::Client,
            .request_referrer_policy = Web::ReferrerPolicy::DEFAULT_REFERRER_POLICY,
            .initiator_origin = {},
            .origin = {},
            .about_base_url = {},
            .resource = {},
            .reload_pending = false,
            .ever_populated = false,
            .navigable_target_name = {},
            .nested_histories = {},
        },
        .classic_history_api_state = {},
        .navigation_api_state = {},
        .navigation_api_key = {},
        .navigation_api_id = {},
        .scroll_restoration_mode = Web::HTML::ScrollRestorationMode::Auto,
        .scroll_position_data = {},
        .directive_state_id = test_document_state_id(2000 + static_cast<u64>(step)),
        .directive_state_value = {},
    };
}

static Web::HTML::SessionHistoryEntryDescriptor entry(i32 step, StringView url)
{
    return create_test_entry(step, parse_url(url));
}

static Web::HTML::PendingSessionHistoryEntryDescriptor pending_entry(Web::HTML::SessionHistoryEntryDescriptor entry)
{
    return {
        .url = move(entry.url),
        .document_state = move(entry.document_state),
        .classic_history_api_state = move(entry.classic_history_api_state),
        .navigation_api_state = move(entry.navigation_api_state),
        .navigation_api_key = move(entry.navigation_api_key),
        .navigation_api_id = move(entry.navigation_api_id),
        .scroll_restoration_mode = entry.scroll_restoration_mode,
        .scroll_position_data = move(entry.scroll_position_data),
        .directive_state_id = entry.directive_state_id,
        .directive_state_value = move(entry.directive_state_value),
    };
}

static Web::HTML::SessionHistoryEntryDescriptor entry_with_step(Web::HTML::PendingSessionHistoryEntryDescriptor entry, i32 step)
{
    return {
        .step = step,
        .url = move(entry.url),
        .document_state = move(entry.document_state),
        .classic_history_api_state = move(entry.classic_history_api_state),
        .navigation_api_state = move(entry.navigation_api_state),
        .navigation_api_key = move(entry.navigation_api_key),
        .navigation_api_id = move(entry.navigation_api_id),
        .scroll_restoration_mode = entry.scroll_restoration_mode,
        .scroll_position_data = move(entry.scroll_position_data),
        .directive_state_id = entry.directive_state_id,
        .directive_state_value = move(entry.directive_state_value),
    };
}

static NonnullRefPtr<WebView::CanonicalSessionHistoryEntry> canonical_entry(Web::HTML::SessionHistoryEntryDescriptor const& descriptor)
{
    return MUST(WebView::CanonicalSessionHistoryEntry::create_from_descriptor(descriptor));
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-cross-document-navigation
static Optional<i32> finalize_cross_document_navigation_for_testing(WebView::TraversableSessionHistory& history, WebView::CanonicalNavigable const& navigable, Web::HTML::PendingSessionHistoryEntryDescriptor pending_history_entry, Web::HTML::HistoryHandlingBehavior history_handling)
{
    auto history_entry = canonical_entry(entry_with_step(move(pending_history_entry), 0));
    if (history_handling != Web::HTML::HistoryHandlingBehavior::Replace)
        return history.push_session_history_entry(navigable, move(history_entry));

    auto const& entry_to_replace = navigable.active_session_history_entry();
    if (!entry_to_replace || !history.replace_session_history_entry(navigable, *entry_to_replace, history_entry))
        return {};
    if (history_entry->document_state->origin.has_value()
        && entry_to_replace->document_state->origin.has_value()
        && history_entry->document_state->origin->is_same_origin(*entry_to_replace->document_state->origin)) {
        history_entry->navigation_api_key = entry_to_replace->navigation_api_key;
    }
    return history.current_step();
}

static Web::HTML::SessionHistoryEntryDescriptor entry(i32 step, StringView url, u8 classic_history_api_state, u8 navigation_api_state, StringView navigation_api_key, StringView navigation_api_id, Web::HTML::ScrollRestorationMode scroll_restoration_mode)
{
    auto entry = create_test_entry(step, parse_url(url));
    entry.classic_history_api_state = state_record(classic_history_api_state);
    entry.navigation_api_state = state_record(navigation_api_state);
    entry.navigation_api_key = Utf16String::from_utf8(navigation_api_key);
    entry.navigation_api_id = Utf16String::from_utf8(navigation_api_id);
    entry.scroll_restoration_mode = scroll_restoration_mode;
    return entry;
}

static Web::HTML::SessionHistoryEntryDescriptor entry(i32 step, StringView url, u64 document_state_id, StringView navigable_target_name)
{
    auto entry = create_test_entry(step, parse_url(url));
    entry.document_state.id = test_document_state_id(document_state_id);
    entry.document_state.ever_populated = true;
    entry.document_state.navigable_target_name = Utf16String::from_utf8(navigable_target_name);
    return entry;
}

static Web::HTML::SessionHistoryEntryDescriptor entry_with_reload_pending(i32 step, StringView url, u64 document_state_id, StringView navigable_target_name, Vector<Web::HTML::SessionHistoryNestedHistoryDescriptor> nested_histories)
{
    auto entry = create_test_entry(step, parse_url(url));
    entry.document_state.id = test_document_state_id(document_state_id);
    entry.document_state.reload_pending = true;
    entry.document_state.ever_populated = true;
    entry.document_state.navigable_target_name = Utf16String::from_utf8(navigable_target_name);
    entry.document_state.nested_histories = move(nested_histories);
    return entry;
}

static Web::HTML::SessionHistoryEntryDescriptor entry_with_post_resource(i32 step, StringView url)
{
    auto entry = create_test_entry(step, parse_url(url));
    entry.document_state.resource = Web::HTML::POSTResource {
        .request_body = MUST(ByteBuffer::copy("field=value"sv.bytes())),
        .request_content_type = Web::HTML::POSTResource::RequestContentType::ApplicationXWWWFormUrlencoded,
    };
    return entry;
}

static Web::HTML::SessionHistoryEntryDescriptor entry(i32 step, StringView url, Vector<Web::HTML::SessionHistoryNestedHistoryDescriptor> nested_histories)
{
    auto entry = create_test_entry(step, parse_url(url));
    entry.document_state.nested_histories = move(nested_histories);
    return entry;
}

static Web::HTML::SessionHistoryEntryDescriptor entry(i32 step, StringView url, u64 document_state_id, StringView navigable_target_name, Vector<Web::HTML::SessionHistoryNestedHistoryDescriptor> nested_histories)
{
    auto entry = create_test_entry(step, parse_url(url));
    entry.document_state.id = test_document_state_id(document_state_id);
    entry.document_state.ever_populated = true;
    entry.document_state.navigable_target_name = Utf16String::from_utf8(navigable_target_name);
    entry.document_state.nested_histories = move(nested_histories);
    return entry;
}

static Web::HTML::SameDocumentNavigationEntry same_document_entry(Web::HTML::SessionHistoryEntryDescriptor entry)
{
    return {
        .url = move(entry.url),
        .document_state_id = entry.document_state.id,
        .classic_history_api_state = move(entry.classic_history_api_state),
        .navigation_api_state = move(entry.navigation_api_state),
        .navigation_api_key = move(entry.navigation_api_key),
        .navigation_api_id = move(entry.navigation_api_id),
        .scroll_restoration_mode = entry.scroll_restoration_mode,
        .scroll_position_data = move(entry.scroll_position_data),
        .directive_state_id = entry.directive_state_id,
        .directive_state_value = move(entry.directive_state_value),
    };
}

TEST_CASE(fragment_directive_state_is_separate_from_entry_url)
{
    auto entry = create_test_entry(0, parse_url("https://example.test/#feature-detectability"sv));
    entry.directive_state_value = "text=For-,feature%20detectability"_string;
    EXPECT_EQ(
        WebView::display_url_for_session_history_entry(entry),
        parse_url("https://example.test/#feature-detectability:~:text=For-,feature%20detectability"sv));
    EXPECT_EQ(
        WebView::display_url_for_session_history_entry(entry, false),
        parse_url("https://example.test/#feature-detectability"sv));

    entry.directive_state_value.clear();
    EXPECT_EQ(
        WebView::display_url_for_session_history_entry(entry),
        parse_url("https://example.test/#feature-detectability"sv));

    entry.directive_state_value = "text=For-,feature%20detectability"_string;
    auto canonical_entry = MUST(WebView::CanonicalSessionHistoryEntry::create_from_descriptor(entry));
    auto descriptor = canonical_entry->descriptor(0);
    EXPECT_EQ(descriptor.url, parse_url("https://example.test/#feature-detectability"sv));
    EXPECT_EQ(descriptor.directive_state_value, "text=For-,feature%20detectability"sv);
}

static void expect_entry(WebView::TraversableSessionHistory const& history, size_t index, i32 expected_step, StringView expected_url)
{
    auto* entry = history.entry_at(index);
    VERIFY(entry);
    EXPECT_EQ(history.step_of(*entry), expected_step);
    EXPECT_EQ(entry->url, parse_url(expected_url));
}

static void expect_current_entry(WebView::TraversableSessionHistory const& history, i32 expected_step, StringView expected_url)
{
    auto* entry = &history.current_entry();
    EXPECT_EQ(history.step_of(*entry), expected_step);
    EXPECT_EQ(entry->url, parse_url(expected_url));
}

static void expect_entry_state(Web::HTML::SessionHistoryEntryDescriptor const& entry, u8 expected_classic_history_api_state, u8 expected_navigation_api_state, StringView expected_navigation_api_key, StringView expected_navigation_api_id, Web::HTML::ScrollRestorationMode expected_scroll_restoration_mode)
{
    EXPECT(entry.classic_history_api_state == state_record(expected_classic_history_api_state));
    EXPECT(entry.navigation_api_state == state_record(expected_navigation_api_state));
    EXPECT_EQ(entry.navigation_api_key, MUST(String::from_utf8(expected_navigation_api_key)));
    EXPECT_EQ(entry.navigation_api_id, MUST(String::from_utf8(expected_navigation_api_id)));
    EXPECT_EQ(entry.scroll_restoration_mode, expected_scroll_restoration_mode);
}

static void expect_entry_resource(Web::HTML::SessionHistoryEntryDescriptor const& entry, StringView expected_resource)
{
    if (expected_resource == "post"sv) {
        EXPECT(entry.document_state.resource.has<Web::HTML::POSTResource>());
        return;
    }

    if (expected_resource == "string"sv) {
        EXPECT(entry.document_state.resource.has<Utf16String>());
        return;
    }

    VERIFY(expected_resource == "none"sv);
    EXPECT(entry.document_state.resource.has<Empty>());
}

static void expect_used_step(WebView::TraversableSessionHistory const& history, size_t index, i32 expected_step)
{
    auto used_steps = history.used_steps();
    VERIFY(index < used_steps.size());
    EXPECT_EQ(used_steps[index], expected_step);
}

static bool can_go_back(WebView::TraversableSessionHistory const& history)
{
    return history.current_used_step_index() > 0;
}

static bool can_go_forward(WebView::TraversableSessionHistory const& history)
{
    return history.current_used_step_index() + 1 < history.used_step_count();
}

static void expect_nested_history(WebView::TraversableSessionHistory const& history, WebView::CanonicalSessionHistoryEntry const& entry, size_t index, StringView expected_id, size_t expected_size)
{
    auto nested_histories = history.nested_histories(*entry.document_state);
    VERIFY(index < nested_histories.size());
    EXPECT_EQ(nested_histories[index].id, navigable_id(expected_id));
    EXPECT_EQ(nested_histories[index].entries.size(), expected_size);
}

static void expect_nested_entry(WebView::NestedHistory const& nested_history, size_t index, i32 expected_step, StringView expected_url)
{
    VERIFY(index < nested_history.entries.size());
    EXPECT_EQ(nested_history.entries[index].step, expected_step);
    EXPECT_EQ(nested_history.entries[index].entry->url, parse_url(expected_url));
}

TEST_CASE(entry_updates_address_the_navigables_session_history_entries)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    traversable.set_id({ 9, 1 });
    give_active_document(traversable);
    auto& child = traversable.append_child(make<WebView::CanonicalNavigable>(navigable_id("frame-1"sv)));

    auto child_entries = Vector {
        entry(0, "https://child.example/0"sv, 3, 3, "child-0"sv, "child-id-0"sv, Web::HTML::ScrollRestorationMode::Auto),
        entry(2, "https://child.example/1"sv, 4, 4, "child-1"sv, "child-id-1"sv, Web::HTML::ScrollRestorationMode::Auto),
    };
    auto updated_entry_identity = Web::HTML::SessionHistoryEntryIdentity {
        .document_state_id = child_entries[1].document_state.id,
        .navigation_api_id = child_entries[1].navigation_api_id,
    };

    // Both top-level entries belong to one document, so they share its document state and nested histories.
    Vector<Web::HTML::SessionHistoryEntryDescriptor> entries {
        entry(0, "https://top.example/0"sv, 1, "main"sv, { nested_history("frame-1"sv, child_entries) }),
        entry(1, "https://top.example/1"sv, 1, "main"sv, { nested_history("frame-1"sv, child_entries) }),
    };
    EXPECT(traversable.initialize_session_history_for_testing(move(entries), { 0, 1, 2 }, 2));

    EXPECT(traversable.update_session_history_entry_navigation_api_state(child, updated_entry_identity, state_record(9)));
    EXPECT(traversable.update_session_history_entry_scroll_restoration_mode(child, updated_entry_identity, Web::HTML::ScrollRestorationMode::Manual));

    auto const& history = traversable.session_history();
    VERIFY(history.size() == 2);
    for (size_t i = 0; i < history.size(); ++i) {
        expect_nested_history(history, *history.entry_at(i), 0, "frame-1"sv, 2);
        auto nested_entries = history.nested_histories(*history.entry_at(i)->document_state)[0].entries;
        expect_entry_state(nested_entries[0].entry->descriptor(nested_entries[0].step), 3, 3, "child-0"sv, "child-id-0"sv, Web::HTML::ScrollRestorationMode::Auto);
        expect_entry_state(nested_entries[1].entry->descriptor(nested_entries[1].step), 4, 9, "child-1"sv, "child-id-1"sv, Web::HTML::ScrollRestorationMode::Manual);
    }

    // An entry of another navigable's session history entries is not addressable through this one.
    EXPECT(!traversable.update_session_history_entry_navigation_api_state(traversable, updated_entry_identity, state_record(8)));
}

TEST_CASE(entry_updates_require_entry_and_document_state_identity)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    traversable.set_id({ 9, 1 });
    give_active_document(traversable);

    auto current_entry = entry(0, "https://example.com/"sv, 10, "main"sv);
    current_entry.navigation_api_key = Utf16String::from_utf8("current"sv);
    current_entry.navigation_api_id = Utf16String::from_utf8("current-id"sv);
    EXPECT(traversable.initialize_session_history_for_testing({ move(current_entry) }, { 0 }, 0));

    auto entry_identity = Web::HTML::SessionHistoryEntryIdentity {
        .document_state_id = test_document_state_id(11),
        .navigation_api_id = Utf16String::from_utf8("current-id"sv),
    };
    EXPECT(!traversable.update_session_history_entry_scroll_restoration_mode(traversable, entry_identity, Web::HTML::ScrollRestorationMode::Manual));

    entry_identity.document_state_id = test_document_state_id(10);
    entry_identity.navigation_api_id = Utf16String::from_utf8("other-id"sv);
    EXPECT(!traversable.update_session_history_entry_scroll_restoration_mode(traversable, entry_identity, Web::HTML::ScrollRestorationMode::Manual));

    entry_identity.navigation_api_id = Utf16String::from_utf8("current-id"sv);
    EXPECT(traversable.update_session_history_entry_scroll_restoration_mode(traversable, entry_identity, Web::HTML::ScrollRestorationMode::Manual));

    auto const* updated_entry = &traversable.session_history().current_entry();
    EXPECT_EQ(updated_entry->scroll_restoration_mode, Web::HTML::ScrollRestorationMode::Manual);
}

TEST_CASE(queued_same_document_entries_are_addressed_by_identity)
{
    Core::EventLoop event_loop;
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    traversable.set_id({ 9, 1 });
    give_active_document(traversable);

    auto current_entry = entry(0, "https://example.com/current"sv, 10, "main"sv);
    current_entry.navigation_api_key = Utf16String::from_utf8("shared-key"sv);
    current_entry.navigation_api_id = Utf16String::from_utf8("current-id"sv);
    EXPECT(traversable.initialize_session_history_for_testing({ move(current_entry) }, { 0 }, 0));

    auto first_entry = entry(0, "https://example.com/first"sv, 10, "main"sv);
    first_entry.navigation_api_key = Utf16String::from_utf8("shared-key"sv);
    first_entry.navigation_api_id = Utf16String::from_utf8("first-id"sv);
    first_entry.navigation_api_state = state_record(1);

    auto replacement_entry = entry(0, "https://example.com/replacement"sv, 10, "main"sv);
    replacement_entry.navigation_api_key = Utf16String::from_utf8("shared-key"sv);
    replacement_entry.navigation_api_id = Utf16String::from_utf8("replacement-id"sv);
    replacement_entry.navigation_api_state = state_record(2);

    auto enqueue_push = [&](Web::HTML::CrossProcessId operation_id, Web::HTML::SessionHistoryEntryDescriptor entry) {
        Web::FinalizeSameDocumentNavigationHistoryOperationParameters parameters {
            .navigable_id = traversable.id(),
            .document_id = {},
            .target_entry = same_document_entry(move(entry)),
            .entry_to_replace = {},
            .previous_entry_persisted_state = {},
            .history_handling = Web::HTML::HistoryHandlingBehavior::Push,
            .user_involvement = Web::HTML::UserNavigationInvolvement::None,
            .kind = Web::SameDocumentNavigationKind::URLAndHistoryUpdate,
        };
        traversable.enqueue_history_operation(operation_id, move(parameters), {});
    };
    traversable.set_navigable_target_name(traversable, traversable.active_document().id(), Utf16String::from_utf8("updated-name"sv));
    enqueue_push({ 8, 1 }, move(first_entry));
    enqueue_push({ 8, 2 }, move(replacement_entry));

    auto replacement_identity = Web::HTML::SessionHistoryEntryIdentity {
        .document_state_id = test_document_state_id(10),
        .navigation_api_id = Utf16String::from_utf8("replacement-id"sv),
    };
    EXPECT(traversable.update_session_history_entry_navigation_api_state(traversable, replacement_identity, state_record(9)));
    EXPECT(traversable.update_session_history_entry_scroll_restoration_mode(traversable, replacement_identity, Web::HTML::ScrollRestorationMode::Manual));
    traversable.set_navigable_target_name(traversable, { 9, 2 }, Utf16String::from_utf8("stale-name"sv));

    auto queued_entries = traversable.queued_same_document_session_history_entries(traversable);
    EXPECT_EQ(queued_entries.size(), 2uz);
    EXPECT_EQ(queued_entries[0]->document_state->navigable_target_name, Utf16String::from_utf8("updated-name"sv));
    EXPECT(queued_entries[0]->navigation_api_state == state_record(1));
    EXPECT_EQ(queued_entries[0]->scroll_restoration_mode, Web::HTML::ScrollRestorationMode::Auto);
    EXPECT(queued_entries[1]->navigation_api_state == state_record(9));
    EXPECT_EQ(queued_entries[1]->scroll_restoration_mode, Web::HTML::ScrollRestorationMode::Manual);
    auto const* updated_current_entry = &traversable.session_history().current_entry();
    EXPECT_EQ(updated_current_entry->document_state->navigable_target_name, Utf16String::from_utf8("updated-name"sv));
}

TEST_CASE(restoring_a_history_entry_keeps_the_initiator_origin_but_not_its_isolation_key)
{
    auto descriptor = entry(0, "data:text/html,page"sv);
    auto origin = parse_url("https://a.example/"sv).origin();
    WebView::DocumentCreator initiator { origin, WebView::IsolationKey { origin } };
    auto original = MUST(WebView::CanonicalSessionHistoryEntry::create_from_descriptor(descriptor, initiator));
    VERIFY(original->document_state->initiator.has_value());
    EXPECT(original->document_state->initiator->origin.is_same_origin(origin));
    EXPECT(original->document_state->initiator->isolation_key == WebView::IsolationKey { origin });

    auto restored = MUST(WebView::CanonicalSessionHistoryEntry::create_from_descriptor(original->descriptor(0)));
    VERIFY(restored->document_state->initiator.has_value());
    EXPECT(restored->document_state->initiator->origin.is_same_origin(origin));
    EXPECT(!restored->document_state->initiator->isolation_key.has_value());
}

TEST_CASE(update_leaves_the_origins_of_a_document_state_alone)
{
    auto descriptor = entry(0, "https://a.example/"sv);
    auto origin = URL::Parser::basic_parse("https://a.example/"sv).release_value().origin();
    descriptor.document_state.origin = origin;
    descriptor.document_state.initiator_origin = origin;
    WebView::CanonicalSessionHistoryEntry::DocumentStates document_states;
    auto held_entry = MUST(WebView::CanonicalSessionHistoryEntry::create_from_descriptor(descriptor, document_states));

    auto other_origin = URL::Parser::basic_parse("https://b.example/"sv).release_value().origin();
    descriptor.document_state.origin = other_origin;
    descriptor.document_state.initiator_origin = other_origin;
    descriptor.document_state.ever_populated = true;
    auto updated_entry = MUST(WebView::CanonicalSessionHistoryEntry::create_from_descriptor(descriptor, document_states, WebView::CanonicalSessionHistoryEntry::UpdateDocumentState::Yes));

    EXPECT_EQ(updated_entry->document_state.ptr(), held_entry->document_state.ptr());
    EXPECT(held_entry->document_state->ever_populated);
    EXPECT(held_entry->document_state->origin->is_same_origin(origin));
    EXPECT(held_entry->document_state->initiator->origin.is_same_origin(origin));
}

TEST_CASE(entry_among_its_own_nested_histories_is_rejected)
{
    auto parent_entry = entry(0, "https://parent.example/"sv, 10, "main"sv, { nested_history("frame"sv, { entry(0, "https://child.example/"sv, 10, ""sv) }) });
    EXPECT(WebView::CanonicalSessionHistoryEntry::create_from_descriptor(parent_entry).is_error());
}

TEST_CASE(child_history_removal_uses_the_reported_parent_document_state)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    traversable.set_id({ 9, 1 });
    give_active_document(traversable);

    WebView::TraversableSessionHistory history { initial_history_entry() };
    auto earlier_parent_entry = entry(0, "https://parent.example/earlier"sv, 10, "main"sv);
    earlier_parent_entry.document_state.nested_histories.append(nested_history("frame"sv, {
                                                                                              entry(0, "https://child.example/earlier"sv),
                                                                                          }));
    auto current_parent_entry = entry(1, "https://parent.example/current"sv, 11, "main"sv);
    current_parent_entry.document_state.nested_histories.append(nested_history("frame"sv, {
                                                                                              entry(1, "https://child.example/current"sv),
                                                                                          }));
    auto update_result = history.initialize_for_testing({ move(earlier_parent_entry), move(current_parent_entry) }, { 0, 1 }, 1);
    EXPECT_EQ(update_result, true);

    EXPECT(history.remove_nested_history(traversable, test_document_state_id(10), navigable_id("frame"sv)));
    auto* earlier_entry = history.entry_at(0);
    VERIFY(earlier_entry);
    EXPECT(history.nested_histories(*earlier_entry->document_state).is_empty());
    auto* current_entry = history.entry_at(1);
    VERIFY(current_entry);
    expect_nested_history(history, *current_entry, 0, "frame"sv, 1);
    expect_nested_entry(history.nested_histories(*current_entry->document_state)[0], 0, 1, "https://child.example/current"sv);
}

TEST_CASE(traversal_by_delta_after_removing_the_current_child_step)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    traversable.set_id({ 9, 1 });
    give_active_document(traversable);

    auto parent = entry(0, "https://parent.example/"sv, 10, "main"sv);
    parent.document_state.nested_histories.append(nested_history("frame"sv, { entry(0, "https://child.example/"sv), entry(1, "https://child.example/next"sv) }));
    WebView::TraversableSessionHistory history { initial_history_entry() };
    EXPECT(history.initialize_for_testing({ move(parent), entry(2, "https://next.example/"sv) }, { 0, 1, 2 }, 1));
    EXPECT_EQ(history.step_at_delta_from(2, -1), 1);

    EXPECT(history.remove_nested_history(traversable, test_document_state_id(10), navigable_id("frame"sv)));
    EXPECT_EQ(history.current_step(), 1);
    EXPECT_EQ(history.step_at_delta(1), 2);
    EXPECT(!history.step_at_delta(-1).has_value());
    EXPECT(!history.step_at_delta_from(1, 1).has_value());
    EXPECT_EQ(history.step_at_delta_from(2, -1), 0);
}

TEST_CASE(used_steps_include_nested_history_steps)
{
    WebView::TraversableSessionHistory history { initial_history_entry() };

    auto update_result = history.initialize_for_testing({
                                                            entry(0, "https://a.example/"sv, {
                                                                                                 nested_history("frame-1"sv, {
                                                                                                                                 entry(1, "https://frame.example/a"sv),
                                                                                                                             }),
                                                                                             }),
                                                            entry(2, "https://b.example/"sv),
                                                        },
        { 0, 1, 2 }, 2);

    EXPECT_EQ(update_result, true);
    EXPECT_EQ(history.size(), 2uz);
    EXPECT_EQ(history.used_step_count(), 3uz);
    EXPECT(!history.has_only_top_level_used_steps());
    EXPECT(can_go_back(history));
    EXPECT(!can_go_forward(history));
    expect_entry(history, 0, 0, "https://a.example/"sv);
    expect_current_entry(history, 2, "https://b.example/"sv);

    auto* first_entry = history.entry_at(0);
    VERIFY(first_entry);
    expect_nested_history(history, *first_entry, 0, "frame-1"sv, 1);
    expect_nested_entry(history.nested_histories(*first_entry->document_state)[0], 0, 1, "https://frame.example/a"sv);

    EXPECT_EQ(history.step_at_delta(-1), 1);
    auto* target_top_level_entry = history.top_level_entry_for_step(1);
    VERIFY(target_top_level_entry);
    EXPECT_EQ(target_top_level_entry->url, parse_url("https://a.example/"sv));
    EXPECT_EQ(history.step_of(*target_top_level_entry), 0);

    auto traversal_target = history.traversal_target_for_step(1);
    VERIFY(traversal_target.has_value());
    EXPECT_EQ(traversal_target->target_step_index, 1uz);
    EXPECT(traversal_target->changes_top_level_entry);

    history.set_current_session_history_step(1);
    expect_current_entry(history, 0, "https://a.example/"sv);
    EXPECT(can_go_back(history));
    EXPECT(can_go_forward(history));
}

TEST_CASE(traversal_target_for_top_level_step)
{
    WebView::TraversableSessionHistory history { initial_history_entry() };
    auto update_result = history.initialize_for_testing({
                                                            entry(0, "https://a.example/"sv),
                                                            entry(1, "https://b.example/"sv),
                                                            entry(2, "https://c.example/"sv),
                                                        },
        { 0, 1, 2 }, 2);
    EXPECT_EQ(update_result, true);
    history.set_current_session_history_step(1);

    EXPECT_EQ(history.step_at_delta(1), 2);
    auto traversal_target = history.traversal_target_for_step(2);
    VERIFY(traversal_target.has_value());
    EXPECT_EQ(traversal_target->target_step_index, 2uz);
    VERIFY(history.top_level_entry_for_step(2));
    EXPECT_EQ(history.top_level_entry_for_step(2)->url, parse_url("https://c.example/"sv));
    EXPECT_EQ(history.step_of(*history.top_level_entry_for_step(2)), 2);
    EXPECT(traversal_target->changes_top_level_entry);
}

TEST_CASE(traversal_target_for_nested_step_in_current_top_level_entry)
{
    WebView::TraversableSessionHistory history { initial_history_entry() };

    auto update_result = history.initialize_for_testing({
                                                            entry(0, "https://a.example/"sv, {
                                                                                                 nested_history("frame-1"sv, {
                                                                                                                                 entry(0, "https://frame.example/a"sv),
                                                                                                                                 entry(1, "https://frame.example/b"sv),
                                                                                                                             }),
                                                                                             }),
                                                        },
        { 0, 1 }, 0);

    EXPECT_EQ(update_result, true);

    EXPECT_EQ(history.step_at_delta(1), 1);
    auto traversal_target = history.traversal_target_for_step(1);
    VERIFY(traversal_target.has_value());
    EXPECT_EQ(traversal_target->target_step_index, 1uz);
    VERIFY(history.top_level_entry_for_step(1));
    EXPECT_EQ(history.top_level_entry_for_step(1)->url, parse_url("https://a.example/"sv));
    EXPECT_EQ(history.step_of(*history.top_level_entry_for_step(1)), 0);
    EXPECT(!traversal_target->changes_top_level_entry);

    history.set_current_session_history_step(1);
}

TEST_CASE(traversal_target_for_nested_step_in_earlier_top_level_entry)
{
    WebView::TraversableSessionHistory history { initial_history_entry() };

    auto update_result = history.initialize_for_testing({
                                                            entry(0, "https://a.example/"sv, 7, "main"sv, {
                                                                                                              nested_history("frame-1"sv, {
                                                                                                                                              entry(0, "https://frame.example/a"sv),
                                                                                                                                              entry(1, "https://frame.example/b"sv),
                                                                                                                                          }),
                                                                                                          }),
                                                            entry(2, "https://a.example/same-document"sv, 7, "main"sv, {
                                                                                                                           nested_history("frame-1"sv, {
                                                                                                                                                           entry(0, "https://frame.example/a"sv),
                                                                                                                                                           entry(1, "https://frame.example/b"sv),
                                                                                                                                                       }),
                                                                                                                       }),
                                                        },
        { 0, 1, 2 }, 2);

    EXPECT_EQ(update_result, true);

    EXPECT_EQ(history.step_at_delta(-1), 1);
    auto traversal_target = history.traversal_target_for_step(1);
    VERIFY(traversal_target.has_value());
    EXPECT_EQ(traversal_target->target_step_index, 1uz);
    VERIFY(history.top_level_entry_for_step(1));
    EXPECT_EQ(history.top_level_entry_for_step(1)->url, parse_url("https://a.example/"sv));
    EXPECT_EQ(history.step_of(*history.top_level_entry_for_step(1)), 0);
    EXPECT(traversal_target->changes_top_level_entry);

    EXPECT(!history.traversal_target_for_step(42).has_value());
}

TEST_CASE(no_traversal_target_outside_used_steps)
{
    WebView::TraversableSessionHistory history { initial_history_entry() };
    auto update_result = history.initialize_for_testing(
        { entry(0, "https://a.example/"sv) }, { 0 }, 0);
    EXPECT_EQ(update_result, true);

    EXPECT(!history.step_at_delta(-1).has_value());
    EXPECT_EQ(history.step_at_delta(0), 0);
    EXPECT(!history.step_at_delta(1).has_value());
    EXPECT(!history.traversal_target_for_step(1).has_value());
}

TEST_CASE(clear_forward_session_history_rebuilds_traversal_state)
{
    WebView::TraversableSessionHistory history { initial_history_entry() };
    Vector<Web::HTML::SessionHistoryEntryDescriptor> child_entries {
        entry(0, "https://frame.example/a"sv),
        entry(1, "https://frame.example/b"sv),
        entry(2, "https://frame.example/c"sv),
    };
    auto first_entry = entry(0, "https://a.example/"sv);
    first_entry.document_state.nested_histories.append(nested_history("frame-1"sv, move(child_entries)));

    auto update_result = history.initialize_for_testing({ move(first_entry), entry(3, "https://b.example/"sv) }, { 0, 1, 2, 3 }, 1);
    EXPECT_EQ(update_result, true);

    history.clear_the_forward_session_history();

    EXPECT_EQ(history.size(), 1uz);
    EXPECT_EQ(history.used_step_count(), 2uz);
    EXPECT_EQ(history.current_step(), 1);
    EXPECT(can_go_back(history));
    EXPECT(!can_go_forward(history));
    EXPECT(!history.step_at_delta(1).has_value());
    expect_used_step(history, 0, 0);
    expect_used_step(history, 1, 1);

    auto* current_entry = &history.current_entry();
    expect_nested_history(history, *current_entry, 0, "frame-1"sv, 2);
    expect_nested_entry(history.nested_histories(*current_entry->document_state)[0], 0, 0, "https://frame.example/a"sv);
    expect_nested_entry(history.nested_histories(*current_entry->document_state)[0], 1, 1, "https://frame.example/b"sv);
}

TEST_CASE(cross_document_push_clears_forward_history_at_finalization)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    traversable.set_id({ 9, 1 });
    give_active_document(traversable);
    WebView::TraversableSessionHistory history { initial_history_entry() };

    auto update_result = history.initialize_for_testing({
                                                            entry(0, "https://a.example/"sv, {
                                                                                                 nested_history("frame-1"sv, {
                                                                                                                                 entry(0, "https://frame.example/a"sv),
                                                                                                                                 entry(1, "https://frame.example/b"sv),
                                                                                                                                 entry(2, "https://frame.example/c"sv),
                                                                                                                             }),
                                                                                             }),
                                                            entry(3, "https://c.example/"sv),
                                                        },
        { 0, 1, 2, 3 }, 1);
    EXPECT_EQ(update_result, true);

    auto target_step = finalize_cross_document_navigation_for_testing(
        history, traversable, pending_entry(entry(2, "https://b.example/"sv)), Web::HTML::HistoryHandlingBehavior::Push);
    EXPECT(target_step.has_value());
    EXPECT_EQ(*target_step, 2);
    EXPECT_EQ(history.current_step(), 1);
    history.set_current_session_history_step(2);

    EXPECT_EQ(history.size(), 2uz);
    EXPECT_EQ(history.used_step_count(), 3uz);
    EXPECT(can_go_back(history));
    EXPECT(!can_go_forward(history));
    expect_entry(history, 0, 0, "https://a.example/"sv);
    expect_current_entry(history, 2, "https://b.example/"sv);
    expect_used_step(history, 0, 0);
    expect_used_step(history, 1, 1);
    expect_used_step(history, 2, 2);

    auto* first_entry = history.entry_at(0);
    VERIFY(first_entry);
    expect_nested_history(history, *first_entry, 0, "frame-1"sv, 2);
    expect_nested_entry(history.nested_histories(*first_entry->document_state)[0], 0, 0, "https://frame.example/a"sv);
    expect_nested_entry(history.nested_histories(*first_entry->document_state)[0], 1, 1, "https://frame.example/b"sv);
}

TEST_CASE(history_log_entries_marks_current_entries_steps_and_reload_pending)
{
    WebView::TraversableSessionHistory history { initial_history_entry() };
    auto post_entry = entry_with_post_resource(1, "https://b.example/"sv);
    post_entry.document_state.id = test_document_state_id(1001);

    auto update_result = history.initialize_for_testing({
                                                            entry(0, "https://a.example/"sv),
                                                            move(post_entry),
                                                            entry_with_reload_pending(2, "https://c.example/"sv, 7, "main"sv, {
                                                                                                                                  nested_history("frame"sv, {
                                                                                                                                                                entry(3, "https://frame.example/"sv),
                                                                                                                                                            }),
                                                                                                                              }),
                                                        },
        { 0, 1, 2, 3 }, 1);
    EXPECT_EQ(update_result, true);

    EXPECT_EQ(history_log_entries(history), ByteString { "entries=[0:0:https://a.example/, *1:1:https://b.example/ "
                                                         "document_state={id=3:1001, resource=post}, 2:2:https://c.example/ "
                                                         "document_state={id=3:7, reload_pending=true, target_name=main} "
                                                         "nested={1:2=[3:https://frame.example/]}] "
                                                         "used_steps=[0:0, *1:1, 2:2, 3:3]"sv });

    auto* current_entry = &history.current_entry();
    auto serialized_entry = WebView::history_json_entry(history.entry_descriptor(*current_entry), true);
    EXPECT_EQ(serialized_entry.get_string("resource"sv), "post"sv);

    auto* reload_pending_entry = history.entry_at(2);
    VERIFY(reload_pending_entry);
    auto serialized_reload_pending_entry = WebView::history_json_entry(history.entry_descriptor(*reload_pending_entry), false);
    EXPECT_EQ(serialized_reload_pending_entry.get_bool("reloadPending"sv), true);
    EXPECT_EQ(serialized_reload_pending_entry.get_string("resource"sv), "none"sv);
}

TEST_CASE(history_log_entries_marks_nested_histories)
{
    WebView::TraversableSessionHistory history { initial_history_entry() };

    auto update_result = history.initialize_for_testing({
                                                            entry(0, "https://a.example/"sv),
                                                            entry(1, "https://b.example/"sv, 7, "main"sv, {
                                                                                                              nested_history("frame"sv, {
                                                                                                                                            entry(2, "https://frame.example/"sv),
                                                                                                                                        }),
                                                                                                          }),
                                                        },
        { 0, 1, 2 }, 2);
    EXPECT_EQ(update_result, true);

    EXPECT_EQ(history_log_entries(history), ByteString { "entries=[0:0:https://a.example/, *1:1:https://b.example/ "
                                                         "document_state={id=3:7, target_name=main} "
                                                         "nested={1:2=[2:https://frame.example/]}] "
                                                         "used_steps=[0:0, 1:1, *2:2]"sv });
}

TEST_CASE(cross_document_push_preserves_document_resource)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    traversable.set_id({ 9, 1 });
    give_active_document(traversable);
    WebView::TraversableSessionHistory history { initial_history_entry() };

    auto update_result = history.initialize_for_testing(
        { entry(0, "https://a.example/"sv) }, { 0 }, 0);
    EXPECT_EQ(update_result, true);

    auto target_step = finalize_cross_document_navigation_for_testing(
        history, traversable, pending_entry(entry_with_post_resource(1, "https://b.example/"sv)), Web::HTML::HistoryHandlingBehavior::Push);
    EXPECT(target_step.has_value());
    EXPECT_EQ(*target_step, 1);
    history.set_current_session_history_step(1);

    auto* current_entry = &history.current_entry();
    expect_entry_resource(history.entry_descriptor(*current_entry), "post"sv);
}

TEST_CASE(cross_document_replacement_preserves_forward_history)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    traversable.set_id({ 9, 1 });
    give_active_document(traversable);
    WebView::TraversableSessionHistory history { initial_history_entry() };

    auto entry_to_replace = entry(0, "https://a.example/"sv, 7, "main"sv, {
                                                                              nested_history("frame-1"sv, {
                                                                                                              entry(0, "https://frame.example/a"sv),
                                                                                                              entry(1, "https://frame.example/b"sv),
                                                                                                          }),
                                                                          });
    entry_to_replace.navigation_api_key = Utf16String::from_utf8("current"sv);
    auto update_result = history.initialize_for_testing(
        { move(entry_to_replace), entry(2, "https://c.example/"sv) },
        { 0, 1, 2 }, 0);
    EXPECT_EQ(update_result, true);
    traversable.set_active_session_history_entry(history.current_entry());

    auto target_step = finalize_cross_document_navigation_for_testing(
        history, traversable, pending_entry(entry_with_post_resource(0, "https://b.example/"sv)),
        Web::HTML::HistoryHandlingBehavior::Replace);
    EXPECT(target_step.has_value());
    EXPECT_EQ(*target_step, 0);

    EXPECT_EQ(history.size(), 2uz);
    EXPECT_EQ(history.used_step_count(), 2uz);
    EXPECT(!can_go_back(history));
    EXPECT(can_go_forward(history));
    expect_current_entry(history, 0, "https://b.example/"sv);
    expect_entry(history, 1, 2, "https://c.example/"sv);
    expect_used_step(history, 0, 0);
    expect_used_step(history, 1, 2);

    auto* current_entry = &history.current_entry();
    EXPECT(current_entry->document_state->id.namespace_id > 0);
    EXPECT(current_entry->document_state->id.local_id > 0);
    EXPECT(current_entry->document_state->navigable_target_name.is_empty());
    EXPECT(history.nested_histories(*current_entry->document_state).is_empty());
    expect_entry_resource(history.entry_descriptor(*current_entry), "post"sv);
}

TEST_CASE(cross_document_replacement_in_a_parent_keeps_a_current_step_in_a_child_history)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    traversable.set_id({ 9, 1 });
    give_active_document(traversable);
    WebView::TraversableSessionHistory history { initial_history_entry() };

    // The frame of the parent's document navigated, so the current step is in the frame's session history entries.
    auto parent_entry = entry(0, "https://a.example/"sv, 7, "main"sv, {
                                                                          nested_history("frame-1"sv, {
                                                                                                          entry(0, "https://frame.example/a"sv),
                                                                                                          entry(1, "https://frame.example/b"sv),
                                                                                                      }),
                                                                      });
    EXPECT(history.initialize_for_testing({ move(parent_entry) }, { 0, 1 }, 1));
    traversable.set_active_session_history_entry(history.current_entry());

    // Replacing the parent's entry takes the frame's entries, and the current step, out of the used steps. The step
    // stays until applying the push/replace history step resolves it to the used step at or before it.
    auto target_step = finalize_cross_document_navigation_for_testing(
        history, traversable, pending_entry(entry(0, "https://b.example/"sv)),
        Web::HTML::HistoryHandlingBehavior::Replace);
    EXPECT_EQ(target_step, 1);
    EXPECT_EQ(history.get_the_used_step(*target_step), 0);

    EXPECT_EQ(history.size(), 1uz);
    EXPECT_EQ(history.used_step_count(), 1uz);
    EXPECT_EQ(history.current_step(), 1);
    EXPECT_EQ(history.current_used_step_index(), 0uz);
    EXPECT(!can_go_back(history));
    EXPECT(!can_go_forward(history));
    expect_current_entry(history, 0, "https://b.example/"sv);
}

TEST_CASE(nested_cross_document_push_updates_copied_session_histories)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    traversable.set_id({ 9, 1 });
    give_active_document(traversable);
    auto& child = traversable.append_child(make<WebView::CanonicalNavigable>(navigable_id("frame"sv)));
    WebView::TraversableSessionHistory history { initial_history_entry() };

    auto child_entry = entry(0, "https://frame.example/first"sv, 20, ""sv);
    child_entry.navigation_api_key = Utf16String::from_utf8("child-current"sv);
    auto first_parent_entry = entry(0, "https://parent.example/first"sv, 10, "main"sv, {
                                                                                           nested_history("frame"sv, { move(child_entry) }),
                                                                                       });
    auto second_parent_entry = first_parent_entry;
    second_parent_entry.step = 1;
    second_parent_entry.url = parse_url("https://parent.example/pushed"sv);
    auto update_result = history.initialize_for_testing({ move(first_parent_entry), move(second_parent_entry) }, { 0, 1 }, 1);
    EXPECT_EQ(update_result, true);
    child.set_active_session_history_entry(history.get_the_target_history_entry(child, 1));

    auto committed_entry = entry(0, "https://frame.example/second"sv, 21, ""sv);
    committed_entry.navigation_api_key = Utf16String::from_utf8("child-new"sv);
    auto target_step = finalize_cross_document_navigation_for_testing(history, child, pending_entry(move(committed_entry)), Web::HTML::HistoryHandlingBehavior::Push);
    VERIFY(target_step.has_value());
    EXPECT_EQ(*target_step, 2);

    EXPECT_EQ(history.size(), 2uz);
    for (size_t i = 0; i < history.size(); ++i) {
        auto const& parent_entry = *history.entry_at(i);
        expect_nested_history(history, parent_entry, 0, "frame"sv, 2);
        auto nested_history = history.nested_histories(*parent_entry.document_state).first();
        expect_nested_entry(nested_history, 0, 0, "https://frame.example/first"sv);
        expect_nested_entry(nested_history, 1, 2, "https://frame.example/second"sv);
    }
}

TEST_CASE(nested_cross_document_replacement_updates_copied_session_histories)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    traversable.set_id({ 9, 1 });
    give_active_document(traversable);
    auto& child = traversable.append_child(make<WebView::CanonicalNavigable>(navigable_id("frame"sv)));
    WebView::TraversableSessionHistory history { initial_history_entry() };

    auto child_entry = entry(0, "https://frame.example/first"sv, 20, ""sv);
    child_entry.navigation_api_key = Utf16String::from_utf8("child-current"sv);
    auto first_parent_entry = entry(0, "https://parent.example/first"sv, 10, "main"sv, {
                                                                                           nested_history("frame"sv, { move(child_entry) }),
                                                                                       });
    auto second_parent_entry = first_parent_entry;
    second_parent_entry.step = 1;
    second_parent_entry.url = parse_url("https://parent.example/pushed"sv);
    auto update_result = history.initialize_for_testing({ move(first_parent_entry), move(second_parent_entry) }, { 0, 1 }, 1);
    EXPECT_EQ(update_result, true);
    child.set_active_session_history_entry(history.get_the_target_history_entry(child, 1));

    auto committed_entry = entry(0, "https://frame.example/replaced"sv, 21, ""sv);
    committed_entry.navigation_api_key = Utf16String::from_utf8("child-new"sv);
    auto target_step = finalize_cross_document_navigation_for_testing(
        history, child, pending_entry(move(committed_entry)), Web::HTML::HistoryHandlingBehavior::Replace);
    VERIFY(target_step.has_value());
    EXPECT_EQ(*target_step, 1);

    EXPECT_EQ(history.size(), 2uz);
    for (size_t i = 0; i < history.size(); ++i) {
        auto const& parent_entry = *history.entry_at(i);
        expect_nested_history(history, parent_entry, 0, "frame"sv, 1);
        auto nested_history = history.nested_histories(*parent_entry.document_state).first();
        expect_nested_entry(nested_history, 0, 0, "https://frame.example/replaced"sv);
        EXPECT_EQ(nested_history.entries.first().entry->navigation_api_key, Utf16String::from_utf8("child-new"sv));
    }
}

TEST_CASE(nested_finalization_rejects_a_changed_initial_entry_identity)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    traversable.set_id({ 9, 1 });
    give_active_document(traversable);
    auto& child = traversable.append_child(make<WebView::CanonicalNavigable>(navigable_id("frame"sv)));
    WebView::TraversableSessionHistory history { initial_history_entry() };
    auto initial_entry = entry(0, "about:blank"sv);
    initial_entry.navigation_api_key = Utf16String::from_utf8("canonical-initial"sv);
    auto live_initial_entry = initial_entry;
    live_initial_entry.navigation_api_key = Utf16String::from_utf8("live-initial"sv);
    live_initial_entry.navigation_api_id = Utf16String::from_utf8("live-initial"sv);
    child.set_active_session_history_entry(canonical_entry(live_initial_entry));
    auto update_result = history.initialize_for_testing({ entry(0, "https://top.example/"sv, {
                                                                                                 nested_history("frame"sv, { move(initial_entry) }),
                                                                                             }) },
        { 0 }, 0);
    EXPECT_EQ(update_result, true);

    auto committed_entry = entry(0, "https://frame.example/"sv, 2, ""sv);
    committed_entry.navigation_api_key = Utf16String::from_utf8("live-initial"sv);
    auto target_step = finalize_cross_document_navigation_for_testing(history, child, pending_entry(move(committed_entry)), Web::HTML::HistoryHandlingBehavior::Replace);
    EXPECT(!target_step.has_value());

    auto nested_history = history.nested_histories(*history.entry_at(0)->document_state).first();
    auto const& nested_entries = nested_history.entries;
    EXPECT_EQ(nested_entries.size(), 1uz);
    expect_nested_entry(nested_history, 0, 0, "about:blank"sv);
    EXPECT_EQ(nested_entries.first().entry->navigation_api_key, Utf16String::from_utf8("canonical-initial"sv));
}

TEST_CASE(nested_finalization_rejects_wrong_active_entry_for_populated_history)
{
    WebView::CanonicalTraversable traversable { {}, initial_history_entry() };
    traversable.set_id({ 9, 1 });
    give_active_document(traversable);
    auto& child = traversable.append_child(make<WebView::CanonicalNavigable>(navigable_id("frame"sv)));
    WebView::TraversableSessionHistory history { initial_history_entry() };
    auto populated_entry = entry(0, "https://frame.example/first"sv, 2, ""sv);
    populated_entry.navigation_api_key = Utf16String::from_utf8("canonical"sv);
    auto update_result = history.initialize_for_testing({ entry(0, "https://top.example/"sv, {
                                                                                                 nested_history("frame"sv, { move(populated_entry) }),
                                                                                             }) },
        { 0 }, 0);
    EXPECT_EQ(update_result, true);

    auto committed_entry = entry(0, "https://frame.example/second"sv, 3, ""sv);
    committed_entry.navigation_api_key = Utf16String::from_utf8("stale"sv);
    child.set_active_session_history_entry(canonical_entry(committed_entry));
    EXPECT(!finalize_cross_document_navigation_for_testing(history, child, pending_entry(move(committed_entry)), Web::HTML::HistoryHandlingBehavior::Replace).has_value());

    auto nested_history = history.nested_histories(*history.entry_at(0)->document_state).first();
    EXPECT_EQ(nested_history.entries.size(), 1uz);
    expect_nested_entry(nested_history, 0, 0, "https://frame.example/first"sv);
}

static constexpr auto restore_error_structurally_invalid = "Session history snapshot is structurally invalid"sv;
static constexpr auto restore_error_step_not_reachable = "Session history snapshot has a used step that is not reachable"sv;
static constexpr auto restore_error_no_document_state = "Session history snapshot's current entry has no document state"sv;

TEST_CASE(restore_from_ui_snapshot_installs_a_valid_snapshot)
{
    WebView::TraversableSessionHistory history { initial_history_entry() };

    auto result = history.restore_from_ui_snapshot({
                                                       entry(0, "https://a.example/"sv, 1, "main"sv),
                                                       entry(1, "https://b.example/"sv, 2, "main"sv),
                                                   },
        { 0, 1 }, 1, allocate_test_ui_process_document_state_id);

    EXPECT(!result.is_error());
    EXPECT_EQ(history.size(), 2uz);
    EXPECT(can_go_back(history));
    EXPECT(!can_go_forward(history));
    expect_entry(history, 0, 0, "https://a.example/"sv);
    expect_current_entry(history, 1, "https://b.example/"sv);
    EXPECT_EQ(history.entry_at(0)->document_state->id.namespace_id, 4u);
    EXPECT(history.entry_at(0)->document_state->id != test_document_state_id(1));
    EXPECT_EQ(history.entry_at(1)->document_state->id.namespace_id, 4u);
    EXPECT(history.entry_at(1)->document_state->id != test_document_state_id(2));
}

TEST_CASE(restore_from_ui_snapshot_installs_a_valid_nested_snapshot)
{
    WebView::TraversableSessionHistory history { initial_history_entry() };

    // Nested step 1 lives under the step-0 entry, which is the correct top-level entry for step 1.
    Vector<Web::HTML::SessionHistoryEntryDescriptor> entries;
    entries.append(entry_with_reload_pending(0, "https://a.example/"sv, 1, "main"sv,
        { nested_history("frame"sv, { entry(1, "https://nested.example/"sv) }) }));
    entries.append(entry(2, "https://b.example/"sv, 2, "main"sv));

    auto result = history.restore_from_ui_snapshot(move(entries), { 0, 1, 2 }, 2, allocate_test_ui_process_document_state_id);

    EXPECT(!result.is_error());
    EXPECT_EQ(history.size(), 2uz);
    expect_current_entry(history, 2, "https://b.example/"sv);
    auto restored_nested_history = history.nested_histories(*history.entry_at(0)->document_state)[0];
    EXPECT_EQ(restored_nested_history.id.namespace_id, 4u);
    EXPECT(restored_nested_history.id != navigable_id("frame"sv));
}

TEST_CASE(restore_from_ui_snapshot_preserves_shared_document_state_identity)
{
    WebView::TraversableSessionHistory history { initial_history_entry() };
    auto original_id = test_document_state_id(1);

    auto result = history.restore_from_ui_snapshot({
                                                       entry(0, "https://a.example/"sv, 1, "main"sv),
                                                       entry(1, "https://a.example/next"sv, 1, "main"sv),
                                                   },
        { 0, 1 }, 1, allocate_test_ui_process_document_state_id);

    EXPECT(!result.is_error());
    auto first_id = history.entry_at(0)->document_state->id;
    auto second_id = history.entry_at(1)->document_state->id;
    EXPECT_EQ(first_id.namespace_id, 4u);
    EXPECT(first_id != original_id);
    EXPECT_EQ(first_id, second_id);
}

TEST_CASE(entry_descriptors_leave_out_nested_histories)
{
    WebView::TraversableSessionHistory history { initial_history_entry() };
    auto frame = nested_history("frame"sv, { entry(1, "https://frame.example/"sv) });
    EXPECT(history.initialize_for_testing({
                                              entry(0, "https://a.example/"sv, 1, "main"sv, { frame }),
                                              entry(2, "https://a.example/#pushed"sv, 1, "main"sv, { frame }),
                                          },
        { 0, 1, 2 }, 2));

    expect_nested_history(history, *history.entry_at(0), 0, "frame"sv, 1);
    EXPECT_EQ(history.entries().size(), 2uz);
    for (auto const& entry : history.entries())
        EXPECT(entry.document_state.nested_histories.is_empty());
}

TEST_CASE(copied_history_shares_nested_histories_as_the_original_does)
{
    WebView::TraversableSessionHistory history { initial_history_entry() };
    auto inner_frame = nested_history("child"sv, { entry(0, "https://inner.example/"sv, 3, ""sv), entry(3, "https://inner.example/#pushed"sv, 3, ""sv) });
    auto frame = nested_history("frame"sv, { entry(0, "https://frame.example/"sv, 2, ""sv, { inner_frame }), entry(2, "https://frame.example/#pushed"sv, 2, ""sv, { inner_frame }) });
    EXPECT(history.initialize_for_testing({
                                              entry(0, "https://a.example/"sv, 1, "main"sv, { frame }),
                                              entry(1, "https://a.example/#pushed"sv, 1, "main"sv, { frame }),
                                          },
        { 0, 1, 2, 3 }, 2));

    history.entry_at(0)->document_state->held_local_file_content = true;
    history.entry_at(0)->document_state->held_extension_uuid = "extension"_string;
    auto initiator_origin = parse_url("https://a.example/"sv).origin();
    history.entry_at(0)->document_state->initiator = WebView::DocumentCreator { initiator_origin, WebView::IsolationKey { initiator_origin } };

    auto copy = history.copy_with_fresh_ids(allocate_test_ui_process_document_state_id);
    EXPECT_EQ(copy.used_steps(), history.used_steps());
    EXPECT_EQ(copy.current_step(), 2);

    VERIFY(copy.size() == 2);
    auto const& document_state = *copy.entry_at(0)->document_state;
    EXPECT_EQ(copy.entry_at(1)->document_state.ptr(), &document_state);
    EXPECT_EQ(copy.entry_at(1)->url, parse_url("https://a.example/#pushed"sv));
    EXPECT_NE(&document_state, history.entry_at(0)->document_state.ptr());
    EXPECT_EQ(document_state.id.namespace_id, 4u);
    EXPECT(document_state.held_local_file_content);
    EXPECT_EQ(document_state.held_extension_uuid, "extension"_string);
    auto const& initiator = document_state.initiator;
    VERIFY(initiator.has_value());
    EXPECT(initiator->origin.is_same_origin(initiator_origin));
    EXPECT(initiator->isolation_key == WebView::IsolationKey { initiator_origin });
    EXPECT_EQ(copy.document_states_holding_local_file_content().size(), 1uz);

    auto copied_frames = copy.nested_histories(document_state);
    VERIFY(copied_frames.size() == 1);
    auto const& copied_frame = copied_frames[0];
    EXPECT(copied_frame.id != navigable_id("frame"sv));
    expect_nested_entry(copied_frame, 0, 0, "https://frame.example/"sv);
    expect_nested_entry(copied_frame, 1, 2, "https://frame.example/#pushed"sv);
    EXPECT_EQ(copied_frame.entries[0].entry->document_state.ptr(), copied_frame.entries[1].entry->document_state.ptr());

    auto copied_inner_frames = copy.nested_histories(*copied_frame.entries[0].entry->document_state);
    VERIFY(copied_inner_frames.size() == 1);
    auto const& copied_inner_frame = copied_inner_frames[0];
    expect_nested_entry(copied_inner_frame, 1, 3, "https://inner.example/#pushed"sv);
    EXPECT_EQ(copied_inner_frame.entries[0].entry->document_state.ptr(), copied_inner_frame.entries[1].entry->document_state.ptr());
}

// The browser reads the local file an entry names for a history step only when it populated local file content for the
// entry's document state, so a restored document state keeps that under its new identity.
TEST_CASE(restore_from_ui_snapshot_keeps_which_document_states_held_local_file_content)
{
    WebView::TraversableSessionHistory history { initial_history_entry() };

    auto result = history.restore_from_ui_snapshot({
                                                       entry(0, "file:///tmp/a.html"sv, 1, "main"sv),
                                                       entry(1, "https://a.example/"sv, 2, "main"sv),
                                                   },
        { 0, 1 }, 1, allocate_test_ui_process_document_state_id, { test_document_state_id(1), test_document_state_id(7) });

    EXPECT(!result.is_error());
    auto const& file_document_state = *history.entry_at(0)->document_state;
    EXPECT(file_document_state.held_local_file_content);
    EXPECT(!history.entry_at(1)->document_state->held_local_file_content);
    EXPECT(history.document_states_holding_local_file_content() == Vector<Web::HTML::CrossProcessId> { file_document_state.id });
}

TEST_CASE(restore_from_ui_snapshot_rejects_structurally_invalid_snapshots)
{
    auto restore = [](Vector<Web::HTML::SessionHistoryEntryDescriptor> entries, Vector<i32> used_steps, size_t current_used_step_index) {
        WebView::TraversableSessionHistory history { initial_history_entry() };
        auto result = history.restore_from_ui_snapshot(move(entries), move(used_steps), current_used_step_index, allocate_test_ui_process_document_state_id);
        EXPECT(result.is_error());
        EXPECT_EQ(result.error().string_literal(), restore_error_structurally_invalid);
        EXPECT_EQ(history.size(), 1uz);
    };

    restore({}, { 0 }, 0);
    restore({ entry(0, "https://a.example/"sv, 1, "main"sv) }, {}, 0);
    restore({ entry(0, "https://a.example/"sv, 1, "main"sv) }, { 0 }, 5);
    restore({ entry(0, "https://a.example/"sv, 1, "main"sv), entry(1, "https://b.example/"sv, 2, "main"sv) }, { 0, 5 }, 1);
}

TEST_CASE(restore_from_ui_snapshot_rejects_excessive_nesting_before_restoration)
{
    auto nested_entry = entry(0, "https://nested.example/"sv, 1, "frame"sv);
    for (size_t depth = 0; depth <= WebView::MAX_NESTED_HISTORY_DEPTH; ++depth) {
        Web::HTML::SessionHistoryNestedHistoryDescriptor nested_history {
            .id = { 1, depth + 1 },
            .entries = { move(nested_entry) },
        };
        nested_entry = entry_with_reload_pending(0, "https://nested.example/"sv, depth + 2, "frame"sv, { move(nested_history) });
    }

    WebView::TraversableSessionHistory history { initial_history_entry() };
    auto result = history.restore_from_ui_snapshot({ move(nested_entry) }, { 0 }, 0, allocate_test_ui_process_document_state_id);
    EXPECT(result.is_error());
    EXPECT_EQ(result.error().string_literal(), restore_error_structurally_invalid);
    EXPECT_EQ(history.size(), 1uz);
}

TEST_CASE(restore_from_ui_snapshot_rejects_current_entry_without_document_state)
{
    WebView::TraversableSessionHistory history { initial_history_entry() };

    auto result = history.restore_from_ui_snapshot({
                                                       entry(0, "https://a.example/"sv, 1, "main"sv),
                                                       entry(1, "https://b.example/"sv),
                                                   },
        { 0, 1 }, 1, allocate_test_ui_process_document_state_id);

    EXPECT(result.is_error());
    EXPECT_EQ(result.error().string_literal(), restore_error_no_document_state);
    EXPECT_EQ(history.size(), 1uz);
}

TEST_CASE(restore_from_ui_snapshot_rejects_used_step_without_top_level_entry)
{
    WebView::TraversableSessionHistory history { initial_history_entry() };

    // The only top-level entry is at step 5, but used step 1 (a nested step) has no top-level entry,
    // so a later back traversal to step 1 would crash. The step set is internally consistent.
    Vector<Web::HTML::SessionHistoryEntryDescriptor> entries;
    entries.append(entry_with_reload_pending(5, "https://a.example/"sv, 1, "main"sv,
        { nested_history("frame"sv, { entry(1, "https://nested.example/"sv) }) }));

    auto result = history.restore_from_ui_snapshot(move(entries), { 1, 5 }, 1, allocate_test_ui_process_document_state_id);

    EXPECT(result.is_error());
    EXPECT_EQ(result.error().string_literal(), restore_error_step_not_reachable);
    EXPECT_EQ(history.size(), 1uz);
}

TEST_CASE(restore_from_ui_snapshot_rejects_used_step_under_shadowed_top_level_entry)
{
    WebView::TraversableSessionHistory history { initial_history_entry() };

    // Nested step 4 lives under the step-0 entry, but the step-2 top-level entry shadows it, so
    // top_level_entry_for_step(4) resolves to page 2, which does not contain step 4.
    Vector<Web::HTML::SessionHistoryEntryDescriptor> entries;
    entries.append(entry_with_reload_pending(0, "https://a.example/"sv, 1, "main"sv,
        { nested_history("frame"sv, { entry(4, "https://nested.example/"sv) }) }));
    entries.append(entry(2, "https://b.example/"sv, 2, "main"sv));

    auto result = history.restore_from_ui_snapshot(move(entries), { 0, 2, 4 }, 1, allocate_test_ui_process_document_state_id);

    EXPECT(result.is_error());
    EXPECT_EQ(result.error().string_literal(), restore_error_step_not_reachable);
    EXPECT_EQ(history.size(), 1uz);
}

TEST_CASE(restore_from_ui_snapshot_rejects_step_under_inactive_nested_sibling)
{
    WebView::TraversableSessionHistory history { initial_history_entry() };

    // The child history's active entry for step 4 is the sibling at step 2, but the step-4 grandchild
    // lives under the inactive child at step 0, so step 4 is unreachable on the active path.
    auto child_entry_0 = entry_with_reload_pending(0, "https://child0.example/"sv, 2, "frame"sv,
        { nested_history("grandchild"sv, { entry(4, "https://grandchild.example/"sv) }) });
    auto child_entry_2 = entry(2, "https://child2.example/"sv, 3, "frame"sv);

    Vector<Web::HTML::SessionHistoryEntryDescriptor> entries;
    entries.append(entry_with_reload_pending(0, "https://a.example/"sv, 1, "main"sv,
        { nested_history("child"sv, { move(child_entry_0), move(child_entry_2) }) }));

    auto result = history.restore_from_ui_snapshot(move(entries), { 0, 2, 4 }, 1, allocate_test_ui_process_document_state_id);

    EXPECT(result.is_error());
    EXPECT_EQ(result.error().string_literal(), restore_error_step_not_reachable);
    EXPECT_EQ(history.size(), 1uz);
}

TEST_CASE(restore_from_ui_snapshot_leaves_history_untouched_on_failure)
{
    WebView::TraversableSessionHistory history { initial_history_entry() };
    MUST(history.restore_from_ui_snapshot({ entry(0, "https://a.example/"sv, 1, "main"sv) }, { 0 }, 0, allocate_test_ui_process_document_state_id));
    EXPECT_EQ(history.size(), 1uz);

    auto result = history.restore_from_ui_snapshot({}, { 0 }, 0, allocate_test_ui_process_document_state_id);
    EXPECT(result.is_error());
    EXPECT_EQ(result.error().string_literal(), restore_error_structurally_invalid);
    EXPECT_EQ(history.size(), 1uz);
    expect_current_entry(history, 0, "https://a.example/"sv);
}

// The tests below pin the answers of a history in which several frames have entries. They're a baseline: they describe
// what the history answers today, and not each of these answers is one to keep. They set a history up as descriptors, or
// with the operations that the traversable runs on it, and then look at it through its accessors only, so that they don't
// depend on how it stores its entries.

namespace {

// A traversable with child navigables, and a history for them that no process applies.
class FrameHistories {
public:
    FrameHistories()
    {
        top.set_id({ 9, 1 });
        give_active_document(top);
    }

    // The document holding the frame is the one with that document state.
    WebView::CanonicalNavigable& add_frame(WebView::CanonicalNavigable& parent, StringView id, u64 parent_document_state)
    {
        auto& frame = parent.append_child(make<WebView::CanonicalNavigable>(navigable_id(id)));
        m_frames.append({ frame, test_document_state_id(parent_document_state) });
        return frame;
    }

    void initialize(Vector<Web::HTML::SessionHistoryEntryDescriptor> entries, Vector<i32> used_steps, size_t current_used_step_index)
    {
        EXPECT(history.initialize_for_testing(move(entries), move(used_steps), current_used_step_index));
    }

    // Appends the entry, and makes its step the current one, as applying the push history step does.
    WebView::CanonicalSessionHistoryEntry* push(WebView::CanonicalNavigable& navigable, Web::HTML::SessionHistoryEntryDescriptor const& descriptor)
    {
        // An entry for a document that the history has shares that document's state.
        auto entry = canonical_entry(descriptor);
        if (auto entries = history.get_session_history_entries(navigable); entries.has_value()) {
            for (auto const& existing_entry : *entries) {
                if (existing_entry->document_state->id == descriptor.document_state.id)
                    entry = entry->copy_with_document_state(existing_entry->document_state);
            }
        }
        auto step = history.push_session_history_entry(navigable, entry);
        EXPECT_EQ(history.get_the_target_history_entry(navigable, step), entry.ptr());
        history.set_current_session_history_step(step);
        return entry.ptr();
    }

    void go_to_step(i32 step) { history.set_current_session_history_step(step); }

    ByteString name_at(WebView::CanonicalNavigable const& navigable, i32 step) const
    {
        auto const* entry = history.get_the_target_history_entry(navigable, step);
        return entry ? name_of(entry->url) : ByteString { "null"sv };
    }

    static ByteString name_of(URL::URL const& url)
    {
        ByteString path = url.serialize_path();
        return path.substring(1);
    }

    // What each used step displays, as "step:top frame frame", with "*" at the current one. A frame is in the order it was
    // added, and is "-" at a step where another document is in the place of the one holding it.
    ByteString visits() const
    {
        StringBuilder builder;
        auto steps = history.used_steps();
        for (size_t i = 0; i < steps.size(); ++i) {
            if (i > 0)
                builder.append(" | "sv);
            if (i == history.current_used_step_index())
                builder.append('*');
            builder.appendff("{}:{}", steps[i], visit(steps[i]));
        }
        return builder.to_byte_string();
    }

    ByteString visit(i32 step) const
    {
        StringBuilder builder;
        builder.append(name_at(top, step));
        for (auto const& frame : m_frames)
            builder.appendff(" {}", is_displayed_at(frame.navigable, step) ? name_at(frame.navigable, step) : ByteString { "-"sv });
        return builder.to_byte_string();
    }

    // Has each navigable that the step has an entry for display that entry.
    void display_step(i32 step)
    {
        display(top, *history.get_the_target_history_entry(top, step));
        for (auto const& frame : m_frames) {
            if (is_displayed_at(frame.navigable, step))
                display(frame.navigable, *history.get_the_target_history_entry(frame.navigable, step));
        }
    }

    void display(WebView::CanonicalNavigable& navigable, WebView::CanonicalSessionHistoryEntry& entry)
    {
        if (!entry.document_state->document)
            entry.document_state->document = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).document;
        navigable.set_current_session_history_entry(entry);
        navigable.set_active_session_history_entry(entry);
    }

    ByteString will_change_or_reload(i32 step)
    {
        Vector<Web::HTML::CrossProcessId> ids;
        for (auto const& navigable : history.get_all_navigables_whose_current_session_history_entry_will_change_or_reload(top, step))
            ids.append(navigable.id());
        return names_of(ids);
    }

    ByteString might_cross_documents(i32 step) const
    {
        return names_of(history.get_all_navigables_that_might_experience_a_cross_document_traversal(top, step));
    }

    ByteString only_need_length_and_index(i32 step) const
    {
        return names_of(history.get_all_navigables_that_only_need_history_object_length_index_update(top, step));
    }

    ByteString navigation_api_entries(WebView::CanonicalNavigable const& navigable, i32 step) const
    {
        auto entries = history.get_session_history_entries_for_the_navigation_api(navigable, step);
        if (!entries.has_value())
            return "none"sv;
        StringBuilder builder;
        for (auto const& entry : *entries)
            builder.appendff("{}{}:{}:{}", builder.is_empty() ? ""sv : " "sv, name_of(entry.url), entry.navigation_api_key, entry.navigation_api_id);
        return builder.to_byte_string();
    }

    WebView::CanonicalTraversable top { {}, initial_history_entry() };
    WebView::TraversableSessionHistory history { initial_history_entry() };

private:
    struct Frame {
        WebView::CanonicalNavigable& navigable;
        Web::HTML::CrossProcessId parent_document_state_id;
    };

    bool is_displayed_at(WebView::CanonicalNavigable const& navigable, i32 step) const
    {
        if (&navigable == &top)
            return true;
        auto frame = m_frames.find_if([&](auto const& frame) { return &frame.navigable == &navigable; });
        VERIFY(frame != m_frames.end());
        if (!is_displayed_at(*navigable.parent(), step))
            return false;
        auto const* parent_entry = history.get_the_target_history_entry(*navigable.parent(), step);
        return parent_entry && parent_entry->document_state->id == frame->parent_document_state_id;
    }

    ByteString names_of(Vector<Web::HTML::CrossProcessId> const& ids) const
    {
        StringBuilder builder;
        for (auto const& id : ids) {
            if (!builder.is_empty())
                builder.append(' ');
            if (id == top.id())
                builder.append("top"sv);
            else if (id == navigable_id("frame"sv))
                builder.append("frame"sv);
            else if (id == navigable_id("frame-1"sv))
                builder.append("frame-1"sv);
            else if (id == navigable_id("child"sv))
                builder.append("child"sv);
            else
                VERIFY_NOT_REACHED();
        }
        return builder.to_byte_string();
    }

    Vector<Frame> m_frames;
};

}

// An entry whose URL, navigation API key and navigation API ID come from its name.
static Web::HTML::SessionHistoryEntryDescriptor named_entry(i32 step, StringView name, u64 document_state_id, Vector<Web::HTML::SessionHistoryNestedHistoryDescriptor> nested_histories = {}, StringView origin = "https://history.example"sv)
{
    auto entry = create_test_entry(step, parse_url(ByteString::formatted("{}/{}", origin, name)));
    entry.document_state.id = test_document_state_id(document_state_id);
    entry.document_state.ever_populated = true;
    entry.document_state.origin = entry.url.origin();
    entry.document_state.nested_histories = move(nested_histories);
    entry.navigation_api_key = Utf16String::formatted("key-{}", name);
    entry.navigation_api_id = Utf16String::formatted("id-{}", name);
    return entry;
}

static constexpr u64 document_a = 101;
static constexpr u64 document_c = 103;
static constexpr u64 document_f = 111;
static constexpr u64 document_g = 121;
static constexpr u64 document_h = 131;

// Document A holds a frame. The frame and A navigate in turns, and then C replaces A.
static void set_up_interleaved_history(FrameHistories& histories, WebView::CanonicalNavigable& frame)
{
    histories.initialize({ named_entry(0, "a1"sv, document_a, { nested_history("frame"sv, { named_entry(0, "f1"sv, document_f) }) }) }, { 0 }, 0);
    histories.push(frame, named_entry(0, "f2"sv, document_f + 1));
    histories.push(histories.top, named_entry(0, "a2"sv, document_a));
    histories.push(frame, named_entry(0, "f3"sv, document_f + 1));
    histories.push(histories.top, named_entry(0, "c"sv, document_c));
}

TEST_CASE(frame_history_interleaved_with_top_level_entries)
{
    FrameHistories histories;
    auto& frame = histories.add_frame(histories.top, "frame"sv, document_a);
    set_up_interleaved_history(histories, frame);
    auto& history = histories.history;

    EXPECT_EQ(histories.visits(), "0:a1 f1 | 1:a1 f2 | 2:a2 f2 | 3:a2 f3 | *4:c -"sv);
    EXPECT_EQ(history.size(), 3uz);
    EXPECT_EQ(history.used_step_count(), 5uz);
    EXPECT(!history.has_only_top_level_used_steps());

    // One entry stands for the frame at each step that doesn't change it.
    EXPECT_EQ(history.get_the_target_history_entry(frame, 1), history.get_the_target_history_entry(frame, 2));
    EXPECT_NE(history.get_the_target_history_entry(frame, 2), history.get_the_target_history_entry(frame, 3));
    EXPECT_EQ(history.top_level_entry_for_step(0), history.top_level_entry_for_step(1));
    EXPECT_EQ(history.top_level_entry_for_step(2)->document_state.ptr(), history.top_level_entry_for_step(0)->document_state.ptr());

    struct Expected {
        i32 step;
        size_t top_level_entry_index;
        Optional<i32> back;
        Optional<i32> forward;
    };
    for (auto const& expected : { Expected { 0, 0, {}, 1 }, Expected { 1, 0, 0, 2 }, Expected { 2, 1, 1, 3 }, Expected { 3, 1, 2, 4 }, Expected { 4, 2, 3, {} } }) {
        histories.go_to_step(expected.step);
        EXPECT_EQ(history.current_step(), expected.step);
        EXPECT_EQ(history.current_used_step_index(), static_cast<size_t>(expected.step));
        EXPECT_EQ(history.current_top_level_entry_index(), expected.top_level_entry_index);
        EXPECT_EQ(&history.current_entry(), history.entry_at(expected.top_level_entry_index));
        EXPECT_EQ(history.top_level_entry_for_step(expected.step), history.entry_at(expected.top_level_entry_index));
        EXPECT_EQ(history.step_at_delta(-1), expected.back);
        EXPECT_EQ(history.step_at_delta(0), expected.step);
        EXPECT_EQ(history.step_at_delta(1), expected.forward);
        EXPECT_EQ(history.step_at_delta_from(expected.step, -1), expected.back);
        EXPECT_EQ(history.step_at_delta_from(expected.step, 1), expected.forward);
        EXPECT_EQ(history.get_the_used_step(expected.step), expected.step);

        auto length_and_index = history.get_the_history_object_length_and_index(expected.step);
        EXPECT_EQ(length_and_index.script_history_length, 5uz);
        EXPECT_EQ(length_and_index.script_history_index, static_cast<size_t>(expected.step));
    }
    EXPECT_EQ(history.step_at_delta(-4), 0);
    EXPECT(!history.step_at_delta(-5).has_value());
    EXPECT(!history.step_at_delta(NumericLimits<int>::min()).has_value());
    EXPECT(!history.step_at_delta(NumericLimits<int>::max()).has_value());
    EXPECT_EQ(history.entry_at(3), nullptr);
}

TEST_CASE(traversal_targets_of_an_interleaved_history)
{
    FrameHistories histories;
    auto& frame = histories.add_frame(histories.top, "frame"sv, document_a);
    set_up_interleaved_history(histories, frame);

    // Whether a target changes the top-level entry is about the entry, even if both entries are of one document.
    histories.go_to_step(1);
    for (i32 step = 0; step < 5; ++step) {
        auto target = histories.history.traversal_target_for_step(step);
        VERIFY(target.has_value());
        EXPECT_EQ(target->target_step_index, static_cast<size_t>(step));
        EXPECT_EQ(target->changes_top_level_entry, step >= 2);
    }
    EXPECT(!histories.history.traversal_target_for_step(5).has_value());
}

TEST_CASE(histories_of_sibling_frames_interleaved)
{
    FrameHistories histories;
    auto& first = histories.add_frame(histories.top, "frame"sv, document_a);
    auto& second = histories.add_frame(histories.top, "frame-1"sv, document_a);
    histories.initialize({ named_entry(0, "a"sv, document_a, {
                                                                 nested_history("frame"sv, { named_entry(0, "f1"sv, document_f) }),
                                                                 nested_history("frame-1"sv, { named_entry(0, "g1"sv, document_g) }),
                                                             }) },
        { 0 }, 0);
    histories.push(first, named_entry(0, "f2"sv, document_f));
    histories.push(second, named_entry(0, "g2"sv, document_g));
    histories.push(first, named_entry(0, "f3"sv, document_f));
    histories.push(second, named_entry(0, "g3"sv, document_g));
    EXPECT_EQ(histories.visits(), "0:a f1 g1 | 1:a f2 g1 | 2:a f2 g2 | 3:a f3 g2 | *4:a f3 g3"sv);
    EXPECT_EQ(histories.history.size(), 1uz);

    // A push clears what's ahead of the current step in every frame, and keeps what's displayed there.
    histories.go_to_step(2);
    histories.push(second, named_entry(0, "g4"sv, document_g));
    EXPECT_EQ(histories.visits(), "0:a f1 g1 | 1:a f2 g1 | 2:a f2 g2 | *3:a f2 g4"sv);

    // A frame without entries ahead of the current step keeps all of its own.
    histories.go_to_step(1);
    histories.push(first, named_entry(0, "f5"sv, document_f));
    EXPECT_EQ(histories.visits(), "0:a f1 g1 | 1:a f2 g1 | *2:a f5 g1"sv);
}

TEST_CASE(frame_push_clears_forward_top_level_entries)
{
    FrameHistories histories;
    auto& frame = histories.add_frame(histories.top, "frame"sv, document_a);
    set_up_interleaved_history(histories, frame);

    histories.go_to_step(2);
    auto pushed = histories.push(frame, named_entry(0, "f4"sv, document_f + 1));
    EXPECT_EQ(histories.visits(), "0:a1 f1 | 1:a1 f2 | 2:a2 f2 | *3:a2 f4"sv);
    EXPECT_EQ(histories.history.get_the_target_history_entry(frame, 3), pushed);

    // From the first step, a push also clears the other top-level entry of the document that holds the frame.
    histories.go_to_step(0);
    histories.push(frame, named_entry(0, "f5"sv, document_f));
    EXPECT_EQ(histories.visits(), "0:a1 f1 | *1:a1 f5"sv);
    EXPECT_EQ(histories.history.size(), 1uz);
}

TEST_CASE(top_level_push_clears_forward_frame_entries)
{
    FrameHistories histories;
    auto& frame = histories.add_frame(histories.top, "frame"sv, document_a);
    set_up_interleaved_history(histories, frame);

    // The frame's entry at the current step survives, whether the push is of the same document or of another.
    histories.go_to_step(1);
    histories.push(histories.top, named_entry(0, "a3"sv, document_a));
    EXPECT_EQ(histories.visits(), "0:a1 f1 | 1:a1 f2 | *2:a3 f2"sv);

    histories.go_to_step(0);
    histories.push(histories.top, named_entry(0, "d"sv, document_c + 1));
    EXPECT_EQ(histories.visits(), "0:a1 f1 | *1:d -"sv);
    EXPECT_EQ(histories.history.get_session_history_entries(frame)->size(), 1uz);
}

TEST_CASE(frame_history_under_a_top_level_entry_that_is_not_current)
{
    FrameHistories histories;
    auto& frame_of_a = histories.add_frame(histories.top, "frame"sv, document_a);
    auto& frame_of_c = histories.add_frame(histories.top, "frame-1"sv, document_c);
    histories.initialize({
                             named_entry(0, "a"sv, document_a, { nested_history("frame"sv, { named_entry(0, "f1"sv, document_f), named_entry(1, "f2"sv, document_f) }) }),
                             named_entry(2, "c"sv, document_c, { nested_history("frame-1"sv, { named_entry(2, "g1"sv, document_g), named_entry(3, "g2"sv, document_g) }) }),
                         },
        { 0, 1, 2, 3 }, 3);
    EXPECT_EQ(histories.visits(), "0:a f1 - | 1:a f2 - | 2:c - g1 | *3:c - g2"sv);

    // A frame's entries are found whichever document is current, and by whichever step comes last before the asked one.
    // So today, a frame has a target entry for steps at which its document is gone, but none for those before its first.
    EXPECT_EQ(histories.name_at(frame_of_a, 2), "f2"sv);
    EXPECT_EQ(histories.name_at(frame_of_a, 3), "f2"sv);
    EXPECT_EQ(histories.name_at(frame_of_c, 0), "null"sv);
    EXPECT_EQ(histories.name_at(frame_of_c, 1), "null"sv);
    EXPECT_EQ(histories.navigation_api_entries(frame_of_c, 1), ""sv);

    // A push after going back to the first document takes the second one, with its frame's history.
    histories.go_to_step(1);
    histories.push(frame_of_a, named_entry(0, "f3"sv, document_f));
    EXPECT_EQ(histories.visits(), "0:a f1 - | 1:a f2 - | *2:a f3 -"sv);
    EXPECT(!histories.history.get_session_history_entries(frame_of_c).has_value());
    EXPECT_EQ(histories.name_at(frame_of_c, 2), "null"sv);
    EXPECT_EQ(histories.navigation_api_entries(frame_of_c, 2), "none"sv);
}

// The outer frame displays G, which holds the inner frame, and then H.
static void set_up_nested_frame_history(FrameHistories& histories, WebView::CanonicalNavigable& outer, WebView::CanonicalNavigable& inner)
{
    histories.initialize({ named_entry(0, "a1"sv, document_a, {
                                                                  nested_history("frame"sv, { named_entry(0, "g1"sv, document_g, {
                                                                                                                                     nested_history("child"sv, { named_entry(0, "i1"sv, document_f) }),
                                                                                                                                 }) }),
                                                              }) },
        { 0 }, 0);
    histories.push(inner, named_entry(0, "i2"sv, document_f));
    histories.push(outer, named_entry(0, "g2"sv, document_g));
    histories.push(histories.top, named_entry(0, "a2"sv, document_a));
    histories.push(inner, named_entry(0, "i3"sv, document_f));
    histories.push(outer, named_entry(0, "h"sv, document_h));
}

TEST_CASE(frame_in_a_frame)
{
    FrameHistories histories;
    auto& outer = histories.add_frame(histories.top, "frame"sv, document_a);
    auto& inner = histories.add_frame(outer, "child"sv, document_g);
    set_up_nested_frame_history(histories, outer, inner);
    EXPECT_EQ(histories.visits(), "0:a1 g1 i1 | 1:a1 g1 i2 | 2:a1 g2 i2 | 3:a2 g2 i2 | 4:a2 g2 i3 | *5:a2 h -"sv);
    EXPECT_EQ(histories.history.size(), 2uz);

    // A push in the inner frame clears the forward entries of both of its ancestors.
    histories.go_to_step(2);
    histories.push(inner, named_entry(0, "i4"sv, document_f));
    EXPECT_EQ(histories.visits(), "0:a1 g1 i1 | 1:a1 g1 i2 | 2:a1 g2 i2 | *3:a1 g2 i4"sv);

    // A push in the outer frame to another document leaves the inner frame's history to the steps before.
    histories.go_to_step(1);
    histories.push(outer, named_entry(0, "h"sv, document_h));
    EXPECT_EQ(histories.visits(), "0:a1 g1 i1 | 1:a1 g1 i2 | *2:a1 h -"sv);
}

TEST_CASE(clearing_the_forward_history_of_nested_frames)
{
    FrameHistories histories;
    auto& outer = histories.add_frame(histories.top, "frame"sv, document_a);
    auto& inner = histories.add_frame(outer, "child"sv, document_g);
    set_up_nested_frame_history(histories, outer, inner);

    histories.history.clear_the_forward_session_history();
    EXPECT_EQ(histories.visits(), "0:a1 g1 i1 | 1:a1 g1 i2 | 2:a1 g2 i2 | 3:a2 g2 i2 | 4:a2 g2 i3 | *5:a2 h -"sv);

    histories.go_to_step(3);
    histories.history.clear_the_forward_session_history();
    EXPECT_EQ(histories.visits(), "0:a1 g1 i1 | 1:a1 g1 i2 | 2:a1 g2 i2 | *3:a2 g2 i2"sv);
    histories.go_to_step(0);
    histories.history.clear_the_forward_session_history();
    EXPECT_EQ(histories.visits(), "*0:a1 g1 i1"sv);
}

TEST_CASE(replacing_a_frame_entry_keeps_every_step)
{
    FrameHistories histories;
    auto& frame = histories.add_frame(histories.top, "frame"sv, document_a);
    set_up_interleaved_history(histories, frame);
    histories.go_to_step(3);

    // The entry stands for two steps, and isn't the current one.
    auto replacement = canonical_entry(named_entry(42, "r"sv, document_f + 5));
    EXPECT(histories.history.replace_session_history_entry(frame, *histories.history.get_the_target_history_entry(frame, 1), replacement));
    EXPECT_EQ(histories.visits(), "0:a1 f1 | 1:a1 r | 2:a2 r | *3:a2 f3 | 4:c -"sv);
    EXPECT_EQ(histories.history.get_the_target_history_entry(frame, 2), replacement.ptr());
}

TEST_CASE(replacing_a_top_level_entry_with_one_of_the_same_document_keeps_the_frames)
{
    FrameHistories histories;
    auto& frame = histories.add_frame(histories.top, "frame"sv, document_a);
    set_up_interleaved_history(histories, frame);
    histories.go_to_step(1);

    auto& replaced = *histories.history.get_the_target_history_entry(histories.top, 1);
    auto replacement = canonical_entry(named_entry(0, "r"sv, document_a))->copy_with_document_state(replaced.document_state);
    EXPECT(histories.history.replace_session_history_entry(histories.top, replaced, replacement));
    EXPECT_EQ(histories.visits(), "0:r f1 | *1:r f2 | 2:a2 f2 | 3:a2 f3 | 4:c -"sv);
}

TEST_CASE(replacing_one_of_two_top_level_entries_of_a_document_with_another_document)
{
    FrameHistories histories;
    auto& frame = histories.add_frame(histories.top, "frame"sv, document_a);
    set_up_interleaved_history(histories, frame);

    // No document displays the frame at the replaced entry's steps anymore. So those display the same, and only the first
    // stays a used step. The current step stands for it.
    histories.go_to_step(1);
    auto& replaced = *histories.history.get_the_target_history_entry(histories.top, 1);
    EXPECT(histories.history.replace_session_history_entry(histories.top, replaced, canonical_entry(named_entry(0, "r"sv, document_c + 5))));
    EXPECT_EQ(histories.visits(), "*0:r - | 2:a2 f2 | 3:a2 f3 | 4:c -"sv);
    EXPECT_EQ(histories.history.current_step(), 1);
}

TEST_CASE(replacing_the_only_entry_of_a_document_drops_the_steps_of_its_frames)
{
    FrameHistories histories;
    auto& outer = histories.add_frame(histories.top, "frame"sv, document_a);
    auto& inner = histories.add_frame(outer, "child"sv, document_g);
    set_up_nested_frame_history(histories, outer, inner);

    // In a frame: G has two entries, and H one. Replacing both of G's takes the inner frame's steps.
    histories.go_to_step(4);
    auto replace_outer = [&](i32 step, StringView name, u64 document_state) {
        return histories.history.replace_session_history_entry(outer, *histories.history.get_the_target_history_entry(outer, step), canonical_entry(named_entry(0, name, document_state)));
    };
    EXPECT(replace_outer(2, "r2"sv, document_h + 1));
    EXPECT_EQ(histories.visits(), "0:a1 g1 i1 | 1:a1 g1 i2 | 2:a1 r2 - | *3:a2 r2 - | 5:a2 h -"sv);
    EXPECT(replace_outer(0, "r1"sv, document_h + 2));
    EXPECT_EQ(histories.visits(), "0:a1 r1 - | 2:a1 r2 - | *3:a2 r2 - | 5:a2 h -"sv);

    // The current step stays, and stands for the used step before it.
    EXPECT_EQ(histories.history.current_step(), 4);
    EXPECT_EQ(histories.history.get_the_used_step(4), 3);
    EXPECT_EQ(histories.history.step_at_delta(-1), 2);
    EXPECT_EQ(histories.history.step_at_delta(1), 5);
}

TEST_CASE(replacing_an_entry_that_is_not_the_navigables_changes_nothing)
{
    FrameHistories histories;
    auto& frame = histories.add_frame(histories.top, "frame"sv, document_a);
    auto& frame_without_history = histories.add_frame(histories.top, "frame-1"sv, document_c);
    set_up_interleaved_history(histories, frame);
    auto before = histories.visits();
    auto entry = canonical_entry(named_entry(0, "r"sv, document_h));

    // An entry of another navigable, a copy of the navigable's own, and any entry of a navigable without a history.
    auto& frame_entry = *histories.history.get_the_target_history_entry(frame, 1);
    EXPECT(!histories.history.replace_session_history_entry(histories.top, frame_entry, entry));
    EXPECT(!histories.history.replace_session_history_entry(frame, *frame_entry.copy_with_document_state(frame_entry.document_state), entry));
    EXPECT(!histories.history.replace_session_history_entry(frame_without_history, frame_entry, entry));
    EXPECT_EQ(histories.visits(), before);
}

TEST_CASE(removing_a_frame_history_leaves_its_siblings)
{
    FrameHistories histories;
    auto& first = histories.add_frame(histories.top, "frame"sv, document_a);
    auto& second = histories.add_frame(histories.top, "frame-1"sv, document_a);
    auto nested_histories = Vector {
        nested_history("frame"sv, { named_entry(0, "f1"sv, document_f), named_entry(1, "f2"sv, document_f), named_entry(3, "f3"sv, document_f) }),
        nested_history("frame-1"sv, { named_entry(0, "g1"sv, document_g), named_entry(2, "g2"sv, document_g) }),
    };
    histories.initialize({ named_entry(0, "a"sv, document_a, move(nested_histories)), named_entry(4, "c"sv, document_c) }, { 0, 1, 2, 3, 4 }, 3);
    EXPECT_EQ(histories.visits(), "0:a f1 g1 | 1:a f2 g1 | 2:a f2 g2 | *3:a f3 g2 | 4:c - -"sv);
    auto& history = histories.history;

    // Only the frame's own steps go. The current one, among them, stays until a history step is applied.
    EXPECT(history.remove_nested_history(histories.top, test_document_state_id(document_a), first.id()));
    EXPECT(!history.get_session_history_entries(first).has_value());
    EXPECT_EQ(histories.visits(), "0:a null g1 | *2:a null g2 | 4:c - -"sv);
    EXPECT_EQ(history.current_step(), 3);
    EXPECT_EQ(history.get_the_used_step(3), 2);
    EXPECT_EQ(history.get_the_used_step(1), 0);
    EXPECT_EQ(history.get_the_used_step(NumericLimits<i32>::max()), 4);
    EXPECT_EQ(history.step_at_delta(-1), 0);
    EXPECT_EQ(history.step_at_delta(0), 2);
    EXPECT_EQ(history.step_at_delta(1), 4);
    EXPECT(!history.step_at_delta_from(3, 0).has_value());
    EXPECT(!history.traversal_target_for_step(3).has_value());
    EXPECT_EQ(history.get_the_history_object_length_and_index(2).script_history_index, 1uz);
    EXPECT_EQ(history.get_the_history_object_length_and_index(4).script_history_length, 3uz);

    // Today a push from the unused step takes the step after it, not the one after the used step.
    histories.push(second, named_entry(0, "g3"sv, document_g));
    EXPECT_EQ(histories.visits(), "0:a null g1 | 2:a null g2 | *4:a null g3"sv);
}

TEST_CASE(removing_the_history_of_a_frame_in_a_frame)
{
    FrameHistories histories;
    auto& outer = histories.add_frame(histories.top, "frame"sv, document_a);
    auto& inner = histories.add_frame(outer, "child"sv, document_g);
    set_up_nested_frame_history(histories, outer, inner);
    auto& history = histories.history;

    // The parent is the navigable holding the frame, not any of its ancestors, and the document state is that of the
    // parent's document, whether the parent displays it or not.
    EXPECT(!history.remove_nested_history(histories.top, test_document_state_id(document_g), inner.id()));
    EXPECT(!history.remove_nested_history(outer, test_document_state_id(document_a), inner.id()));
    EXPECT(!history.remove_nested_history(inner, test_document_state_id(document_g), inner.id()));
    EXPECT_EQ(history.used_step_count(), 6uz);
    EXPECT(history.remove_nested_history(outer, test_document_state_id(document_g), inner.id()));
    EXPECT_EQ(histories.visits(), "0:a1 g1 null | 2:a1 g2 null | 3:a2 g2 null | *5:a2 h -"sv);

    // A frame that the document has no history for isn't told apart from one that it has.
    EXPECT(history.remove_nested_history(outer, test_document_state_id(document_g), inner.id()));

    // Removing the outer frame takes the inner one along.
    EXPECT(history.remove_nested_history(histories.top, test_document_state_id(document_a), outer.id()));
    EXPECT_EQ(history.used_steps(), (Vector<i32> { 0, 3 }));
    EXPECT(history.has_only_top_level_used_steps());
    EXPECT_EQ(history.current_step(), 5);
    EXPECT_EQ(history.current_used_step_index(), 1uz);
}

TEST_CASE(navigation_api_entries_of_an_interleaved_history)
{
    FrameHistories histories;
    auto& frame = histories.add_frame(histories.top, "frame"sv, document_a);
    set_up_interleaved_history(histories, frame);

    // Each navigable gets its own entries only, whatever the target step, as long as one of them is at or before it.
    for (i32 step = 0; step < 5; ++step) {
        EXPECT_EQ(histories.navigation_api_entries(histories.top, step), "a1:key-a1:id-a1 a2:key-a2:id-a2 c:key-c:id-c"sv);
        EXPECT_EQ(histories.navigation_api_entries(frame, step), "f1:key-f1:id-f1 f2:key-f2:id-f2 f3:key-f3:id-f3"sv);
    }

    // An entry keeps its key and ID, and its identity, when others around it are replaced or cleared.
    auto const* second_entry = histories.history.get_the_target_history_entry(frame, 1);
    auto& third_entry = *histories.history.get_the_target_history_entry(frame, 3);
    auto replacement = canonical_entry(named_entry(0, "r3"sv, document_f + 1));
    replacement->navigation_api_key = third_entry.navigation_api_key;
    EXPECT(histories.history.replace_session_history_entry(frame, third_entry, replacement));
    EXPECT_EQ(histories.navigation_api_entries(frame, 3), "f1:key-f1:id-f1 f2:key-f2:id-f2 r3:key-f3:id-r3"sv);

    histories.go_to_step(2);
    histories.push(frame, named_entry(0, "f4"sv, document_f + 1));
    EXPECT_EQ(histories.navigation_api_entries(frame, 3), "f1:key-f1:id-f1 f2:key-f2:id-f2 f4:key-f4:id-f4"sv);
    EXPECT_EQ(histories.navigation_api_entries(histories.top, 3), "a1:key-a1:id-a1 a2:key-a2:id-a2"sv);
    EXPECT_EQ(histories.history.get_the_target_history_entry(frame, 1), second_entry);
    EXPECT_EQ(histories.history.get_the_target_history_entry(frame, 2), second_entry);
}

TEST_CASE(navigation_api_entries_stop_at_another_origin)
{
    FrameHistories histories;
    auto& frame = histories.add_frame(histories.top, "frame"sv, document_a);
    auto other_origin = "https://other.example"sv;
    histories.initialize({ named_entry(0, "a"sv, document_a, { nested_history("frame"sv, {
                                                                                             named_entry(0, "f1"sv, document_f),
                                                                                             named_entry(1, "f2"sv, document_f + 1),
                                                                                             named_entry(2, "x1"sv, document_f + 2, {}, other_origin),
                                                                                             named_entry(3, "x2"sv, document_f + 2, {}, other_origin),
                                                                                             named_entry(5, "f3"sv, document_f + 3),
                                                                                         }) }),
                             named_entry(4, "a2"sv, document_a) },
        { 0, 1, 2, 3, 4, 5 }, 5);
    EXPECT_EQ(histories.navigation_api_entries(frame, 0), "f1:key-f1:id-f1 f2:key-f2:id-f2"sv);
    EXPECT_EQ(histories.navigation_api_entries(frame, 1), "f1:key-f1:id-f1 f2:key-f2:id-f2"sv);
    EXPECT_EQ(histories.navigation_api_entries(frame, 2), "x1:key-x1:id-x1 x2:key-x2:id-x2"sv);
    EXPECT_EQ(histories.navigation_api_entries(frame, 4), "x1:key-x1:id-x1 x2:key-x2:id-x2"sv);
    EXPECT_EQ(histories.navigation_api_entries(frame, 5), "f3:key-f3:id-f3"sv);
}

TEST_CASE(navigables_that_a_step_changes)
{
    FrameHistories histories;
    auto& frame = histories.add_frame(histories.top, "frame"sv, document_a);
    set_up_interleaved_history(histories, frame);
    histories.go_to_step(3);
    histories.display_step(3);

    struct Expected {
        i32 step;
        StringView will_change_or_reload;
        StringView might_cross_documents;
        StringView only_need_length_and_index;
    };
    auto expect = [&](std::initializer_list<Expected> const& all_expected) {
        for (auto const& expected : all_expected) {
            EXPECT_EQ(histories.will_change_or_reload(expected.step), expected.will_change_or_reload);
            EXPECT_EQ(histories.might_cross_documents(expected.step), expected.might_cross_documents);
            EXPECT_EQ(histories.only_need_length_and_index(expected.step), expected.only_need_length_and_index);
        }
    };

    // Steps 1 to 3 have the frame in the same document, and step 0 in another. Once the top-level document changes, its
    // frames aren't looked at. A navigable whose entry stays only needs the length and index, and so do its children, but
    // one below an entry that changes within its document is on no list if its own entry stays.
    expect({
        { 0, "top frame"sv, "frame"sv, ""sv },
        { 1, "top frame"sv, ""sv, ""sv },
        { 2, "frame"sv, ""sv, "top"sv },
        { 3, ""sv, ""sv, "top frame"sv },
        { 4, "top"sv, "top"sv, ""sv },
    });

    // The frame shows an entry that isn't the current step's, as after a traversal that got no document for it.
    histories.display(frame, *histories.history.get_the_target_history_entry(frame, 1));
    expect({
        { 1, "top"sv, ""sv, ""sv },
        { 2, ""sv, ""sv, "top frame"sv },
        { 3, "frame"sv, ""sv, "top"sv },
    });

    // The frame's current entry moved ahead of its active one, which decides about documents.
    histories.display(frame, *histories.history.get_the_target_history_entry(frame, 3));
    frame.set_current_session_history_entry(histories.history.get_the_target_history_entry(frame, 0));
    expect({
        { 0, "top"sv, "frame"sv, ""sv },
        { 3, "frame"sv, ""sv, "top"sv },
    });

    // An entry that the history doesn't have is none of its steps'.
    auto detached = canonical_entry(named_entry(0, "detached"sv, document_h));
    histories.display(frame, detached);
    expect({ { 3, "frame"sv, "frame"sv, "top"sv } });
}

TEST_CASE(navigables_that_a_step_reloads)
{
    FrameHistories histories;
    auto& outer = histories.add_frame(histories.top, "frame"sv, document_a);
    auto& inner = histories.add_frame(outer, "child"sv, document_g);
    set_up_nested_frame_history(histories, outer, inner);
    histories.go_to_step(4);
    histories.display_step(4);
    EXPECT_EQ(histories.will_change_or_reload(4), ""sv);
    EXPECT_EQ(histories.might_cross_documents(4), ""sv);
    EXPECT_EQ(histories.only_need_length_and_index(4), "top frame child"sv);
    EXPECT_EQ(histories.will_change_or_reload(0), "top frame child"sv);
    EXPECT_EQ(histories.might_cross_documents(0), ""sv);

    // The frames of a document that reloads aren't looked at.
    auto& outer_entry = *histories.history.get_the_target_history_entry(outer, 4);
    outer_entry.document_state->reload_pending = true;
    EXPECT_EQ(histories.will_change_or_reload(4), "frame"sv);
    EXPECT_EQ(histories.might_cross_documents(4), "frame"sv);
    EXPECT_EQ(histories.only_need_length_and_index(4), "top"sv);

    // The entries of a document share its pending reload.
    EXPECT_EQ(histories.might_cross_documents(1), "frame"sv);
    EXPECT_EQ(histories.might_cross_documents(5), "frame"sv);

    // A frame that has no history yet is on no list.
    outer_entry.document_state->reload_pending = false;
    histories.add_frame(outer, "frame-1"sv, document_g);
    EXPECT_EQ(histories.will_change_or_reload(4), ""sv);
    EXPECT_EQ(histories.might_cross_documents(4), ""sv);
    EXPECT_EQ(histories.only_need_length_and_index(4), "top frame child"sv);
}

TEST_CASE(directive_state_is_shared_by_the_entries_of_all_frames)
{
    FrameHistories histories;
    auto& frame = histories.add_frame(histories.top, "frame"sv, document_a);
    auto with_directive_state = [](auto entry, u64 id) {
        entry.directive_state_id = test_document_state_id(id);
        return entry;
    };
    histories.initialize({
                             with_directive_state(named_entry(0, "a"sv, document_a, { nested_history("frame"sv, { with_directive_state(named_entry(0, "f1"sv, document_f), 1), with_directive_state(named_entry(1, "f2"sv, document_f), 2) }) }), 2),
                             with_directive_state(named_entry(2, "c"sv, document_c), 2),
                         },
        { 0, 1, 2 }, 2);
    histories.history.update_directive_state_value(test_document_state_id(2), "text=x"_string);
    EXPECT_EQ(histories.history.get_the_target_history_entry(histories.top, 0)->directive_state_value, "text=x"sv);
    EXPECT(!histories.history.get_the_target_history_entry(frame, 0)->directive_state_value.has_value());
    EXPECT_EQ(histories.history.get_the_target_history_entry(frame, 1)->directive_state_value, "text=x"sv);
    EXPECT_EQ(histories.history.get_the_target_history_entry(histories.top, 2)->directive_state_value, "text=x"sv);

    // The null ID names no directive state.
    histories.history.update_directive_state_value({}, "text=y"_string);
    EXPECT_EQ(histories.history.get_the_target_history_entry(frame, 1)->directive_state_value, "text=x"sv);
}

TEST_CASE(copied_history_answers_as_the_original_does)
{
    FrameHistories histories;
    auto& frame = histories.add_frame(histories.top, "frame"sv, document_a);
    set_up_interleaved_history(histories, frame);
    histories.go_to_step(3);

    Vector<Web::HTML::CrossProcessId> allocated_ids;
    auto copy_histories = [&](FrameHistories& copies) {
        allocated_ids.clear();
        copies.history = histories.history.copy_with_fresh_ids([&] {
            allocated_ids.append(allocate_test_ui_process_document_state_id());
            return allocated_ids.last();
        });
        // The frame of the copy is the one of the fresh IDs that names a navigable.
        WebView::CanonicalNavigable* copied_frame = nullptr;
        for (auto id : allocated_ids) {
            auto& candidate = copies.top.append_child(make<WebView::CanonicalNavigable>(id));
            if (copies.history.get_session_history_entries(candidate).has_value()) {
                EXPECT(!copied_frame);
                copied_frame = &candidate;
            }
        }
        VERIFY(copied_frame);
        return copied_frame;
    };

    FrameHistories copies;
    auto* copied_frame = copy_histories(copies);
    // Documents A and C, both documents of the frame, and the frame itself.
    EXPECT_EQ(allocated_ids.size(), 5uz);
    EXPECT(!copies.history.get_session_history_entries(frame).has_value());
    EXPECT_EQ(copies.history.used_steps(), histories.history.used_steps());
    EXPECT_EQ(copies.history.current_step(), 3);
    for (i32 step = 0; step < 5; ++step) {
        EXPECT_EQ(copies.name_at(copies.top, step), histories.name_at(histories.top, step));
        EXPECT_EQ(copies.name_at(*copied_frame, step), histories.name_at(frame, step));
        EXPECT_EQ(copies.navigation_api_entries(*copied_frame, step), histories.navigation_api_entries(frame, step));
        EXPECT_NE(copies.history.get_the_target_history_entry(*copied_frame, step), histories.history.get_the_target_history_entry(frame, step));
        EXPECT(copies.history.get_the_target_history_entry(*copied_frame, step)->document_state->id != histories.history.get_the_target_history_entry(frame, step)->document_state->id);
    }
    EXPECT_EQ(copies.navigation_api_entries(copies.top, 3), histories.navigation_api_entries(histories.top, 3));

    // Neither history sees what happens to the other.
    histories.go_to_step(0);
    histories.push(frame, named_entry(0, "f9"sv, document_f));
    EXPECT_EQ(copies.history.used_step_count(), 5uz);
    EXPECT_EQ(copies.name_at(*copied_frame, 1), "f2"sv);
    copies.push(*copied_frame, named_entry(0, "f8"sv, document_f));
    EXPECT_EQ(copies.history.used_steps(), (Vector<i32> { 0, 1, 2, 3, 4 }));
    EXPECT_EQ(copies.name_at(copies.top, 4), "a2"sv);
    EXPECT_EQ(histories.visits(), "0:a1 f1 | *1:a1 f9"sv);
}

TEST_CASE(copied_history_starts_at_a_used_step)
{
    FrameHistories histories;
    auto& frame = histories.add_frame(histories.top, "frame"sv, document_a);
    set_up_interleaved_history(histories, frame);
    histories.go_to_step(3);
    EXPECT(histories.history.remove_nested_history(histories.top, test_document_state_id(document_a), frame.id()));
    EXPECT_EQ(histories.history.used_steps(), (Vector<i32> { 0, 2, 4 }));
    EXPECT_EQ(histories.history.current_step(), 3);

    auto copy = histories.history.copy_with_fresh_ids(allocate_test_ui_process_document_state_id);
    EXPECT_EQ(copy.used_steps(), (Vector<i32> { 0, 2, 4 }));
    EXPECT_EQ(copy.current_step(), 2);
}

TEST_CASE(snapshot_of_top_level_entries_round_trips)
{
    FrameHistories histories;
    auto pending_reload = named_entry(0, "a1"sv, document_a);
    pending_reload.classic_history_api_state = state_record(7);
    pending_reload.scroll_restoration_mode = Web::HTML::ScrollRestorationMode::Manual;
    histories.initialize({ pending_reload }, { 0 }, 0);
    histories.push(histories.top, named_entry(0, "a2"sv, document_a));
    histories.push(histories.top, named_entry(0, "c"sv, document_c));
    histories.go_to_step(1);
    auto& history = histories.history;
    EXPECT(history.has_only_top_level_used_steps());

    EXPECT(!WebView::validate_snapshot_is_restorable(history.entries(), history.used_steps(), history.current_used_step_index()).is_error());
    FrameHistories restored;
    MUST(restored.history.restore_from_ui_snapshot(history.entries(), history.used_steps(), history.current_used_step_index(), allocate_test_ui_process_document_state_id));
    EXPECT_EQ(restored.visits(), "0:a1 | *1:a2 | 2:c"sv);
    EXPECT_EQ(restored.navigation_api_entries(restored.top, 1), histories.navigation_api_entries(histories.top, 1));
    auto entries = restored.history.entries();
    VERIFY(entries.size() == 3);
    EXPECT_EQ(entries[0].document_state.id, entries[1].document_state.id);
    EXPECT(entries[0].document_state.id != entries[2].document_state.id);
    EXPECT(entries[0].classic_history_api_state == state_record(7));
    EXPECT_EQ(entries[0].scroll_restoration_mode, Web::HTML::ScrollRestorationMode::Manual);

    // A history that a removed frame left gaps in keeps them.
    MUST(restored.history.restore_from_ui_snapshot({ named_entry(3, "a1"sv, document_a), named_entry(7, "c"sv, document_c) }, { 3, 7 }, 0, allocate_test_ui_process_document_state_id));
    EXPECT_EQ(restored.visits(), "*3:a1 | 7:c"sv);
    EXPECT_EQ(restored.history.step_at_delta(1), 7);
}

TEST_CASE(snapshot_of_a_history_with_frame_steps_does_not_restore)
{
    // Today: a snapshot's entries leave the frames' histories out, but its used steps have their steps. So a history that a
    // frame has steps of its own in can't be restored from its own snapshot. One whose frames never navigated can.
    FrameHistories histories;
    auto& frame = histories.add_frame(histories.top, "frame"sv, document_a);
    set_up_interleaved_history(histories, frame);
    auto& history = histories.history;
    auto result = WebView::validate_snapshot_is_restorable(history.entries(), history.used_steps(), history.current_used_step_index());
    EXPECT(result.is_error());
    EXPECT_EQ(result.error().string_literal(), restore_error_structurally_invalid);
    EXPECT(history.restore_from_ui_snapshot(history.entries(), history.used_steps(), history.current_used_step_index(), allocate_test_ui_process_document_state_id).is_error());
    EXPECT_EQ(histories.visits(), "0:a1 f1 | 1:a1 f2 | 2:a2 f2 | 3:a2 f3 | *4:c -"sv);

    histories.initialize({ named_entry(0, "a1"sv, document_a, { nested_history("frame"sv, { named_entry(0, "f1"sv, document_f) }) }), named_entry(1, "c"sv, document_c) }, { 0, 1 }, 0);
    MUST(history.restore_from_ui_snapshot(history.entries(), history.used_steps(), history.current_used_step_index(), allocate_test_ui_process_document_state_id));
    EXPECT_EQ(history.used_steps(), (Vector<i32> { 0, 1 }));
    EXPECT(history.has_only_top_level_used_steps());
}

TEST_CASE(validating_snapshots_with_frame_histories)
{
    auto validate = [](Vector<Web::HTML::SessionHistoryNestedHistoryDescriptor> nested_histories, Vector<i32> used_steps, size_t current_used_step_index = 0) -> StringView {
        auto result = WebView::validate_snapshot_is_restorable({ named_entry(0, "a"sv, document_a, move(nested_histories)) }, used_steps, current_used_step_index);
        return result.is_error() ? result.error().string_literal() : "valid"sv;
    };
    auto inner = [](std::initializer_list<i32> steps) {
        Vector<Web::HTML::SessionHistoryEntryDescriptor> entries;
        for (auto step : steps)
            entries.append(named_entry(step, "i"sv, document_f + 20));
        return nested_history("child"sv, move(entries));
    };
    EXPECT_EQ(validate({ nested_history("frame"sv, { named_entry(0, "f"sv, document_f, { inner({ 0, 2 }) }), named_entry(3, "g"sv, document_g) }), nested_history("frame-1"sv, { named_entry(0, "h"sv, document_h), named_entry(1, "h"sv, document_h) }) }, { 0, 1, 2, 3 }, 3), "valid"sv);

    // The inner frame's document is gone at its last step.
    EXPECT_EQ(validate({ nested_history("frame"sv, { named_entry(0, "f"sv, document_f, { inner({ 0, 4 }) }), named_entry(3, "g"sv, document_g) }) }, { 0, 3, 4 }), restore_error_step_not_reachable);
    // Entries out of order, twice at one step, and at a negative one.
    EXPECT_EQ(validate({ nested_history("frame"sv, { named_entry(0, "f"sv, document_f, { inner({ 2, 1 }) }) }) }, { 0, 1, 2 }), restore_error_structurally_invalid);
    EXPECT_EQ(validate({ inner({ 0, 1, 1 }) }, { 0, 1 }), restore_error_structurally_invalid);
    EXPECT_EQ(validate({ inner({ -1, 0 }) }, { -1, 0 }), restore_error_structurally_invalid);
    // Used steps that are not those of the entries.
    EXPECT_EQ(validate({ inner({ 0, 1 }) }, { 0 }), restore_error_structurally_invalid);
    EXPECT_EQ(validate({ inner({ 0 }) }, { 0, 1 }), restore_error_structurally_invalid);
}

static constexpr size_t maximum_used_steps = 50;

TEST_CASE(history_limit_evicts_top_level_entries)
{
    FrameHistories histories;
    histories.initialize({ named_entry(0, "p0"sv, 1000) }, { 0 }, 0);
    for (u64 i = 1; i < maximum_used_steps; ++i)
        histories.push(histories.top, named_entry(0, ByteString::formatted("p{}", i), 1000 + i));
    EXPECT_EQ(histories.history.used_step_count(), maximum_used_steps);
    EXPECT_EQ(histories.history.used_steps().first(), 0);
    auto const* second_entry = histories.history.entry_at(1);

    histories.push(histories.top, named_entry(0, "p50"sv, 1050));
    EXPECT_EQ(histories.history.used_step_count(), maximum_used_steps);
    EXPECT_EQ(histories.history.size(), maximum_used_steps);
    EXPECT_EQ(histories.history.used_steps().first(), 1);
    EXPECT_EQ(histories.history.used_steps().last(), 50);
    EXPECT_EQ(histories.history.current_used_step_index(), maximum_used_steps - 1);
    EXPECT_EQ(histories.history.entry_at(0), second_entry);
    EXPECT_EQ(histories.history.get_the_target_history_entry(histories.top, 0), nullptr);
    EXPECT_EQ(histories.history.top_level_entry_for_step(0), nullptr);
    EXPECT_EQ(histories.history.get_the_history_object_length_and_index(50).script_history_length, maximum_used_steps);

    // The entries that are left keep their keys and IDs.
    auto entries = *histories.history.get_session_history_entries_for_the_navigation_api(histories.top, 50);
    EXPECT_EQ(entries.size(), maximum_used_steps);
    EXPECT_EQ(entries.first().navigation_api_key, Utf16String::from_utf8("key-p1"sv));
    EXPECT_EQ(entries.first().navigation_api_id, Utf16String::from_utf8("id-p1"sv));

    // A push from a step in the middle clears forward entries first, so it evicts nothing.
    histories.go_to_step(49);
    histories.push(histories.top, named_entry(0, "q"sv, 1100));
    EXPECT_EQ(histories.history.used_steps().first(), 1);
    EXPECT_EQ(histories.history.used_step_count(), maximum_used_steps);
}

TEST_CASE(history_limit_keeps_what_each_frame_displays)
{
    FrameHistories histories;
    auto& frame = histories.add_frame(histories.top, "frame"sv, document_a);
    auto& idle_frame = histories.add_frame(histories.top, "frame-1"sv, document_a);
    histories.initialize({ named_entry(0, "a0"sv, document_a, {
                                                                  nested_history("frame"sv, { named_entry(0, "f0"sv, document_f) }),
                                                                  nested_history("frame-1"sv, { named_entry(0, "g"sv, document_g) }),
                                                              }) },
        { 0 }, 0);
    auto const* first_top_level_entry = histories.history.entry_at(0);
    auto const* idle_entry = histories.history.get_the_target_history_entry(idle_frame, 0);

    // The frame navigates twice for each push of the page holding it.
    auto push_next = [&](int i) {
        auto& navigable = i % 3 == 0 ? static_cast<WebView::CanonicalNavigable&>(histories.top) : frame;
        histories.push(navigable, named_entry(0, ByteString::formatted("{}{}", i % 3 == 0 ? "a"sv : "f"sv, i), i % 3 == 0 ? document_a : document_f));
    };
    for (int i = 1; i < 50; ++i)
        push_next(i);
    EXPECT_EQ(histories.history.used_step_count(), maximum_used_steps);

    for (int i = 50; i < 60; ++i) {
        Vector<ByteString> visits_before;
        for (auto step : histories.history.used_steps())
            visits_before.append(histories.visit(step));
        push_next(i);

        // Only the oldest visit goes. Every other one still displays the same entries at the same step.
        auto steps = histories.history.used_steps();
        EXPECT_EQ(steps.size(), maximum_used_steps);
        EXPECT_EQ(steps.first(), i - 49);
        EXPECT_EQ(steps.last(), i);
        for (size_t visit = 0; visit + 1 < steps.size(); ++visit)
            EXPECT_EQ(histories.visit(steps[visit]), visits_before[visit + 1]);
        EXPECT_EQ(histories.history.get_the_target_history_entry(idle_frame, steps.first()), idle_entry);
        EXPECT_EQ(histories.history.get_the_target_history_entry(idle_frame, steps.first() - 1), nullptr);
        if (i == 51)
            EXPECT_EQ(histories.history.entry_at(0), first_top_level_entry);
    }
    EXPECT_EQ(histories.visit(10), "a9 f10 g"sv);
    EXPECT_EQ(histories.visit(59), "a57 f59 g"sv);
    auto frame_entries = *histories.history.get_session_history_entries_for_the_navigation_api(frame, 59);
    EXPECT_EQ(frame_entries.first().navigation_api_key, Utf16String::from_utf8("key-f10"sv));
    EXPECT_EQ(frame_entries.first().navigation_api_id, Utf16String::from_utf8("id-f10"sv));
}

TEST_CASE(history_limit_evicts_frames_with_their_document)
{
    FrameHistories histories;
    auto& frame = histories.add_frame(histories.top, "frame"sv, document_a);
    set_up_interleaved_history(histories, frame);

    // The four visits of document A go one by one, and with the last of them, the frame's history.
    for (int i = 5; i < 50; ++i)
        histories.push(histories.top, named_entry(0, ByteString::formatted("p{}", i), 1000 + i));
    struct Expected {
        i32 step;
        StringView first_visit;
    };
    for (auto const& [step, first_visit] : { Expected { 50, "a1 f2"sv }, Expected { 51, "a2 f2"sv }, Expected { 52, "a2 f3"sv } }) {
        histories.push(histories.top, named_entry(0, "p"sv, 1000 + step));
        EXPECT_EQ(histories.history.used_steps().first(), step - 49);
        EXPECT_EQ(histories.visit(step - 49), first_visit);
        EXPECT_EQ(histories.history.used_step_count(), maximum_used_steps);
    }
    histories.push(histories.top, named_entry(0, "p"sv, 1053));
    EXPECT_EQ(histories.visit(4), "c -"sv);
    EXPECT(!histories.history.get_session_history_entries(frame).has_value());
    EXPECT_EQ(histories.history.used_step_count(), maximum_used_steps);
}

TEST_CASE(history_limit_applies_to_pushes_only)
{
    // A restored history can be longer than the limit, until the next push. Steps don't have to be consecutive.
    FrameHistories histories;
    Vector<Web::HTML::SessionHistoryEntryDescriptor> entries;
    Vector<i32> steps;
    for (int i = 0; i < 60; ++i) {
        entries.append(named_entry(i * 2, ByteString::formatted("p{}", i), 1000 + i));
        steps.append(i * 2);
    }
    MUST(histories.history.restore_from_ui_snapshot(move(entries), move(steps), 59, allocate_test_ui_process_document_state_id));
    EXPECT_EQ(histories.history.used_step_count(), 60uz);
    histories.push(histories.top, named_entry(0, "q"sv, 2000));
    EXPECT_EQ(histories.history.used_step_count(), maximum_used_steps);
    EXPECT_EQ(histories.history.used_steps().first(), 22);
    EXPECT_EQ(histories.history.used_steps().last(), 119);
    EXPECT_EQ(histories.visit(22), "p11"sv);
}

TEST_CASE(push_in_a_frame_of_a_document_ahead_of_the_current_step)
{
    // C is on display while A's step is the current one. C's frame can push.
    FrameHistories histories;
    auto& frame = histories.add_frame(histories.top, "frame"sv, document_c);
    histories.initialize({ named_entry(0, "a"sv, document_a), named_entry(1, "c"sv, document_c, { nested_history("frame"sv, { named_entry(1, "f1"sv, document_f) }) }) }, { 0, 1 }, 0);
    auto* pushed = histories.push(frame, named_entry(0, "f2"sv, document_f));
    EXPECT_EQ(histories.history.get_the_target_history_entry(frame, histories.history.current_step()), pushed);
    EXPECT_EQ(histories.name_at(histories.top, histories.history.current_step()), "c"sv);
}

TEST_CASE(push_in_a_frame_of_a_document_before_the_current_step)
{
    // A is on display while C's step is the current one. An entry that A's frame pushes comes after C's, and the step it
    // gets displays A again.
    FrameHistories histories;
    auto& frame = histories.add_frame(histories.top, "frame"sv, document_a);
    histories.initialize({ named_entry(0, "a"sv, document_a, { nested_history("frame"sv, { named_entry(0, "f1"sv, document_f) }) }), named_entry(1, "c"sv, document_c) }, { 0, 1 }, 1);
    histories.push(frame, named_entry(0, "f2"sv, document_f));
    EXPECT_EQ(histories.visits(), "0:a f1 | 1:c - | *2:a f2"sv);
}

TEST_CASE(navigation_api_entries_of_a_document_with_another_origin)
{
    FrameHistories histories;
    histories.initialize({ named_entry(0, "a1"sv, document_a), named_entry(1, "a2"sv, document_a) }, { 0, 1 }, 1);
    auto entry_count = [&](Web::HTML::HistoryEntryUpdates const& updates) {
        return histories.history.get_session_history_entries_for_the_navigation_api(histories.top, 1, updates)->size();
    };
    auto& document_state = *histories.history.entry_at(1)->document_state;
    EXPECT_EQ(&document_state, histories.history.entry_at(0)->document_state.ptr());
    document_state.origin = parse_url("https://a.test/"sv).origin();
    EXPECT_EQ(entry_count({}), 2uz);

    Web::HTML::HistoryEntryUpdates updates;
    updates.replacement_document_state = document_state.descriptor();
    updates.replacement_document_state->id = allocate_test_ui_process_document_state_id();
    updates.origin = document_state.origin;
    EXPECT_EQ(entry_count(updates), 2uz);

    updates.origin = parse_url("https://b.test/"sv).origin();
    EXPECT_EQ(entry_count(updates), 1uz);
}

TEST_CASE(history_length_and_index_of_an_entry_that_gets_another_document_state)
{
    FrameHistories histories;
    (void)histories.add_frame(histories.top, "frame"sv, document_a);
    histories.initialize({
                             named_entry(0, "a"sv, document_a, { nested_history("frame"sv, { named_entry(0, "f1"sv, document_f), named_entry(1, "f2"sv, document_f) }) }),
                             named_entry(2, "c"sv, document_c),
                         },
        { 0, 1, 2 }, 2);
    auto& entry = *histories.history.get_the_target_history_entry(histories.top, 1);

    Web::HTML::HistoryEntryUpdates updates;
    auto length_and_index = histories.history.get_the_history_object_length_and_index(1, entry, updates);
    EXPECT_EQ(length_and_index.script_history_length, 3uz);
    EXPECT_EQ(length_and_index.script_history_index, 1uz);

    updates.replacement_document_state = entry.document_state->descriptor();
    updates.replacement_document_state->id = allocate_test_ui_process_document_state_id();
    length_and_index = histories.history.get_the_history_object_length_and_index(1, entry, updates);
    EXPECT_EQ(length_and_index.script_history_length, 2uz);
    EXPECT_EQ(length_and_index.script_history_index, 0uz);
    EXPECT_EQ(histories.history.used_steps(), (Vector<i32> { 0, 1, 2 }));

    histories.history.did_replace_document_state_of(entry);
    EXPECT_EQ(histories.history.used_steps(), (Vector<i32> { 0, 2 }));
}
