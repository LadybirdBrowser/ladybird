/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/Bindings/DOMException.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWeb/WebIDL/ExceptionOrUtils.h>

namespace Web::WebIDL {

GC_DEFINE_ALLOCATOR(DOMException);

// Called on the Rust bindings, in Bindings/Rust/src/webidl/dom_exception.rs.
extern "C" GC::ForeignCell* web_dom_exception_capture_error_data();

GC::Ref<DOMException> DOMException::create(Utf16FlyString name, Utf16String const& message)
{
    return GC::Heap::the().allocate<DOMException>(move(name), message);
}

DOMException::DOMException(Utf16FlyString name, Utf16String const& message)
    : m_error_data(*web_dom_exception_capture_error_data())
    , m_name(move(name))
    , m_message(message)
{
}

DOMException::~DOMException() = default;

void DOMException::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_error_data);
}

}

// The pending JavaScript exception of the Rust bindings, see Bindings/Rust/src/bindings/pending_exception.rs.
extern "C" {
void web_bindings_discard_pending_exception();
FlatPtr web_bindings_pending_exception_message();
}

namespace Web::WebIDL {

void discard_exception(Exception const& exception)
{
    if (exception.has<PendingJavaScriptException>())
        web_bindings_discard_pending_exception();
}

Utf16String pending_javascript_exception_message()
{
    return Utf16String::adopt_raw(web_bindings_pending_exception_message());
}

}

// Called on the Rust bindings, in Bindings/Rust/src/bindings/dom_node.rs.
extern "C" JSCompletion web_bindings_throw_hook_exception(void* realm, Web::DOM::RustFFI::HookException*);

namespace Web::WebIDL {

JS::Completion exception_to_throw_completion(JS::Realm& realm, Exception const& exception)
{
    DOM::RustFFI::HookException slot {};
    DOM::store_hook_exception(slot, exception);
    return JS::HostABI::completion_from_abi<JS::Value>(web_bindings_throw_hook_exception(&realm, &slot));
}

}

// What the serialization steps of DOMException, which run in Rust (Libraries/LibWeb/Bindings/Rust/src/webidl), read of a
// DOMException and create one with. Rust owns the strings that it reads, and lends those that it creates one with.
extern "C" {

bool web_dom_exception_name_and_message(Web::Bindings::Wrappable*, FlatPtr* name, FlatPtr* message);

// Called by the Rust bindings of DOMException, which own the string this returns and lend those it takes.
WEB_API FlatPtr web_dom_exception_name(Web::WebIDL::DOMException const*);
WEB_API FlatPtr web_dom_exception_message(Web::WebIDL::DOMException const*);
WEB_API Web::WebIDL::DOMException* web_dom_exception_create_for_constructor(FlatPtr message, FlatPtr name);
}

FlatPtr web_dom_exception_name(Web::WebIDL::DOMException const* exception)
{
    return exception->name().to_utf16_string().into_raw();
}

FlatPtr web_dom_exception_message(Web::WebIDL::DOMException const* exception)
{
    return exception->message().to_utf16_string().into_raw();
}

Web::WebIDL::DOMException* web_dom_exception_create_for_constructor(FlatPtr message, FlatPtr name)
{
    auto name_string = Utf16String::from_raw(name);
    auto exception = Web::WebIDL::DOMException::create(Utf16FlyString::from_utf16(name_string.utf16_view()), Utf16String::from_raw(message));
    return exception.ptr();
}

// Writes the name and the message of the wrappable if it is a DOMException, and returns whether it is one.
bool web_dom_exception_name_and_message(Web::Bindings::Wrappable* wrappable, FlatPtr* name, FlatPtr* message)
{
    auto const* exception = as_if<Web::WebIDL::DOMException>(wrappable);
    if (!exception)
        return false;
    *name = exception->name().to_utf16_string().into_raw();
    *message = exception->message().to_utf16_string().into_raw();
    return true;
}
