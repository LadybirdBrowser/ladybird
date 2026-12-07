/*
 * Copyright (c) 2021-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Utf16String.h>
#include <LibGC/CaptureTraits.h>
#include <LibWeb/WebIDL/DOMException.h>

namespace Web::WebIDL {

#define ENUMERATE_SIMPLE_WEBIDL_EXCEPTION_TYPES(E) \
    E(EvalError)                                   \
    E(RangeError)                                  \
    E(ReferenceError)                              \
    E(TypeError)                                   \
    E(URIError)

#define E(x) x,
enum class SimpleExceptionType {
    ENUMERATE_SIMPLE_WEBIDL_EXCEPTION_TYPES(E)
};
#undef E

struct SimpleException {
    SimpleExceptionType type;
    Utf16String message;
};

// A JavaScript exception that script threw under the steps, which stays pending in the Rust bindings until they throw it
// again, reject a promise with it or report it, see Bindings/Rust/src/bindings/pending_exception.rs. C++ only hands it
// up to its caller, as it would any exception, and never holds the value.
struct PendingJavaScriptException {
};

// The message of the pending JavaScript exception, for logging it.
WEB_API Utf16String pending_javascript_exception_message();

using Exception = Variant<SimpleException, GC::Ref<DOMException>, PendingJavaScriptException>;

// Lets go of an exception that the steps do not hand up to their caller. A pending JavaScript exception has to be
// discarded this way, so that it does not stay pending past the steps that it ended.
WEB_API void discard_exception(Exception const&);

template<typename ValueType>
class [[nodiscard]] ExceptionOr {
public:
    ExceptionOr()
    requires(IsSame<ValueType, Empty>)
        : m_result_or_exception(Empty {})
    {
    }

    ExceptionOr(ValueType const& result)
        : m_result_or_exception(result)
    {
    }

    ExceptionOr(ValueType&& result)
        : m_result_or_exception(move(result))
    {
    }

    // Allows implicit construction of ExceptionOr<T> from a type U if T(U) is a supported constructor.
    // Most commonly: Value from Object* or similar, so we can omit the curly braces from "return { TRY(...) };".
    // Disabled for POD types to avoid weird conversion shenanigans.
    template<typename WrappedValueType>
    ExceptionOr(WrappedValueType result)
    requires(!IsPOD<ValueType> && IsConstructible<ValueType, WrappedValueType>)
        : m_result_or_exception(ValueType { move(result) })
    {
    }

    ExceptionOr(GC::Ref<DOMException> exception)
        : m_result_or_exception(exception)
    {
    }

    ExceptionOr(SimpleException exception)
        : m_result_or_exception(move(exception))
    {
    }

    ExceptionOr(PendingJavaScriptException exception)
        : m_result_or_exception(exception)
    {
    }

    ExceptionOr(Exception exception)
        : m_result_or_exception(move(exception))
    {
    }

    ExceptionOr(ExceptionOr&& other) = default;
    ExceptionOr(ExceptionOr const& other) = default;
    ~ExceptionOr() = default;

    template<typename E>
    requires(IsBaseOf<DOMException, E>)
    ExceptionOr(GC::Ref<E> exception)
        : ExceptionOr(GC::Ref<DOMException> { exception })
    {
    }

    ValueType& value()
    requires(!IsSame<ValueType, Empty>)
    {
        return m_result_or_exception.template get<ValueType>();
    }

    ValueType release_value()
    {
        return move(m_result_or_exception.template get<ValueType>());
    }

    Exception exception() const
    {
        return m_result_or_exception.template downcast<SimpleException, GC::Ref<DOMException>, PendingJavaScriptException>();
    }

    bool is_exception() const
    {
        return !m_result_or_exception.template has<ValueType>();
    }

    ValueType release_value_but_fixme_should_propagate_errors()
    {
        VERIFY(!is_error());
        return release_value();
    }

    // These are for compatibility with the TRY() macro in AK.
    [[nodiscard]] bool is_error() const { return is_exception(); }
    Exception release_error() { return exception(); }

    // NB: This lets a GC::Function capture an ExceptionOr, tracing the value or exception it holds.
    void visit_edges(GC::Cell::Visitor& visitor) const
    {
        m_result_or_exception.visit(
            [](SimpleException const&) { },
            [](PendingJavaScriptException const&) { },
            [&](auto const& value) { GC::visit_capture_member(visitor, value); });
    }

private:
    // https://webidl.spec.whatwg.org/#idl-exceptions
    Variant<ValueType, SimpleException, GC::Ref<DOMException>, PendingJavaScriptException> m_result_or_exception;
};

template<>
class [[nodiscard]] ExceptionOr<void> : public ExceptionOr<Empty> {
public:
    using ExceptionOr<Empty>::ExceptionOr;
};

template<typename>
constexpr bool IsExceptionOr = false;

template<typename T>
constexpr bool IsExceptionOr<ExceptionOr<T>> = true;

// What steps that return nothing, a value, or a value or an exception return, as a value or an exception, for the
// generated bindings, which do not know which of these the steps of a member return.
template<typename F, typename T = decltype(declval<F>()())>
auto exception_or_of(F&& steps)
{
    if constexpr (IsExceptionOr<T>) {
        return steps();
    } else if constexpr (IsVoid<T>) {
        steps();
        return ExceptionOr<Empty> {};
    } else {
        return ExceptionOr<T> { steps() };
    }
}

}

namespace AK {

template<>
struct Formatter<Web::WebIDL::SimpleException> : Formatter<Utf16String> {
    ErrorOr<void> format(FormatBuilder& builder, Web::WebIDL::SimpleException const& exception)
    {
        return Formatter<Utf16String>::format(builder, exception.message);
    }
};

template<>
struct Formatter<Web::WebIDL::Exception> : Formatter<FormatString> {
    ErrorOr<void> format(FormatBuilder& builder, Web::WebIDL::Exception const& exception)
    {
        return exception.visit(
            [&](Web::WebIDL::SimpleException const& simple_exception) -> ErrorOr<void> {
                return Formatter<FormatString>::format(builder, "{}"sv, simple_exception);
            },
            [&](GC::Ref<Web::WebIDL::DOMException> const& dom_exception) -> ErrorOr<void> {
                return Formatter<FormatString>::format(builder, "{}"sv, *dom_exception);
            },
            [&](Web::WebIDL::PendingJavaScriptException const&) -> ErrorOr<void> {
                return Formatter<Utf16String> {}.format(builder, Web::WebIDL::pending_javascript_exception_message());
            });
    }
};

}
