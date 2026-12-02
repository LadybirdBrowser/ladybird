/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/Realm.h>
#include <LibJS/Runtime/VM.h>
#include <LibURL/URL.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/DocumentState.h>
#include <LibWeb/HTML/ErrorEvent.h>
#include <LibWeb/HTML/ErrorInformation.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/Focus.h>
#include <LibWeb/HTML/HistoryExecutor.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Navigation.h>
#include <LibWeb/HTML/NavigationSourceSnapshot.h>
#include <LibWeb/HTML/SessionHistoryEntry.h>
#include <LibWeb/HTML/SourceSnapshotParams.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebIDL/ExceptionOrUtils.h>
#include <LibWeb/XHR/FormData.h>
#include <LibWebCommon/HTML/ApplyHistoryStep.h>
#include <LibWebCommon/HTML/URLRewriting.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/navigation.rs.
void* web_rust_navigation_create(JSVM*, Window* window);
void web_rust_navigation_for_each_entry(void* navigation, void* context, void (*callback)(void*, SessionHistoryEntry*));
bool web_rust_navigation_has_entries_and_events_disabled(void* navigation);
bool web_rust_navigation_has_ongoing_navigate_event(void* navigation);
void web_rust_navigation_clear_ongoing_navigation(void* navigation);
void web_rust_navigation_abort_the_ongoing_navigation(JSVM*, void* navigation);
bool web_rust_navigation_suppress_normal_scroll_restoration_during_ongoing_navigation(void* navigation);
void web_rust_navigation_set_focus_changed_during_ongoing_navigation(void* navigation, bool);
void web_rust_navigation_set_was_initial_about_blank_opened(void* navigation);
bool web_rust_navigation_fire_a_traverse_navigate_event(JSVM*, void* navigation, SessionHistoryEntry* destination_she, u8 user_involvement);
bool web_rust_navigation_fire_a_push_replace_reload_navigate_event(JSVM*, void* navigation, u8 navigation_type, URL::FFI::RustUrl const* destination_url, bool is_same_document, u8 user_involvement, DOM::Element* source_element, void* form_data, bool has_navigation_api_state, ReadonlyBytes navigation_api_state, bool has_classic_history_api_state, ReadonlyBytes classic_history_api_state, NavigationAPIMethodTracker* api_method_tracker);
bool web_rust_navigation_fire_a_download_request_navigate_event(JSVM*, void* navigation, URL::FFI::RustUrl const* destination_url, u8 user_involvement, DOM::Element* source_element, FlatPtr filename);
void web_rust_navigation_initialize_the_navigation_api_entries_for_a_new_document(JSVM*, void* navigation, ReadonlySpan<SessionHistoryEntry*> new_shes, SessionHistoryEntry* initial_she);
void web_rust_navigation_initialize_the_navigation_api_entries_for_reconstructed_session_history(JSVM*, void* navigation, ReadonlySpan<SessionHistoryEntry*> new_shes, SessionHistoryEntry* initial_she);
void web_rust_navigation_update_the_navigation_api_entries_for_a_same_document_navigation(JSVM*, void* navigation, SessionHistoryEntry* destination_she, u8 navigation_type);
void web_rust_navigation_update_the_activation(JSVM*, void* navigation, SessionHistoryEntry* previous_entry_for_activation, u8 navigation_type, bool previous_entry_for_activation_document_is_initial_about_blank);
void web_rust_navigation_traversal_rejected(JSVM*, void* navigation, NavigationAPIMethodTracker* api_method_tracker);
void web_rust_navigation_traversal_completed(JSVM*, void* navigation, NavigationAPIMethodTracker* api_method_tracker, u8 result);

// Called by Bindings/Rust/src/html/session_history_entry.rs.
void web_html_session_history_entry_ref(SessionHistoryEntry*);
void web_html_session_history_entry_unref(SessionHistoryEntry*);
FlatPtr web_html_session_history_entry_navigation_api_key(SessionHistoryEntry*);
FlatPtr web_html_session_history_entry_navigation_api_id(SessionHistoryEntry*);
URL::FFI::RustUrl web_html_session_history_entry_url(SessionHistoryEntry*);
i32 web_html_session_history_entry_step(SessionHistoryEntry*);
size_t web_html_session_history_entry_navigation_api_state(SessionHistoryEntry*, u8 const** data);
void web_html_session_history_entry_set_navigation_api_state(SessionHistoryEntry*, ReadonlyBytes);
bool web_html_session_history_entry_document_is(SessionHistoryEntry*, DOM::Document*);
bool web_html_session_history_entry_request_referrer_policy_hides_url(SessionHistoryEntry*);
bool web_html_session_history_entry_origin_is_same_origin_with(SessionHistoryEntry*, DOM::Document*);

