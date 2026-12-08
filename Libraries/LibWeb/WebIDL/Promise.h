/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, networkException <networkexception@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Cell.h>
#include <LibGC/Function.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/WebIDL/ExceptionOr.h>

namespace Web::Bindings {

enum class InterfaceName : u16;
class RustInterfaceCell;

}

namespace Web::WebIDL {

// https://webidl.spec.whatwg.org/#idl-promise
// NB: A promise is a PromiseCapability record of the JavaScript engine, which the Rust bindings create, settle and react
//     to, see Libraries/LibWeb/Bindings/Rust/src/bindings/promise.rs. C++ names it through this type, and hands it to
//     the functions below.
class Promise final : public GC::ForeignCell {
};

// NB: The reaction steps of C++ take neither the value nor the reason. They return a promise, whose [[Promise]] the
//     promise that react_to_promise() returns is resolved with, or throw, which rejects that promise.
using ReactionSteps = GC::Function<WebIDL::ExceptionOr<GC::Ref<Promise>>()>;

// NB: The [[PromiseState]] of the [[Promise]] of a promise.
enum class PromiseState : u8 {
    Pending,
    Fulfilled,
    Rejected,
};

WEB_API GC::Ref<Promise> create_promise_for(HTML::EnvironmentSettingsObject&);
WEB_API GC::Ref<Promise> create_promise_for(DOM::Node const&);
WEB_API GC::Ref<Promise> create_promise_for(HTML::Window const&);
WEB_API GC::Ref<Promise> create_resolved_promise_for(HTML::EnvironmentSettingsObject&);
WEB_API GC::Ref<Promise> create_resolved_promise_for(HTML::EnvironmentSettingsObject&, GC::Ref<Bindings::Wrappable>);
WEB_API GC::Ref<Promise> create_resolved_promise_for(DOM::Node const&);
WEB_API GC::Ref<Promise> create_rejected_promise_for(HTML::EnvironmentSettingsObject&, GC::Ref<DOMException>);
WEB_API GC::Ref<Promise> create_rejected_promise_for(HTML::EnvironmentSettingsObject&, SimpleException);
WEB_API HTML::EnvironmentSettingsObject& promise_relevant_settings_object(Promise const&);
WEB_API void resolve_promise(Promise const&);
// NB: Resolves the promise with a boolean, or with null.
WEB_API void resolve_promise_with_boolean(Promise const&, bool);
WEB_API void resolve_promise_with_null(Promise const&);
// NB: Resolves or rejects the promise with a string.
WEB_API void resolve_promise(Promise const&, Utf16String);
WEB_API void reject_promise(Promise const&, Utf16String);
// NB: Resolves the promise with the [[Promise]] of another promise.
WEB_API void resolve_promise(Promise const&, Promise const&);
// NB: Resolves the promise with the wrapper of the wrappable in the realm of the promise.
WEB_API void resolve_promise(Promise const&, GC::Ref<Bindings::Wrappable>);
// NB: Resolves the promise with the wrapper, in the realm of the promise, of an object of an interface implemented in
//     Rust.
WEB_API void resolve_promise(Promise const&, Bindings::InterfaceName, Bindings::RustInterfaceCell&);
// NB: Resolves the promise with a new array, created in the realm of the promise, of the wrappers in that realm of
//     objects of an interface implemented in Rust, whose cells start at the given pointers.
WEB_API void resolve_promise(Promise const&, Bindings::InterfaceName, ReadonlySpan<void*> cells);
// NB: Rejects the promise with the wrapper of the DOMException, or with a new error of the simple exception's type,
//     in the realm of the promise, or in the realm of the given settings object.
WEB_API void reject_promise(Promise const&, GC::Ref<DOMException>);
WEB_API void reject_promise(HTML::EnvironmentSettingsObject&, Promise const&, GC::Ref<DOMException>);
WEB_API void reject_promise(Promise const&, SimpleException);
WEB_API void reject_promise(HTML::EnvironmentSettingsObject&, Promise const&, SimpleException);
// NB: Rejects the promise with the reason that another promise, which must be rejected, was rejected with.
WEB_API void reject_promise_with_reason_of(Promise const&, Promise const& rejected_promise);
// NB: Rejects the promise with a new InternalError of the current realm, which says that the operation is not
//     implemented.
WEB_API void reject_promise_with_not_implemented_error(Promise const&, Utf16String operation);
WEB_API GC::Ref<Promise> react_to_promise(Promise const&, GC::Ptr<ReactionSteps> on_fulfilled_callback, GC::Ptr<ReactionSteps> on_rejected_callback);
// NB: The steps take neither the value nor the reason, and return nothing, so the promise this returns is fulfilled
//     with undefined.
WEB_API GC::Ref<Promise> react_to_promise(Promise const&, GC::Ref<GC::Function<void()>> on_fulfilled_steps, GC::Ref<GC::Function<void()>> on_rejected_steps);
// NB: The steps take neither the value nor return one, so the promise this returns is fulfilled with undefined. Null
//     steps do nothing.
WEB_API GC::Ref<Promise> upon_fulfillment(Promise const&, GC::Ptr<GC::Function<void()>>);
WEB_API void mark_promise_as_handled(Promise const&);
WEB_API PromiseState promise_state(Promise const&);
// NB: The success steps and the failure steps of C++ take neither the results nor the reason.
WEB_API void wait_for_all(HTML::EnvironmentSettingsObject&, ReadonlySpan<GC::Ref<Promise>> promises, GC::Ref<GC::Function<void()>> success_steps, GC::Ref<GC::Function<void()>> failure_steps);
// NB: The promise is created in the realm of promise_of_realm.
WEB_API GC::Ref<Promise> get_promise_for_wait_for_all(Promise const& promise_of_realm, ReadonlySpan<GC::Ref<Promise>> promises);

// Non-spec, convenience methods.
WEB_API GC::Ref<Promise> create_rejected_promise_from_exception(HTML::EnvironmentSettingsObject&, Exception);
WEB_API void reject_promise_with_exception(HTML::EnvironmentSettingsObject&, Promise const&, Exception);
WEB_API void reject_promise_with_exception(Promise const&, Exception);

// NB: Resolves the promise with the wrapper of an object of an interface implemented in Rust in the realm of the
//     promise. The implementation objects of C++ interfaces name their interface too, but are Bindings::Wrappables,
//     which the overload above takes.
template<typename T>
requires(IsBaseOf<Bindings::RustInterfaceCell, T> && requires { T::s_interface_name; })
void resolve_promise(Promise const& promise, GC::Ref<T> object)
{
    resolve_promise(promise, T::s_interface_name, *object);
}

template<typename T>
requires(IsBaseOf<Bindings::RustInterfaceCell, T> && requires { T::s_interface_name; })
void resolve_promise(Promise const& promise, ReadonlySpan<GC::Ref<T>> objects)
{
    static_assert(sizeof(GC::Ref<T>) == sizeof(void*));
    resolve_promise(promise, T::s_interface_name, ReadonlySpan<void*> { reinterpret_cast<void* const*>(objects.data()), objects.size() });
}

template<typename E>
requires(IsBaseOf<DOMException, E>)
GC::Ref<Promise> create_rejected_promise_for(HTML::EnvironmentSettingsObject& settings_object, GC::Ref<E> exception)
{
    return create_rejected_promise_for(settings_object, GC::Ref<DOMException> { exception });
}

template<typename E>
requires(IsBaseOf<DOMException, E>)
void reject_promise(HTML::EnvironmentSettingsObject& settings_object, Promise const& promise, GC::Ref<E> exception)
{
    reject_promise(settings_object, promise, GC::Ref<DOMException> { exception });
}

template<typename E>
requires(IsBaseOf<DOMException, E>)
void reject_promise(Promise const& promise, GC::Ref<E> exception)
{
    reject_promise(promise, GC::Ref<DOMException> { exception });
}

}
