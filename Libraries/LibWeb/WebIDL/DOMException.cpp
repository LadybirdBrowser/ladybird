/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/Bindings/DOMException.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWeb/WebIDL/ExceptionOrUtils.h>

namespace Web::WebIDL {

GC_DEFINE_ALLOCATOR(DOMException);

GC::Ref<DOMException> DOMException::create(Utf16FlyString name, Utf16String const& message)
{
    return GC::Heap::the().allocate<DOMException>(move(name), message);
}

DOMException::DOMException(Utf16FlyString name, Utf16String const& message)
    : m_error_data(JS::ErrorDataCell::capture(JS::VM::the()))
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

namespace Web::Bindings {

static WebIDL::DOMException* dom_exception_from_object(JS::Object& object)
{
    return Bindings::impl_from<WebIDL::DOMException>(&object);
}

}

// The pending JavaScript exception of the Rust bindings, see Bindings/Rust/src/bindings/pending_exception.rs.
extern "C" {
JSValue web_bindings_take_pending_exception();
void web_bindings_discard_pending_exception();
FlatPtr web_bindings_pending_exception_message();
}

namespace Web::WebIDL {

JS::Completion take_pending_javascript_exception()
{
    return JS::throw_completion(JS::HostABI::value_from_abi(web_bindings_take_pending_exception()));
}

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

namespace Web {

JS::Completion throw_completion(JS::Realm& realm, GC::Ref<WebIDL::DOMException> exception)
{
    return JS::throw_completion(Bindings::web_bindings_wrap(&realm, exception.ptr()));
}

}

// What the serialization steps of DOMException, which run in Rust (Libraries/LibWeb/Bindings/Rust/src/webidl), read of a
// DOMException and create one with. Rust owns the strings that it reads, and lends those that it creates one with.
extern "C" {

bool web_dom_exception_name_and_message(JSObject*, FlatPtr* name, FlatPtr* message);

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

// Writes the name and the message of the object if it is a DOMException, and returns whether it is one.
bool web_dom_exception_name_and_message(JSObject* object, FlatPtr* name, FlatPtr* message)
{
    auto const* exception = Web::Bindings::dom_exception_from_object(*JS::HostABI::object_from_abi(object));
    if (!exception)
        return false;
    *name = exception->name().to_utf16_string().into_raw();
    *message = exception->message().to_utf16_string().into_raw();
    return true;
}