// Called by Bindings/Rust/src/html/navigation.rs and Bindings/Rust/src/html/navigate_event.rs.
void* web_html_window_navigation(Window*);
bool web_html_navigation_document_unload_counter_is_positive(DOM::Document*);
bool web_html_navigation_document_is_initial_about_blank(DOM::Document*);
bool web_html_navigation_is_too_deeply_nested_to_load(DOM::Document*, URL::FFI::RustUrl const*);
bool web_html_navigation_must_be_a_replace(DOM::Document*, URL::FFI::RustUrl const*);
bool web_html_navigation_can_have_its_url_rewritten(DOM::Document*, URL::FFI::RustUrl const*);
JSCompletion web_html_navigation_navigate(void* realm, DOM::Document*, URL::FFI::RustUrl const*, u8 history_handling, ReadonlyBytes navigation_api_state, NavigationAPIMethodTracker*);
void web_html_navigation_reload(DOM::Document*, ReadonlyBytes navigation_api_state, NavigationAPIMethodTracker*);
void web_html_navigation_request_traversal(void* navigation, DOM::Document*, FlatPtr key, NavigationAPIMethodTracker*);
void web_html_navigation_revoke_history_operation(Window*, u64 namespace_id, u64 local_id);
void web_html_navigation_resume_traverse(Window*, i32 target_step, u8 user_involvement, u64* namespace_id, u64* local_id);
void web_html_navigation_perform_url_and_history_update_steps(DOM::Document*, URL::FFI::RustUrl const*, bool has_serialized_data, ReadonlyBytes serialized_data, bool is_push);
SessionHistoryEntry* web_html_navigation_active_session_history_entry(Window*);
bool web_html_navigation_navigable_is_top_level_traversable(Window*);
bool web_html_navigation_has_history_action_activation(Window*);
void web_html_navigation_consume_history_action_user_activation(Window*);
bool web_html_navigation_is_same_origin_domain_with_element_document(DOM::Document*, DOM::Element*);
void web_html_navigation_fire_navigateerror(JS::Realm*, DOM::EventTarget* navigation, JSValue reason);
void web_html_navigation_report_navigation_api_state_update(DOM::Document*, SessionHistoryEntry*);
void web_html_navigation_inform_the_navigation_api_about_aborting_navigation(DOM::Document*);
void web_html_navigation_restore_scroll_position_data(Window*);
void web_html_navigation_scroll_to_the_fragment(Window*);
void web_html_navigation_reset_the_focus(Window*);
}

static void* to_abi(Navigation const* navigation)
{
    return const_cast<Navigation*>(navigation);
}

static JSVM* vm_abi()
{
    return JS::HostABI::vm_to_abi(JS::VM::the());
}

static URL::URL url_from_rust(URL::FFI::RustUrl const* rust_url)
{
    URL::URL url;
    url.set_from_rust(*rust_url);
    return url;
}

static StorageSerializationRecord storage_serialization_record_from(ReadonlyBytes bytes)
{
    return StorageSerializationRecord { MUST(ByteBuffer::copy(bytes)) };
}

GC::Ref<Navigation> Navigation::create(Window& window)
{
    return *static_cast<Navigation*>(web_rust_navigation_create(vm_abi(), &window));
}

void Navigation::for_each_entry(Function<void(SessionHistoryEntry&)> const& callback) const
{
    web_rust_navigation_for_each_entry(to_abi(this), const_cast<Function<void(SessionHistoryEntry&)>*>(&callback), [](void* context, SessionHistoryEntry* entry) {
        (*static_cast<Function<void(SessionHistoryEntry&)>*>(context))(*entry);
    });
}

bool Navigation::has_entries_and_events_disabled() const
{
    return web_rust_navigation_has_entries_and_events_disabled(to_abi(this));
}

bool Navigation::has_ongoing_navigate_event() const
{
    return web_rust_navigation_has_ongoing_navigate_event(to_abi(this));
}

