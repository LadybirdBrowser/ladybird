/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/DedicatedWorkerGlobalScope.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/GlobalEventHandlers.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowEventHandlers.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/WebIDL/CallbackType.h>

namespace Web::HTML {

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
        return static_cast<HTMLElement&>(object).global_event_handlers_to_event_target(event_type);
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
WebIDL::CallbackType* web_html_event_handler_attribute(DOM::EventTarget*, FlatPtr event_type, EventHandlerOwner, DOM::UncompiledEventHandler*);
void web_html_set_event_handler_attribute(DOM::EventTarget*, FlatPtr event_type, EventHandlerOwner, WebIDL::CallbackType* callback);
WebIDL::CallbackType* web_html_other_world_event_handler_attribute(DOM::EventTarget*, FlatPtr event_type, EventHandlerOwner, Bindings::WrapperWorld* world);
void web_html_set_other_world_event_handler_attribute(DOM::EventTarget*, FlatPtr event_type, EventHandlerOwner, Bindings::WrapperWorld* world, WebIDL::CallbackType* callback);
bool web_html_is_event_handler_content_attribute(FlatPtr name);

// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-idl-attributes
// NB: The Rust bindings get the current value of an event handler that this writes to uncompiled_handler.
WebIDL::CallbackType* web_html_event_handler_attribute(DOM::EventTarget* object, FlatPtr raw_event_type, EventHandlerOwner owner, DOM::UncompiledEventHandler* uncompiled_handler)
{
    auto event_type = Utf16FlyString::from_raw(raw_event_type);
    if (auto event_target = event_handler_owner(*object, event_type, owner))
        return event_target->event_handler_attribute(event_type, *uncompiled_handler);
    return nullptr;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-idl-attributes
// NB: The Rust bindings pass the value converted to an EventHandler, or null.
void web_html_set_event_handler_attribute(DOM::EventTarget* object, FlatPtr raw_event_type, EventHandlerOwner owner, WebIDL::CallbackType* callback)
{
    if (owner == EventHandlerOwner::DedicatedWorkerGlobalScopeMessage)
        return static_cast<DedicatedWorkerGlobalScope&>(*object).set_onmessage(callback);
    auto event_type = Utf16FlyString::from_raw(raw_event_type);
    if (auto event_target = event_handler_owner(*object, event_type, owner))
        event_target->set_event_handler_attribute(event_type, callback);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-idl-attributes
// NB: For script of a wrapper world other than the main one.
WebIDL::CallbackType* web_html_other_world_event_handler_attribute(DOM::EventTarget* object, FlatPtr raw_event_type, EventHandlerOwner owner, Bindings::WrapperWorld* world)
{
    auto event_type = Utf16FlyString::from_raw(raw_event_type);
    if (auto event_target = event_handler_owner(*object, event_type, owner))
        return event_target->other_world_event_handler_attribute(event_type, *world);
    return nullptr;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-idl-attributes
// NB: For script of a wrapper world other than the main one. The onmessage setter of a DedicatedWorkerGlobalScope enables
//     its port message queue in the main world only, as a worker has no other.
void web_html_set_other_world_event_handler_attribute(DOM::EventTarget* object, FlatPtr raw_event_type, EventHandlerOwner owner, Bindings::WrapperWorld* world, WebIDL::CallbackType* callback)
{
    auto event_type = Utf16FlyString::from_raw(raw_event_type);
    if (auto event_target = event_handler_owner(*object, event_type, owner))
        event_target->set_other_world_event_handler_attribute(event_type, *world, callback);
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
