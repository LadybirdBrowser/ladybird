/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Function.h>
#include <LibGC/Function.h>
#include <LibGC/Heap.h>
#include <LibJS/HostClassBuilder.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/WebIDL/ExceptionOrUtils.h>
#include <LibWeb/WebIDL/Promise.h>

namespace Web::WebIDL {

// NB: The Rust bindings perform the promise operations, in Libraries/LibWeb/Bindings/Rust/src/webidl/promise.rs.
extern "C" {
Promise* web_webidl_create_promise(JS::Realm&);
Promise* web_webidl_create_promise_resolved_with_undefined(HTML::EnvironmentSettingsObject&);
Promise* web_webidl_create_promise_rejected_with_dom_exception(HTML::EnvironmentSettingsObject&, GC::Cell* exception);
void web_webidl_resolve_promise(Promise const&, JSValue value);
void web_webidl_resolve_promise_with_undefined(Promise const&);
void web_webidl_resolve_promise_with_boolean(Promise const&, bool value);
void web_webidl_resolve_promise_with_null(Promise const&);
void web_webidl_reject_promise_with_not_implemented_error(Promise const&, FlatPtr operation);
void web_webidl_resolve_promise_with_rust_interface_objects(Promise const&, Bindings::InterfaceName, void* const* cells, size_t count);
void web_webidl_reject_promise(Promise const&, JSValue reason);
void web_webidl_resolve_promise_with_string(Promise const&, FlatPtr value);
void web_webidl_reject_promise_with_string(Promise const&, FlatPtr reason);
void web_webidl_mark_promise_as_handled(Promise const&);
Promise* web_webidl_get_promise_for_wait_for_all(Promise const& promise_of_realm, Promise* const* promises, size_t promise_count);
void web_webidl_wait_for_all(HTML::EnvironmentSettingsObject&, Promise* const* promises, size_t promise_count, GC::Function<void()>* success_steps, GC::Function<void()>* failure_steps);
Promise* web_webidl_react_to_promise(Promise const&, ReactionSteps* on_fulfilled, ReactionSteps* on_rejected);
void web_webidl_resolve_promise_with_promise(Promise const&, Promise const& value);
void web_webidl_resolve_promise_with_wrappable(JS::Realm*, Promise const&, GC::Cell* wrappable);
void web_webidl_resolve_promise_with_rust_interface_object(Promise const&, Bindings::InterfaceName, Bindings::RustInterfaceCell*);
Promise* web_webidl_create_promise_resolved_with_wrappable(HTML::EnvironmentSettingsObject&, GC::Cell* wrappable);
void web_webidl_reject_promise_with_dom_exception(HTML::EnvironmentSettingsObject*, Promise const&, GC::Cell* exception);
void web_webidl_reject_promise_with_simple_exception(HTML::EnvironmentSettingsObject*, Promise const&, SimpleExceptionType, FlatPtr message);
Promise* web_webidl_create_promise_rejected_with_simple_exception(HTML::EnvironmentSettingsObject&, SimpleExceptionType, FlatPtr message);
Promise* web_webidl_upon_fulfillment_with_undefined(Promise const&, GC::Function<void()>* steps);
Promise* web_webidl_react_to_promise_with_undefined(Promise const&, GC::Function<void()>& on_fulfilled, GC::Function<void()>& on_rejected);
void web_webidl_reject_promise_with_reason_of(Promise const&, Promise const& rejected_promise);
void web_webidl_reject_promise_with_pending_exception(Promise const&);

// Called by Libraries/LibWeb/Bindings/Rust/src/webidl/promise.rs.
bool web_webidl_run_reaction_steps(ReactionSteps&, JS::Realm&, JSValue value, JSValue* result);

// Called by Libraries/LibWeb/Bindings/Rust/src/webidl/promise.rs.
void web_webidl_run_fulfillment_steps(GC::Function<void()>& steps);

// Called by Libraries/LibWeb/Bindings/Rust/src/bindings/promise.rs.
void web_webidl_run_wait_for_all_steps(GC::Function<void()>& steps);
}

// https://webidl.spec.whatwg.org/#a-new-promise
GC::Ref<Promise> create_promise(JS::Realm& realm)
{
    return *web_webidl_create_promise(realm);
}

GC::Ref<Promise> create_promise_for(HTML::EnvironmentSettingsObject& settings_object)
{
    return create_promise(settings_object.realm());
}

GC::Ref<Promise> create_promise_for(DOM::Node const& node)
{
    return create_promise_for(HTML::relevant_settings_object(node));
}

GC::Ref<Promise> create_promise_for(HTML::Window const& window)
{
    return create_promise_for(HTML::relevant_settings_object(window));
}

// https://webidl.spec.whatwg.org/#a-promise-resolved-with
GC::Ref<Promise> create_resolved_promise_for(HTML::EnvironmentSettingsObject& settings_object)
{
    return *web_webidl_create_promise_resolved_with_undefined(settings_object);
}

GC::Ref<Promise> create_resolved_promise_for(HTML::EnvironmentSettingsObject& settings_object, GC::Ref<Bindings::Wrappable> wrappable)
{
    return *web_webidl_create_promise_resolved_with_wrappable(settings_object, static_cast<GC::Cell*>(wrappable.ptr()));
}

GC::Ref<Promise> create_resolved_promise_for(DOM::Node const& node)
{
    return create_resolved_promise_for(HTML::relevant_settings_object(node));
}

// https://webidl.spec.whatwg.org/#a-promise-rejected-with
GC::Ref<Promise> create_rejected_promise_for(HTML::EnvironmentSettingsObject& settings_object, GC::Ref<DOMException> exception)
{
    return *web_webidl_create_promise_rejected_with_dom_exception(settings_object, static_cast<GC::Cell*>(exception.ptr()));
}

GC::Ref<Promise> create_rejected_promise_for(HTML::EnvironmentSettingsObject& settings_object, SimpleException exception)
{
    return *web_webidl_create_promise_rejected_with_simple_exception(settings_object, exception.type, move(exception.message).into_raw());
}

HTML::EnvironmentSettingsObject& promise_relevant_settings_object(Promise const& promise)
{
    return HTML::relevant_settings_object(*promise.promise());
}

// https://webidl.spec.whatwg.org/#resolve
void resolve_promise(Promise const& promise)
{
    web_webidl_resolve_promise_with_undefined(promise);
}

void resolve_promise(Promise const& promise, JS::Value value)
{
    web_webidl_resolve_promise(promise, JS::HostABI::value_to_abi(value));
}

void resolve_promise_with_boolean(Promise const& promise, bool value)
{
    web_webidl_resolve_promise_with_boolean(promise, value);
}

void resolve_promise_with_null(Promise const& promise)
{
    web_webidl_resolve_promise_with_null(promise);
}

void resolve_promise(Promise const& promise, Utf16String value)
{
    web_webidl_resolve_promise_with_string(promise, move(value).into_raw());
}

void reject_promise(Promise const& promise, Utf16String reason)
{
    web_webidl_reject_promise_with_string(promise, move(reason).into_raw());
}

void resolve_promise(Promise const& promise, Promise const& value)
{
    web_webidl_resolve_promise_with_promise(promise, value);
}

void resolve_promise(Promise const& promise, GC::Ref<Bindings::Wrappable> wrappable)
{
    web_webidl_resolve_promise_with_wrappable(nullptr, promise, static_cast<GC::Cell*>(wrappable.ptr()));
}

void resolve_promise(JS::Realm& wrapper_realm, Promise const& promise, GC::Ref<Bindings::Wrappable> wrappable)
{
    web_webidl_resolve_promise_with_wrappable(&wrapper_realm, promise, static_cast<GC::Cell*>(wrappable.ptr()));
}

void resolve_promise(Promise const& promise, Bindings::InterfaceName interface_name, Bindings::RustInterfaceCell& object)
{
    web_webidl_resolve_promise_with_rust_interface_object(promise, interface_name, &object);
}

void resolve_promise(Promise const& promise, Bindings::InterfaceName interface_name, ReadonlySpan<void*> cells)
{
    web_webidl_resolve_promise_with_rust_interface_objects(promise, interface_name, cells.data(), cells.size());
}

// https://webidl.spec.whatwg.org/#reject
void reject_promise(HTML::EnvironmentSettingsObject& settings_object, Promise const& promise, GC::Ref<DOMException> exception)
{
    web_webidl_reject_promise_with_dom_exception(&settings_object, promise, static_cast<GC::Cell*>(exception.ptr()));
}

void reject_promise(Promise const& promise, JS::Value reason)
{
    web_webidl_reject_promise(promise, JS::HostABI::value_to_abi(reason));
}

void reject_promise(Promise const& promise, GC::Ref<DOMException> exception)
{
    web_webidl_reject_promise_with_dom_exception(nullptr, promise, static_cast<GC::Cell*>(exception.ptr()));
}

void reject_promise(Promise const& promise, SimpleException exception)
{
    web_webidl_reject_promise_with_simple_exception(nullptr, promise, exception.type, move(exception.message).into_raw());
}

void reject_promise(HTML::EnvironmentSettingsObject& settings_object, Promise const& promise, SimpleException exception)
{
    web_webidl_reject_promise_with_simple_exception(&settings_object, promise, exception.type, move(exception.message).into_raw());
}

void reject_promise_with_not_implemented_error(Promise const& promise, Utf16String operation)
{
    web_webidl_reject_promise_with_not_implemented_error(promise, move(operation).into_raw());
}

// https://webidl.spec.whatwg.org/#dfn-perform-steps-once-promise-is-settled
GC::Ref<Promise> react_to_promise(Promise const& promise, GC::Ptr<ReactionSteps> on_fulfilled_callback, GC::Ptr<ReactionSteps> on_rejected_callback)
{
    return *web_webidl_react_to_promise(promise, on_fulfilled_callback.ptr(), on_rejected_callback.ptr());
}

// Performs the reaction steps given the value, for the Rust bindings, which writes the result or the value that the
// steps threw if this returns false.
bool web_webidl_run_reaction_steps(ReactionSteps& steps, JS::Realm& realm, JSValue value, JSValue* result)
{
    auto completion = WebIDL::throw_dom_exception_if_needed(realm, [&] { return steps.function()(JS::HostABI::value_from_abi(value)); });
    if (completion.is_error()) {
        *result = JS::HostABI::value_to_abi(completion.release_error().value());
        return false;
    }
    *result = JS::HostABI::value_to_abi(completion.release_value());
    return true;
}

// https://webidl.spec.whatwg.org/#upon-fulfillment
GC::Ref<Promise> upon_fulfillment(Promise const& promise, GC::Ref<ReactionSteps> steps)
{
    // 1. Return the result of reacting to promise:
    return react_to_promise(promise,
        // - If promise was fulfilled with value v, then:
        // 1. Perform steps with v.
        steps,
        {});
}

GC::Ref<Promise> upon_fulfillment(Promise const& promise, GC::Ptr<GC::Function<void()>> steps)
{
    return *web_webidl_upon_fulfillment_with_undefined(promise, steps.ptr());
}

GC::Ref<Promise> react_to_promise(Promise const& promise, GC::Ref<GC::Function<void()>> on_fulfilled_steps, GC::Ref<GC::Function<void()>> on_rejected_steps)
{
    return *web_webidl_react_to_promise_with_undefined(promise, on_fulfilled_steps, on_rejected_steps);
}

void reject_promise_with_reason_of(Promise const& promise, Promise const& rejected_promise)
{
    web_webidl_reject_promise_with_reason_of(promise, rejected_promise);
}

void web_webidl_run_fulfillment_steps(GC::Function<void()>& steps)
{
    steps.function()();
}

// https://webidl.spec.whatwg.org/#upon-rejection
GC::Ref<Promise> upon_rejection(Promise const& promise, GC::Ref<ReactionSteps> steps)
{
    // 1. Return the result of reacting to promise:
    return react_to_promise(promise, {},
        // - If promise was rejected with reason r, then:
        // 1. Perform steps with r.
        steps);
}

// https://webidl.spec.whatwg.org/#mark-a-promise-as-handled
void mark_promise_as_handled(Promise const& promise)
{
    web_webidl_mark_promise_as_handled(promise);
}

// https://webidl.spec.whatwg.org/#wait-for-all
void wait_for_all(HTML::EnvironmentSettingsObject& settings_object, ReadonlySpan<GC::Ref<Promise>> promises, GC::Ref<GC::Function<void()>> success_steps, GC::Ref<GC::Function<void()>> failure_steps)
{
    static_assert(sizeof(GC::Ref<Promise>) == sizeof(Promise*));
    web_webidl_wait_for_all(settings_object, reinterpret_cast<Promise* const*>(promises.data()), promises.size(), success_steps.ptr(), failure_steps.ptr());
}

void web_webidl_run_wait_for_all_steps(GC::Function<void()>& steps)
{
    steps.function()();
}

// https://webidl.spec.whatwg.org/#waiting-for-all-promise
GC::Ref<Promise> get_promise_for_wait_for_all(Promise const& promise_of_realm, ReadonlySpan<GC::Ref<Promise>> promises)
{
    static_assert(sizeof(GC::Ref<Promise>) == sizeof(Promise*));
    return *web_webidl_get_promise_for_wait_for_all(promise_of_realm, reinterpret_cast<Promise* const*>(promises.data()), promises.size());
}

GC::Ref<Promise> create_rejected_promise_from_exception(HTML::EnvironmentSettingsObject& settings_object, Exception exception)
{
    // NB: The exception object is created in the realm that owns the promise, which is also the current realm while
    //     the promise is rejected.
    HTML::TemporaryExecutionContext execution_context { settings_object };
    return exception.visit(
        [&](SimpleException& exception) { return create_rejected_promise_for(settings_object, move(exception)); },
        [&](GC::Ref<DOMException> exception) { return create_rejected_promise_for(settings_object, exception); },
        [&](PendingJavaScriptException) {
            auto promise = create_promise_for(settings_object);
            web_webidl_reject_promise_with_pending_exception(promise);
            return promise;
        });
}

void reject_promise_with_exception(HTML::EnvironmentSettingsObject& settings_object, Promise const& promise, Exception exception)
{
    HTML::TemporaryExecutionContext execution_context { settings_object };
    exception.visit(
        [&](SimpleException& exception) { reject_promise(settings_object, promise, move(exception)); },
        [&](GC::Ref<DOMException> exception) { reject_promise(settings_object, promise, exception); },
        [&](PendingJavaScriptException) { web_webidl_reject_promise_with_pending_exception(promise); });
}

void reject_promise_with_exception(Promise const& promise, Exception exception)
{
    // NB: The errors are created in the realm of the promise, which is also the current realm while the promise is
    //     rejected.
    HTML::TemporaryExecutionContext execution_context { promise_relevant_settings_object(promise) };
    exception.visit(
        [&](SimpleException& exception) { reject_promise(promise, move(exception)); },
        [&](GC::Ref<DOMException> exception) { reject_promise(promise, exception); },
        [&](PendingJavaScriptException) { web_webidl_reject_promise_with_pending_exception(promise); });
}

}