void Navigation::clear_ongoing_navigate_event_and_api_method_tracker()
{
    web_rust_navigation_clear_ongoing_navigation(to_abi(this));
}

void Navigation::abort_the_ongoing_navigation()
{
    web_rust_navigation_abort_the_ongoing_navigation(vm_abi(), to_abi(this));
}

bool Navigation::suppress_normal_scroll_restoration_during_ongoing_navigation() const
{
    return web_rust_navigation_suppress_normal_scroll_restoration_during_ongoing_navigation(to_abi(this));
}

void Navigation::set_focus_changed_during_ongoing_navigation(bool value)
{
    web_rust_navigation_set_focus_changed_during_ongoing_navigation(to_abi(this), value);
}

void Navigation::set_was_initial_about_blank_opened()
{
    web_rust_navigation_set_was_initial_about_blank_opened(to_abi(this));
}

bool Navigation::fire_a_traverse_navigate_event(SessionHistoryEntry& destination_she, UserNavigationInvolvement user_involvement)
{
    return web_rust_navigation_fire_a_traverse_navigate_event(vm_abi(), to_abi(this), &destination_she, to_underlying(user_involvement));
}

bool Navigation::fire_a_push_replace_reload_navigate_event(
    NavigationType navigation_type,
    URL::URL const& destination_url,
    bool is_same_document,
    UserNavigationInvolvement user_involvement,
    GC::Ptr<DOM::Element> source_element,
    Optional<GC::RootVector<XHR::FormDataEntry>&> form_data_entry_list,
    Optional<StorageSerializationRecord> const& navigation_api_state,
    Optional<StorageSerializationRecord> const& classic_history_api_state,
    GC::Ptr<NavigationAPIMethodTracker> api_method_tracker)
{
    // NB: The FormData that the navigate event is initialized with, a new FormData associated to formDataEntryList.
    GC::Ptr<XHR::FormData> form_data;
    if (form_data_entry_list.has_value())
        form_data = XHR::FormData::create(form_data_entry_list.value());

    auto rust_url = destination_url.to_rust();
    return web_rust_navigation_fire_a_push_replace_reload_navigate_event(vm_abi(), to_abi(this), to_underlying(navigation_type), &rust_url, is_same_document,
        to_underlying(user_involvement), source_element.ptr(), form_data.ptr(),
        navigation_api_state.has_value(), navigation_api_state.has_value() ? navigation_api_state->data.bytes() : ReadonlyBytes {},
        classic_history_api_state.has_value(), classic_history_api_state.has_value() ? classic_history_api_state->data.bytes() : ReadonlyBytes {},
        api_method_tracker.ptr());
}

bool Navigation::fire_a_download_request_navigate_event(URL::URL const& destination_url, UserNavigationInvolvement user_involvement, GC::Ptr<DOM::Element> source_element, Utf16String const& filename)
{
    auto rust_url = destination_url.to_rust();
    return web_rust_navigation_fire_a_download_request_navigate_event(vm_abi(), to_abi(this), &rust_url, to_underlying(user_involvement), source_element.ptr(), filename.raw_identity());
}

static Vector<SessionHistoryEntry*> raw_entries(Vector<NonnullRefPtr<SessionHistoryEntry>> const& entries)
{
    Vector<SessionHistoryEntry*> raw;
    raw.ensure_capacity(entries.size());
    for (auto const& entry : entries)
        raw.unchecked_append(entry.ptr());
    return raw;
}

void Navigation::initialize_the_navigation_api_entries_for_a_new_document(Vector<NonnullRefPtr<SessionHistoryEntry>> const& new_shes, SessionHistoryEntry& initial_she)
{
    auto entries = raw_entries(new_shes);
    web_rust_navigation_initialize_the_navigation_api_entries_for_a_new_document(vm_abi(), to_abi(this), entries.span(), &initial_she);
}

void Navigation::initialize_the_navigation_api_entries_for_reconstructed_session_history(Vector<NonnullRefPtr<SessionHistoryEntry>> const& new_shes, SessionHistoryEntry& initial_she)
{
    auto entries = raw_entries(new_shes);
    web_rust_navigation_initialize_the_navigation_api_entries_for_reconstructed_session_history(vm_abi(), to_abi(this), entries.span(), &initial_she);
}

