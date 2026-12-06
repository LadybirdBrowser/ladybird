/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, networkException <networkexception@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibJS/Forward.h>
#include <LibJS/Runtime/PromiseCapability.h>
#include <LibJS/Runtime/Value.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/WebIDL/ExceptionOr.h>

namespace Web::Bindings {

enum class InterfaceName : u16;
class RustInterfaceCell;

}

namespace Web::WebIDL {

using ReactionSteps = GC::Function<WebIDL::ExceptionOr<JS::Value>(JS::Value)>;

// https://webidl.spec.whatwg.org/#es-promise
using Promise = JS::PromiseCapability;

WEB_API GC::Ref<Promise> create_promise(JS::Realm&);
WEB_API GC::Ref<Promise> create_promise_for(HTML::EnvironmentSettingsObject&);
WEB_API GC::Ref<Promise> create_promise_for(DOM::Node const&);
WEB_API GC::Ref<Promise> create_promise_for(HTML::Window const&);
WEB_API GC::Ref<Promise> create_resolved_promise(JS::Realm&);
WEB_API GC::Ref<Promise> create_resolved_promise(JS::Realm&, GC::Ref<Bindings::Wrappable>);
WEB_API GC::Ref<Promise> create_resolved_promise_for(DOM::Node const&);
WEB_API GC::Ref<Promise> create_rejected_promise(JS::Realm&, GC::Ref<DOMException>);
WEB_API GC::Ref<Promise> create_rejected_promise(JS::Realm&, SimpleException);
WEB_API GC::Ref<Promise> create_rejected_promise_for(HTML::EnvironmentSettingsObject&, GC::Ref<DOMException>);
WEB_API JS::Realm& promise_realm(Promise const&);
WEB_API void resolve_promise(Promise const&);
WEB_API void resolve_promise(Promise const&, JS::Value);
// NB: Resolves the promise with a boolean, or with null.
WEB_API void resolve_promise_with_boolean(Promise const&, bool);
WEB_API void resolve_promise_with_null(Promise const&);
// NB: Resolves or rejects the promise with a string.
WEB_API void resolve_promise(Promise const&, Utf16String);
WEB_API void reject_promise(Promise const&, Utf16String);
// NB: Resolves the promise with the [[Promise]] of another promise.
WEB_API void resolve_promise(Promise const&, Promise const&);
// NB: Resolves the promise with the wrapper of the wrappable in the realm of the promise, or in the given realm.
WEB_API void resolve_promise(Promise const&, GC::Ref<Bindings::Wrappable>);
WEB_API void resolve_promise(JS::Realm& wrapper_realm, Promise const&, GC::Ref<Bindings::Wrappable>);
WEB_API void resolve_promise(JS::Realm& wrapper_realm, Promise const&, Bindings::InterfaceName, Bindings::RustInterfaceCell&);
// NB: Resolves the promise with a new array, created in the given realm, of the wrappers in that realm of objects of an
//     interface implemented in Rust, whose cells start at the given pointers.
WEB_API void resolve_promise(JS::Realm& wrapper_realm, Promise const&, Bindings::InterfaceName, ReadonlySpan<void*> cells);
WEB_API void reject_promise(JS::Realm&, Promise const&, GC::Ref<DOMException>);
WEB_API void reject_promise(Promise const&, JS::Value);
WEB_API void reject_promise(Promise const&, GC::Ref<DOMException>);
// NB: Rejects the promise with a new error of the simple exception's type, created in the realm of the promise, or in
//     the given realm.
WEB_API void reject_promise(Promise const&, SimpleException);
WEB_API void reject_promise(JS::Realm& error_realm, Promise const&, SimpleException);
// NB: Rejects the promise with a new InternalError of the current realm, which says that the operation is not
//     implemented.
WEB_API void reject_promise_with_not_implemented_error(Promise const&, Utf16String operation);
WEB_API GC::Ref<Promise> react_to_promise(Promise const&, GC::Ptr<ReactionSteps> on_fulfilled_callback, GC::Ptr<ReactionSteps> on_rejected_callback);
WEB_API GC::Ref<Promise> upon_fulfillment(Promise const&, GC::Ref<ReactionSteps>);
// NB: The steps take neither the value nor return one, so the promise this returns is fulfilled with undefined. Null
//     steps do nothing.
WEB_API GC::Ref<Promise> upon_fulfillment(Promise const&, GC::Ptr<GC::Function<void()>>);
WEB_API GC::Ref<Promise> upon_rejection(Promise const&, GC::Ref<ReactionSteps>);
WEB_API void mark_promise_as_handled(Promise const&);
// NB: The success steps and the failure steps of C++ take neither the results nor the reason.
WEB_API void wait_for_all(JS::Realm&, ReadonlySpan<GC::Ref<Promise>> promises, GC::Ref<GC::Function<void()>> success_steps, GC::Ref<GC::Function<void()>> failure_steps);
WEB_API GC::Ref<Promise> get_promise_for_wait_for_all(JS::Realm&, ReadonlySpan<GC::Ref<Promise>> promises);

// Non-spec, convenience methods.
WEB_API GC::Ref<Promise> create_rejected_promise_from_exception(JS::Realm&, Exception);
WEB_API void reject_promise_with_exception(JS::Realm&, Promise const&, Exception);
WEB_API void reject_promise_with_exception(Promise const&, Exception);

// NB: Resolves the promise with the wrapper of an object of an interface implemented in Rust in the given realm. The
//     implementation objects of C++ interfaces name their interface too, but are Bindings::Wrappables, which the
//     overload above takes.
template<typename T>
requires(IsBaseOf<Bindings::RustInterfaceCell, T> && requires { T::s_interface_name; })
void resolve_promise(JS::Realm& wrapper_realm, Promise const& promise, GC::Ref<T> object)
{
    resolve_promise(wrapper_realm, promise, T::s_interface_name, *object);
}

template<typename T>
requires(IsBaseOf<Bindings::RustInterfaceCell, T> && requires { T::s_interface_name; })
void resolve_promise(JS::Realm& wrapper_realm, Promise const& promise, ReadonlySpan<GC::Ref<T>> objects)
{
    static_assert(sizeof(GC::Ref<T>) == sizeof(void*));
    resolve_promise(wrapper_realm, promise, T::s_interface_name, ReadonlySpan<void*> { reinterpret_cast<void* const*>(objects.data()), objects.size() });
}

template<typename E>
requires(IsBaseOf<DOMException, E>)
GC::Ref<Promise> create_rejected_promise(JS::Realm& realm, GC::Ref<E> exception)
{
    return create_rejected_promise(realm, GC::Ref<DOMException> { exception });
}

template<typename E>
requires(IsBaseOf<DOMException, E>)
void reject_promise(JS::Realm& realm, Promise const& promise, GC::Ref<E> exception)
{
    reject_promise(realm, promise, GC::Ref<DOMException> { exception });
}

template<typename E>
requires(IsBaseOf<DOMException, E>)
void reject_promise(Promise const& promise, GC::Ref<E> exception)
{
    reject_promise(promise, GC::Ref<DOMException> { exception });
}

}
