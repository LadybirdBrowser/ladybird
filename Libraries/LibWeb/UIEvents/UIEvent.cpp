/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibJS/HostClassBuilder.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/UIEvents/UIEvent.h>

namespace Web::UIEvents {

GC_DEFINE_ALLOCATOR(UIEvent);

GC::Ref<UIEvent> UIEvent::create(Utf16FlyString const& event_name, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return GC::Heap::the().allocate<UIEvent>(event_name, time_stamp);
}

GC::Ref<UIEvent> UIEvent::create(Utf16FlyString const& event_name, UIEventInit const& event_init, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return GC::Heap::the().allocate<UIEvent>(event_name, event_init, time_stamp);
}

GC::Ref<UIEvent> UIEvent::create(Utf16String const& event_name, UIEventInit const& event_init, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return GC::Heap::the().allocate<UIEvent>(Utf16FlyString::from_utf16(event_name.utf16_view()), event_init, time_stamp);
}

UIEvent::UIEvent(Utf16FlyString const& event_name, HighResolutionTime::DOMHighResTimeStamp time_stamp)
    : Event(event_name, time_stamp)
{
}

UIEvent::UIEvent(Utf16FlyString const& event_name, UIEventInit const& event_init, HighResolutionTime::DOMHighResTimeStamp time_stamp)
    : Event(event_name, event_init, time_stamp)
    , m_view(event_init.view)
    , m_detail(event_init.detail)
{
    // NB: The Rust bindings of UIEvent read the detail at this offset into the cell.
    static_assert(offsetof(UIEvent, m_detail) == DOM::RustFFI::UI_EVENT_DETAIL_OFFSET);
}

UIEvent::~UIEvent() = default;

void UIEvent::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_view);
}

extern "C" {

// Called by Bindings/Rust/src/ui_events/ui_event.rs.
WEB_API JSObject* web_ui_events_ui_event_view(UIEvent*);
WEB_API u32 web_ui_events_ui_event_which(UIEvent*);
WEB_API void web_ui_events_ui_event_init(UIEvent*, FlatPtr type, bool bubbles, bool cancelable, JSObject* view, i32 detail);

JSObject* web_ui_events_ui_event_view(UIEvent* event)
{
    auto view = event->view();
    return view ? JS::HostABI::object_to_abi(&view->object()) : nullptr;
}

u32 web_ui_events_ui_event_which(UIEvent* event)
{
    return event->which();
}

void web_ui_events_ui_event_init(UIEvent* event, FlatPtr type, bool bubbles, bool cancelable, JSObject* view, i32 detail)
{
    event->initialize_ui_event(Utf16FlyString { Utf16String::from_raw(type) }, bubbles, cancelable, view ? HTML::WindowProxy::from_object(*JS::HostABI::object_from_abi(view)) : nullptr, detail);
}
}

}

namespace Web::UIEvents {

extern "C" {

// Called by the Rust bindings of UIEvent, see Bindings/Rust/src/ui_events/ui_event.rs, which lend the type.
WEB_API UIEvent* web_ui_events_ui_event_create_for_constructor(JS::Realm*, FlatPtr type, bool bubbles, bool cancelable, bool composed, JSObject* view, i32 detail);

UIEvent* web_ui_events_ui_event_create_for_constructor(JS::Realm* realm, FlatPtr type, bool bubbles, bool cancelable, bool composed, JSObject* view, i32 detail)
{
    auto type_string = Utf16String::from_raw(type);
    auto time_stamp = HighResolutionTime::current_high_resolution_time(HTML::relevant_global_object(realm->global_object()));
    UIEventInit event_init;
    event_init.bubbles = bubbles;
    event_init.cancelable = cancelable;
    event_init.composed = composed;
    event_init.detail = detail;
    event_init.view = view ? HTML::WindowProxy::from_object(*JS::HostABI::object_from_abi(view)) : nullptr;
    auto event = UIEvent::create(Utf16FlyString::from_utf16(type_string.utf16_view()), event_init, time_stamp);
    // https://dom.spec.whatwg.org/#dom-event-istrusted
    // When an event is created the attribute must be initialized to false.
    event->set_is_trusted(false);
    return event.ptr();
}
}

}
