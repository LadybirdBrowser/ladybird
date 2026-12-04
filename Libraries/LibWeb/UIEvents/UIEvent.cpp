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
