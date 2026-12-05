/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Function.h>
#include <AK/TypeCasts.h>
#include <LibGC/Function.h>
#include <LibGC/Heap.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/PromiseCapability.h>
#include <LibJS/Runtime/Realm.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/ExceptionReporter.h>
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
Promise* web_webidl_react_to_promise(JS::VM&, Promise const&, ReactionSteps* on_fulfilled, ReactionSteps* on_rejected);

// Called by Libraries/LibWeb/Bindings/Rust/src/webidl/promise.rs.
bool web_webidl_run_reaction_steps(ReactionSteps&, JS::Realm&, JSValue value, JSValue* result);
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

struct WaitForAllResults : JS::Cell {
    GC_CELL(WaitForAllResults, JS::Cell);
    GC_DECLARE_ALLOCATOR(WaitForAllResults);

    WaitForAllResults(GC::Ref<GC::Function<void(Vector<JS::Value> const&)>> s, size_t t)
        : success_steps(s)
        , total(t)
    {
        // 8. Let result be a list containing total null values.
        result.ensure_capacity(total);
        for (size_t i = 0; i < total; ++i)
            result.unchecked_append(JS::js_null());
    }

    virtual void visit_edges(JS::Cell::Visitor& visitor) override
    {
        Base::visit_edges(visitor);
        visitor.visit(success_steps);
        visitor.visit(result);
    }

    GC::Ref<GC::Function<void(Vector<JS::Value> const&)>> success_steps;
    Vector<JS::Value> result;
    size_t total = 0;
    size_t fulfilled_count = 0;
};

GC_DEFINE_ALLOCATOR(WaitForAllResults);

// https://webidl.spec.whatwg.org/#wait-for-all
void wait_for_all(JS::Realm& realm, ReadonlySpan<GC::Ref<Promise>> promises, GC::Ref<GC::Function<void(Vector<JS::Value> const&)>> success_steps, GC::Ref<GC::Function<void(JS::Value)>> failure_steps)
{
    // FIXME: Fix spec typo, fullfilled --> fulfilled
    // 1. Let fullfilledCount be 0.
    // Handled later in WaitForAllResults

    // 2. Let rejected be false.
    auto rejected = false;

    // 3. Let rejectionHandlerSteps be the following steps given arg:
    auto rejection_handler_steps = GC::create_function(realm.heap(), GC::captures(rejected, failure_steps), [](bool& rejected, GC::Ref<GC::Function<void(JS::Value)>>& failure_steps, JS::VM& vm) -> JS::ThrowCompletionOr<JS::Value> {
        // 1. If rejected is true, abort these steps.
        if (rejected)
            return JS::js_undefined();

        // 2. Set rejected to true.
        rejected = true;

        // 3. Perform failureSteps given arg.
        failure_steps->function()(vm.argument(0));

        return JS::js_undefined();
    });

    // 4. Let rejectionHandler be CreateBuiltinFunction(rejectionHandlerSteps, 1, "", « »):
    auto rejection_handler = JS::NativeFunction::create(realm, rejection_handler_steps, 1);

    // 5. Let total be promises’s size.
    auto total = promises.size();

    // 6. If total is 0, then:
    if (total == 0) {
        // 1. Queue a microtask to perform successSteps given « ».
        HTML::queue_a_microtask(nullptr, GC::create_function(GC::Heap::the(), GC::captures(success_steps), [](auto& success_steps) {
            success_steps->function()({});
        }));

        // 2. Return.
        return;
    }

    // 7. Let index be 0.
    auto index = 0;

    // 8. Let result be a list containing total null values.
    // Handled in WaitForAllResults

    auto results = GC::Heap::the().allocate<WaitForAllResults>(success_steps, total);

    // 9. For each promise of promises:
    for (auto promise : promises) {
        // 1. Let promiseIndex be index.
        auto promise_index = index;

        // FIXME: This should be fulfillmentHandlerSteps
        // 2. Let fulfillmentHandler be the following steps given arg:
        auto fulfillment_handler_steps = GC::create_function(realm.heap(), GC::captures(results, promise_index), [](GC::Ref<WaitForAllResults>& results, int& promise_index, JS::VM& vm) -> JS::ThrowCompletionOr<JS::Value> {
            auto arg = vm.argument(0);

            // 1. Set result[promiseIndex] to arg.
            results->result[promise_index] = arg;

            // 2. Set fullfilledCount to fullfilledCount + 1.
            ++results->fulfilled_count;

            // 3. If fullfilledCount equals total, then perform successSteps given result.
            if (results->fulfilled_count == results->total)
                results->success_steps->function()(results->result);

            return JS::js_undefined();
        });

        // 3. Let fulfillmentHandler be CreateBuiltinFunction(fulfillmentHandler, 1, "", « »):
        auto fulfillment_handler = JS::NativeFunction::create(realm, fulfillment_handler_steps, 1);

        // 4. Perform PerformPromiseThen(promise, fulfillmentHandler, rejectionHandler).
        static_cast<JS::Promise&>(*promise->promise()).perform_then(fulfillment_handler, rejection_handler, nullptr);

        // 5. Set index to index + 1.
        ++index;
    }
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
