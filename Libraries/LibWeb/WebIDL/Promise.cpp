/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Function.h>
#include <LibGC/Function.h>
#include <LibGC/Heap.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/Realm.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/WebIDL/ExceptionOrUtils.h>
#include <LibWeb/WebIDL/Promise.h>

namespace Web::WebIDL {

// NB: The Rust bindings perform the promise operations, in Libraries/LibWeb/Bindings/Rust/src/webidl/promise.rs.
extern "C" {
Promise* web_webidl_create_promise(JS::VM&, JS::Realm&);
Promise* web_webidl_create_resolved_promise(JS::VM&, JS::Realm&, JSValue value);
Promise* web_webidl_create_rejected_promise(JS::VM&, JS::Realm&, JSValue reason);
void web_webidl_resolve_promise(JS::VM&, Promise const&, JSValue value);
void web_webidl_reject_promise(JS::VM&, Promise const&, JSValue reason);
void web_webidl_mark_promise_as_handled(JS::VM&, Promise const&);
Promise* web_webidl_get_promise_for_wait_for_all(JS::VM&, JS::Realm&, Promise* const* promises, size_t promise_count);
void web_webidl_wait_for_all(JS::VM&, JS::Realm&, Promise* const* promises, size_t promise_count, GC::Function<void()>* success_steps, GC::Function<void()>* failure_steps);
Promise* web_webidl_react_to_promise(JS::VM&, Promise const&, ReactionSteps* on_fulfilled, ReactionSteps* on_rejected);

// Called by Libraries/LibWeb/Bindings/Rust/src/webidl/promise.rs.
bool web_webidl_run_reaction_steps(ReactionSteps&, JS::Realm&, JSValue value, JSValue* result);

// Called by Libraries/LibWeb/Bindings/Rust/src/bindings/promise.rs.
void web_webidl_run_wait_for_all_steps(GC::Function<void()>& steps);
}

// https://webidl.spec.whatwg.org/#a-new-promise
GC::Ref<Promise> create_promise(JS::Realm& realm)
{
    return *web_webidl_create_promise(JS::VM::the(), realm);
}

GC::Ref<Promise> create_promise_for(HTML::EnvironmentSettingsObject& settings_object)
{
    return create_promise(settings_object.realm());
}

GC::Ref<Promise> create_promise_for(JS::Object const& object)
{
    return create_promise(HTML::relevant_realm(object));
}

GC::Ref<Promise> create_promise_for(DOM::Node const& node)
{
    return create_promise(HTML::relevant_realm(node));
}

GC::Ref<Promise> create_promise_for(HTML::Window const& window)
{
    return create_promise(HTML::relevant_realm(window));
}

// https://webidl.spec.whatwg.org/#a-promise-resolved-with
GC::Ref<Promise> create_resolved_promise(JS::Realm& realm, JS::Value value)
{
    return *web_webidl_create_resolved_promise(JS::VM::the(), realm, JS::HostABI::value_to_abi(value));
}

GC::Ref<Promise> create_resolved_promise_for(JS::Object const& object, JS::Value value)
{
    return create_resolved_promise(HTML::relevant_realm(object), value);
}

GC::Ref<Promise> create_resolved_promise_for(DOM::Node const& node, JS::Value value)
{
    return create_resolved_promise(HTML::relevant_realm(node), value);
}

GC::Ref<Promise> create_resolved_promise_for(HTML::Window const& window, JS::Value value)
{
    return create_resolved_promise(HTML::relevant_realm(window), value);
}

// https://webidl.spec.whatwg.org/#a-promise-rejected-with
GC::Ref<Promise> create_rejected_promise(JS::Realm& realm, JS::Value reason)
{
    return *web_webidl_create_rejected_promise(JS::VM::the(), realm, JS::HostABI::value_to_abi(reason));
}

GC::Ref<Promise> create_rejected_promise(JS::Realm& realm, GC::Ref<DOMException> exception)
{
    return create_rejected_promise(realm, Web::throw_completion(realm, exception).value());
}

GC::Ref<Promise> create_rejected_promise_for(HTML::EnvironmentSettingsObject& settings_object, JS::Value reason)
{
    return create_rejected_promise(settings_object.realm(), reason);
}

GC::Ref<Promise> create_rejected_promise_for(HTML::EnvironmentSettingsObject& settings_object, GC::Ref<DOMException> exception)
{
    return create_rejected_promise(settings_object.realm(), exception);
}

GC::Ref<Promise> create_rejected_promise_for(JS::Object const& object, JS::Value reason)
{
    return create_rejected_promise(HTML::relevant_realm(object), reason);
}

GC::Ref<Promise> create_rejected_promise_for(JS::Object const& object, GC::Ref<DOMException> exception)
{
    return create_rejected_promise(HTML::relevant_realm(object), exception);
}

JS::Realm& promise_realm(Promise const& promise)
{
    return HTML::relevant_realm(*promise.promise());
}

// https://webidl.spec.whatwg.org/#resolve
void resolve_promise(JS::Realm&, Promise const& promise, JS::Value value)
{
    web_webidl_resolve_promise(JS::VM::the(), promise, JS::HostABI::value_to_abi(value));
}

void resolve_promise(Promise const& promise, JS::Value value)
{
    resolve_promise(promise_realm(promise), promise, value);
}

// https://webidl.spec.whatwg.org/#reject
void reject_promise(JS::Realm&, Promise const& promise, JS::Value reason)
{
    web_webidl_reject_promise(JS::VM::the(), promise, JS::HostABI::value_to_abi(reason));
}

void reject_promise(JS::Realm& realm, Promise const& promise, GC::Ref<DOMException> exception)
{
    reject_promise(realm, promise, Web::throw_completion(realm, exception).value());
}

void reject_promise(Promise const& promise, JS::Value reason)
{
    reject_promise(promise_realm(promise), promise, reason);
}

void reject_promise(Promise const& promise, GC::Ref<DOMException> exception)
{
    auto& realm = promise_realm(promise);
    reject_promise(realm, promise, Web::throw_completion(realm, exception).value());
}

// https://webidl.spec.whatwg.org/#dfn-perform-steps-once-promise-is-settled
GC::Ref<Promise> react_to_promise(Promise const& promise, GC::Ptr<ReactionSteps> on_fulfilled_callback, GC::Ptr<ReactionSteps> on_rejected_callback)
{
    return *web_webidl_react_to_promise(JS::VM::the(), promise, on_fulfilled_callback.ptr(), on_rejected_callback.ptr());
}

// Performs the reaction steps given the value, for the Rust bindings, which writes the result or the value that the
// steps threw if this returns false.
bool web_webidl_run_reaction_steps(ReactionSteps& steps, JS::Realm& realm, JSValue value, JSValue* result)
{
    auto completion = WebIDL::throw_dom_exception_if_needed(realm.vm(), realm, [&] { return steps.function()(JS::HostABI::value_from_abi(value)); });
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
    web_webidl_mark_promise_as_handled(JS::VM::the(), promise);
}

// https://webidl.spec.whatwg.org/#wait-for-all
void wait_for_all(JS::Realm& realm, ReadonlySpan<GC::Ref<Promise>> promises, GC::Ref<GC::Function<void()>> success_steps, GC::Ref<GC::Function<void()>> failure_steps)
{
    static_assert(sizeof(GC::Ref<Promise>) == sizeof(Promise*));
    web_webidl_wait_for_all(JS::VM::the(), realm, reinterpret_cast<Promise* const*>(promises.data()), promises.size(), success_steps.ptr(), failure_steps.ptr());
}

void web_webidl_run_wait_for_all_steps(GC::Function<void()>& steps)
{
    steps.function()();
}

// https://webidl.spec.whatwg.org/#waiting-for-all-promise
GC::Ref<Promise> get_promise_for_wait_for_all(JS::Realm& realm, ReadonlySpan<GC::Ref<Promise>> promises)
{
    static_assert(sizeof(GC::Ref<Promise>) == sizeof(Promise*));
    return *web_webidl_get_promise_for_wait_for_all(JS::VM::the(), realm, reinterpret_cast<Promise* const*>(promises.data()), promises.size());
}

GC::Ref<Promise> create_rejected_promise_from_exception(JS::Realm& realm, Exception exception)
{
    // Simple Web IDL exceptions are materialized through VM::throw_completion(),
    // which uses the VM's current realm. Ensure cross-realm callers still get
    // the exception object in the realm that owns the promise.
    HTML::TemporaryExecutionContext execution_context { realm };
    auto throw_completion = WebIDL::exception_to_throw_completion(realm.vm(), realm, move(exception));
    return WebIDL::create_rejected_promise(realm, throw_completion.value());
}

void reject_promise_with_exception(JS::Realm& realm, Promise const& promise, Exception exception)
{
    HTML::TemporaryExecutionContext execution_context { realm };
    auto throw_completion = WebIDL::exception_to_throw_completion(realm.vm(), realm, move(exception));
    WebIDL::reject_promise(realm, promise, throw_completion.value());
}

void reject_promise_with_exception(Promise const& promise, Exception exception)
{
    auto& realm = promise_realm(promise);
    reject_promise_with_exception(realm, promise, move(exception));
}

}
