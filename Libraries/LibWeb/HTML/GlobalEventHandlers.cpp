/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibJS/HostClassBuilder.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/DedicatedWorkerGlobalScope.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/GlobalEventHandlers.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowEventHandlers.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/WebIDL/CallbackType.h>

namespace Web::HTML {

GlobalEventHandlers::~GlobalEventHandlers() = default;

// The event target whose event handler an event handler IDL attribute gets and sets, given the object it is on, as
// Bindings/Rust/src/bindings/event_handlers.rs names them.
enum class EventHandlerOwner : u8 {
    Object,
    HTMLElement,
    BodyOrFrameSet,
    DedicatedWorkerGlobalScopeMessage,
};

static GC::Ptr<DOM::EventTarget> event_handler_owner(DOM::EventTarget& object, Utf16FlyString const& event_type, EventHandlerOwner owner)
{
    switch (owner) {
    case EventHandlerOwner::Object:
    case EventHandlerOwner::DedicatedWorkerGlobalScopeMessage:
        return object;
    case EventHandlerOwner::HTMLElement:
        return static_cast<GlobalEventHandlers&>(static_cast<HTMLElement&>(object)).global_event_handlers_to_event_target(event_type);
    case EventHandlerOwner::BodyOrFrameSet:
        // NB: The event handlers of WindowEventHandlers on a body or frameset element are those of the window of its
        //     node document.
        // AD-HOC: This is the window of the node document even where that document is not active, which determining
        //         the target of an event handler has no target for.
        return static_cast<HTMLElement&>(object).document().window();
    }
    VERIFY_NOT_REACHED();
}

extern "C" {

// Called by Bindings/Rust/src/bindings/event_handlers.rs.
JSValue web_html_event_handler_attribute(DOM::EventTarget*, FlatPtr event_type, EventHandlerOwner);
void web_html_set_event_handler_attribute(DOM::EventTarget*, FlatPtr event_type, EventHandlerOwner, JSValue);
bool web_html_is_event_handler_content_attribute(FlatPtr name);

// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-idl-attributes
JSValue web_html_event_handler_attribute(DOM::EventTarget* object, FlatPtr raw_event_type, EventHandlerOwner owner)
{
    auto event_type = Utf16FlyString::from_raw(raw_event_type);
    WebIDL::CallbackType* callback = nullptr;
    if (auto event_target = event_handler_owner(*object, event_type, owner))
        callback = event_target->event_handler_attribute(event_type);
    if (!callback)
        return JS::HostABI::value_to_abi(JS::js_null());
    return JS::HostABI::value_to_abi(callback->callback.ptr());
}

// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-idl-attributes
void web_html_set_event_handler_attribute(DOM::EventTarget* object, FlatPtr raw_event_type, EventHandlerOwner owner, JSValue raw_value)
{
    // NB: EventHandler is [LegacyTreatNonObjectAsNull], so a value that is not an object sets the handler to null.
    auto value = JS::HostABI::value_from_abi(raw_value);
    GC::Ptr<WebIDL::CallbackType> callback;
    if (value.is_object())
        callback = GC::Heap::the().allocate<WebIDL::CallbackType>(value.as_object(), incumbent_realm(), WebIDL::OperationReturnsPromise::No);
    if (owner == EventHandlerOwner::DedicatedWorkerGlobalScopeMessage)
        return static_cast<DedicatedWorkerGlobalScope&>(*object).set_onmessage(callback.ptr());
    auto event_type = Utf16FlyString::from_raw(raw_event_type);
    if (auto event_target = event_handler_owner(*object, event_type, owner))
        event_target->set_event_handler_attribute(event_type, callback);
}

bool web_html_is_event_handler_content_attribute(FlatPtr name)
{
    auto attribute = Utf16String::from_raw(name);
#define __ENUMERATE(attribute_name, event_name)                                \
    if (attribute.utf16_view() == HTML::AttributeNames::attribute_name.view()) \
        return true;
    ENUMERATE_GLOBAL_EVENT_HANDLERS(__ENUMERATE)
    ENUMERATE_WINDOW_EVENT_HANDLERS(__ENUMERATE)
#undef __ENUMERATE
    return false;
}
}

}