void Navigation::update_the_navigation_api_entries_for_a_same_document_navigation(SessionHistoryEntry& destination_she, NavigationType navigation_type)
{
    web_rust_navigation_update_the_navigation_api_entries_for_a_same_document_navigation(vm_abi(), to_abi(this), &destination_she, to_underlying(navigation_type));
}

void Navigation::update_the_activation(SessionHistoryEntry& previous_entry_for_activation, NavigationType navigation_type, bool previous_entry_for_activation_document_is_initial_about_blank)
{
    web_rust_navigation_update_the_activation(vm_abi(), to_abi(this), &previous_entry_for_activation, to_underlying(navigation_type), previous_entry_for_activation_document_is_initial_about_blank);
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#history-handling-behavior
HistoryHandlingBehavior to_history_handling_behavior(Bindings::NavigationHistoryBehavior b)
{
    // A history handling behavior is a NavigationHistoryBehavior that is either "push" or "replace",
    // i.e., that has been resolved away from any initial "auto" value.
    VERIFY(b != Bindings::NavigationHistoryBehavior::Auto);

    switch (b) {
    case Bindings::NavigationHistoryBehavior::Push:
        return HistoryHandlingBehavior::Push;
    case Bindings::NavigationHistoryBehavior::Replace:
        return HistoryHandlingBehavior::Replace;
    case Bindings::NavigationHistoryBehavior::Auto:
        VERIFY_NOT_REACHED();
    };
    VERIFY_NOT_REACHED();
}

void web_html_session_history_entry_ref(SessionHistoryEntry* entry)
{
    entry->ref();
}

void web_html_session_history_entry_unref(SessionHistoryEntry* entry)
{
    entry->unref();
}

FlatPtr web_html_session_history_entry_navigation_api_key(SessionHistoryEntry* entry)
{
    return entry->navigation_api_key().raw_identity();
}

FlatPtr web_html_session_history_entry_navigation_api_id(SessionHistoryEntry* entry)
{
    return entry->navigation_api_id().raw_identity();
}

URL::FFI::RustUrl web_html_session_history_entry_url(SessionHistoryEntry* entry)
{
    return entry->url().to_rust();
}

i32 web_html_session_history_entry_step(SessionHistoryEntry* entry)
{
    return entry->step().get<int>();
}

size_t web_html_session_history_entry_navigation_api_state(SessionHistoryEntry* entry, u8 const** data)
{
    auto bytes = entry->navigation_api_state().data.bytes();
    *data = bytes.data();
    return bytes.size();
}

void web_html_session_history_entry_set_navigation_api_state(SessionHistoryEntry* entry, ReadonlyBytes state)
{
    entry->set_navigation_api_state(storage_serialization_record_from(state));
}

bool web_html_session_history_entry_document_is(SessionHistoryEntry* entry, DOM::Document* document)
{
    return entry->document_state()->document_id() == document->unique_id();
}

bool web_html_session_history_entry_request_referrer_policy_hides_url(SessionHistoryEntry* entry)
{
    auto policy = entry->document_state()->request_referrer_policy();
    return policy == ReferrerPolicy::ReferrerPolicy::NoReferrer || policy == ReferrerPolicy::ReferrerPolicy::Origin;
}

bool web_html_session_history_entry_origin_is_same_origin_with(SessionHistoryEntry* entry, DOM::Document* document)
{
    auto origin = entry->document_state()->origin();
    return origin.has_value() && origin->is_same_origin(document->origin());
}

void* web_html_window_navigation(Window* window)
{
    return window->navigation().ptr();
}

bool web_html_navigation_document_unload_counter_is_positive(DOM::Document* document)
{
    return document->unload_counter() > 0;
}

bool web_html_navigation_document_is_initial_about_blank(DOM::Document* document)
{
    return document->is_initial_about_blank();
}

bool web_html_navigation_is_too_deeply_nested_to_load(DOM::Document* document, URL::FFI::RustUrl const* url)
{
    return document->navigable()->is_too_deeply_nested_to_load(url_from_rust(url));
}

bool web_html_navigation_must_be_a_replace(DOM::Document* document, URL::FFI::RustUrl const* url)
{
    return navigation_must_be_a_replace(url_from_rust(url), *document);
}

bool web_html_navigation_can_have_its_url_rewritten(DOM::Document* document, URL::FFI::RustUrl const* url)
{
    return can_have_its_url_rewritten(document->url(), url_from_rust(url));
}

JSCompletion web_html_navigation_navigate(void* realm, DOM::Document* document, URL::FFI::RustUrl const* url, u8 history_handling, ReadonlyBytes navigation_api_state, NavigationAPIMethodTracker* api_method_tracker)
{
    auto result = document->navigable()->navigate({
        .url = url_from_rust(url),
        .source_document = *document,
        .history_handling = static_cast<Bindings::NavigationHistoryBehavior>(history_handling),
        .navigation_api_state = storage_serialization_record_from(navigation_api_state),
        .api_method_tracker = api_method_tracker,
    });
    if (result.is_error()) {
        auto& js_realm = *static_cast<JS::Realm*>(realm);
        auto completion = WebIDL::exception_to_throw_completion(js_realm.vm(), js_realm, result.release_error());
        return JS::HostABI::throw_completion_to_abi(completion.value());
    }
    return JS::HostABI::normal_completion_to_abi(JS::HostABI::value_to_abi(JS::js_undefined()));
}

void web_html_navigation_reload(DOM::Document* document, ReadonlyBytes navigation_api_state, NavigationAPIMethodTracker* api_method_tracker)
{
    document->navigable()->reload(storage_serialization_record_from(navigation_api_state), UserNavigationInvolvement::None, api_method_tracker);
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#performing-a-navigation-api-traversal
void web_html_navigation_request_traversal(void* navigation, DOM::Document* document, FlatPtr key, NavigationAPIMethodTracker* api_method_tracker)
{
    // 9. Let navigable be document's node navigable.
    auto navigable = document->navigable();

    // 10. Let traversable be navigable's traversable navigable.
    // 11. Let sourceSnapshotParams be the result of snapshotting source snapshot params given document.
    auto source_snapshot_params = snapshot_source_snapshot_params(document);

    // 12. Append the following session history traversal steps to traversable:
    // NB: The UI process runs these steps. This process rejects apiMethodTracker's finished promise when they say to.
    auto& navigation_cell = *static_cast<Bindings::RustInterfaceCell*>(navigation);
    auto on_rejected = GC::create_function(GC::Heap::the(), GC::captures(navigation_cell, *api_method_tracker), [](Bindings::RustInterfaceCell& navigation, NavigationAPIMethodTracker& api_method_tracker) {
        web_rust_navigation_traversal_rejected(vm_abi(), &navigation, &api_method_tracker);
    });
    auto on_apply_history_step_complete = GC::create_function<void(HistoryStepResult)>(GC::Heap::the(), GC::captures(navigation_cell, *api_method_tracker), [](Bindings::RustInterfaceCell& navigation, NavigationAPIMethodTracker& api_method_tracker, HistoryStepResult result) {
        web_rust_navigation_traversal_completed(vm_abi(), &navigation, &api_method_tracker, to_underlying(result));
    });

    // 4. Let result be the result of applying the traverse history step given by targetSHE's step to traversable,
    //    given sourceSnapshotParams, navigable, and "none".
    navigable->page().history_executor().request_history_operation(
        NavigationAPITraverseHistoryOperationParameters {
            .navigable_id = navigable->id(),
            .key = Utf16String::from_raw(key),
            .source_snapshot_params = create_navigation_source_snapshot(*source_snapshot_params),
            .user_involvement = UserNavigationInvolvement::None,
        },
        {
            .on_apply_history_step_complete = on_apply_history_step_complete,
            .on_navigation_api_traversal_rejected = on_rejected,
        });
}

void web_html_navigation_revoke_history_operation(Window* window, u64 namespace_id, u64 local_id)
{
    window->page().history_executor().revoke_history_operation(CrossProcessId { .namespace_id = namespace_id, .local_id = local_id });
}

void web_html_navigation_resume_traverse(Window* window, i32 target_step, u8 user_involvement, u64* namespace_id, u64* local_id)
{
    auto navigable = window->navigable();
    auto operation_id = navigable->page().history_executor().request_history_operation(ResumeTraverseHistoryOperationParameters {
        .navigable_id = navigable->id(),
        .target_step = target_step,
        .user_involvement = static_cast<UserNavigationInvolvement>(user_involvement),
    });
    *namespace_id = operation_id.namespace_id;
    *local_id = operation_id.local_id;
}

void web_html_navigation_perform_url_and_history_update_steps(DOM::Document* document, URL::FFI::RustUrl const* url, bool has_serialized_data, ReadonlyBytes serialized_data, bool is_push)
{
    Optional<StorageSerializationRecord> serialized;
    if (has_serialized_data)
        serialized = storage_serialization_record_from(serialized_data);
    perform_url_and_history_update_steps(*document, url_from_rust(url), move(serialized), is_push ? HistoryHandlingBehavior::Push : HistoryHandlingBehavior::Replace);
}

SessionHistoryEntry* web_html_navigation_active_session_history_entry(Window* window)
{
    return window->navigable()->active_session_history_entry().ptr();
}

bool web_html_navigation_navigable_is_top_level_traversable(Window* window)
{
    return window->navigable()->is_top_level_traversable();
}

bool web_html_navigation_has_history_action_activation(Window* window)
{
    return window->has_history_action_activation();
}

void web_html_navigation_consume_history_action_user_activation(Window* window)
{
    window->consume_history_action_user_activation();
}

bool web_html_navigation_is_same_origin_domain_with_element_document(DOM::Document* document, DOM::Element* element)
{
    return element->document().origin().is_same_origin_domain(document->origin());
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#abort-a-navigateevent
void web_html_navigation_fire_navigateerror(JS::Realm* realm, DOM::EventTarget* navigation, JSValue reason)
{
    // 4. Let errorInfo be the result of extracting error information from reason.
    auto error_info = extract_error_information(realm->vm(), JS::HostABI::value_from_abi(reason));

    // 6. Fire an event named navigateerror at navigation using ErrorEvent, with additional attributes initialized
    //    according to errorInfo.
    navigation->dispatch_event(create_error_event(*realm, EventNames::navigateerror, {}, error_info));
}

void web_html_navigation_report_navigation_api_state_update(DOM::Document* document, SessionHistoryEntry* entry)
{
    auto navigable = document->navigable();
    if (!navigable)
        return;

    navigable->page().client().page_did_update_session_history_entry_navigation_api_state(navigable->id(), session_history_entry_identity(*entry), entry->navigation_api_state());
}

void web_html_navigation_inform_the_navigation_api_about_aborting_navigation(DOM::Document* document)
{
    document->navigable()->inform_the_navigation_api_about_aborting_navigation();
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#process-scroll-behavior
void web_html_navigation_restore_scroll_position_data(Window* window)
{
    // 3. If event's navigationType was initialized to "traverse", then restore scroll position data given event's
    //    relevant global object's navigable's active session history entry.
    if (auto navigable = window->navigable()) {
        if (auto entry = navigable->active_session_history_entry())
            navigable->restore_scroll_position_data(*entry);
    }
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#process-scroll-behavior
void web_html_navigation_scroll_to_the_fragment(Window* window)
{
    // 4. Otherwise:
    // 1. Let document be event's relevant global object's associated Document.
    auto& document = window->associated_document();

    // 2. If document's indicated part is null, then scroll to the beginning of the document given document. [CSSOMVIEW]
    auto indicated_part = document.determine_the_indicated_part();
    if (indicated_part.has<DOM::Element*>() && indicated_part.get<DOM::Element*>() == nullptr) {
        // INTEROP: Other browsers also clear the document's target element here, as scrolling to the fragment
        //          does when the indicated part is null.
        document.set_target_element(nullptr);
        document.scroll_to_the_beginning_of_the_document();
    }

    // 3. Otherwise, scroll to the fragment given document.
    else {
        // FIXME: This will re-determine the indicated part. Can we avoid this extra work?
        document.scroll_to_the_fragment();
    }
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#potentially-reset-the-focus
void web_html_navigation_reset_the_focus(Window* window)
{
    // 7. Let document be event's relevant global object's associated Document.
    auto& document = window->associated_document();

    // 8. FIXME: Let focusTarget be the autofocus delegate for document.
    GC::Ptr<DOM::Node> focus_target = nullptr;

    // 9. If focusTarget is null, then set focusTarget to document's body element.
    if (focus_target == nullptr)
        focus_target = document.body();

    // 10. If focusTarget is null, then set focusTarget to document's document element.
    if (focus_target == nullptr)
        focus_target = document.document_element();

    // 11. Run the focusing steps for focusTarget, with document's viewport as the fallback target.
    run_focusing_steps(focus_target, &document);

    // FIXME: 12. Move the sequential focus navigation starting point to focusTarget.
}

}
