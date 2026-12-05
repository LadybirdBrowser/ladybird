/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/TypeCasts.h>
#include <LibGC/Heap.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/Realm.h>
#include <LibWeb/Bindings/Event.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>

namespace Web::DOM {

GC_DEFINE_ALLOCATOR(Event);

static_assert(sizeof(RustFFI::EventPathItem) == 16 && alignof(RustFFI::EventPathItem) == 4);
static_assert(offsetof(RustFFI::EventPathItem, invocation_target) == 0);
static_assert(offsetof(RustFFI::EventPathItem, shadow_adjusted_target) == 4);
static_assert(offsetof(RustFFI::EventPathItem, related_target) == 8);
static_assert(offsetof(RustFFI::EventPathItem, invocation_target_in_shadow_tree) == 12);
static_assert(offsetof(RustFFI::EventPathItem, root_of_closed_tree) == 13);
static_assert(offsetof(RustFFI::EventPathItem, slot_in_closed_tree) == 14);
static_assert(sizeof(RustFFI::EventPath) == 32 && alignof(RustFFI::EventPath) == 8);
static_assert(offsetof(RustFFI::EventPath, items) == 0);
static_assert(offsetof(RustFFI::EventPath, size) == 8);
static_assert(offsetof(RustFFI::EventPath, capacity) == 12);
static_assert(offsetof(RustFFI::EventPath, touch_targets) == 16);
static_assert(offsetof(RustFFI::EventPath, touch_target_count) == 24);
static_assert(sizeof(RustFFI::EventCore) == 56 && alignof(RustFFI::EventCore) == 8);
static_assert(offsetof(RustFFI::EventCore, target) == 0);
static_assert(offsetof(RustFFI::EventCore, related_target) == 4);
static_assert(offsetof(RustFFI::EventCore, current_target) == 8);
static_assert(offsetof(RustFFI::EventCore, event_phase) == 12);
static_assert(offsetof(RustFFI::EventCore, bubbles) == 13);
static_assert(offsetof(RustFFI::EventCore, cancelable) == 14);
static_assert(offsetof(RustFFI::EventCore, stop_propagation) == 15);
static_assert(offsetof(RustFFI::EventCore, stop_immediate_propagation) == 16);
static_assert(offsetof(RustFFI::EventCore, canceled) == 17);
static_assert(offsetof(RustFFI::EventCore, in_passive_listener) == 18);
static_assert(offsetof(RustFFI::EventCore, composed) == 19);
static_assert(offsetof(RustFFI::EventCore, initialized) == 20);
static_assert(offsetof(RustFFI::EventCore, dispatch) == 21);
static_assert(offsetof(RustFFI::EventCore, is_trusted) == 22);
static_assert(offsetof(RustFFI::EventCore, path) == 24);
static_assert(Event::Phase::None == RustFFI::EVENT_PHASE_NONE);
static_assert(Event::Phase::CapturingPhase == RustFFI::EVENT_PHASE_CAPTURING);
static_assert(Event::Phase::AtTarget == RustFFI::EVENT_PHASE_AT_TARGET);
static_assert(Event::Phase::BubblingPhase == RustFFI::EVENT_PHASE_BUBBLING);

// https://dom.spec.whatwg.org/#concept-event-create
GC::Ref<Event> Event::create(JS::Object const& relevant_global_object, Utf16FlyString const& event_name, EventInit const& event_init)
{
    return create(event_name, event_init, HighResolutionTime::current_high_resolution_time(relevant_global_object));
}

// https://dom.spec.whatwg.org/#concept-event-create
GC::Ref<Event> Event::create(Utf16FlyString const& event_name, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    auto event = GC::Heap::the().allocate<Event>(event_name, time_stamp);
    // 4. Initialize event’s isTrusted attribute to true.
    event->m_event_core.is_trusted = true;
    return event;
}

GC::Ref<Event> Event::create_bubbling_composed(Utf16FlyString const& event_name, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    auto event = create(event_name, time_stamp);
    event->set_bubbles(true);
    event->set_composed(true);
    return event;
}

// https://dom.spec.whatwg.org/#concept-event-create
GC::Ref<Event> Event::create(Utf16FlyString const& event_name, EventInit const& event_init, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    auto event = GC::Heap::the().allocate<Event>(event_name, event_init, time_stamp);
    // 4. Initialize event’s isTrusted attribute to true.
    event->m_event_core.is_trusted = true;
    return event;
}

GC::Ref<Event> Event::create_for_constructor(Utf16FlyString const& event_name, EventInit const& event_init, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return GC::Heap::the().allocate<Event>(event_name, event_init, time_stamp);
}

// https://dom.spec.whatwg.org/#inner-event-creation-steps
Event::Event(Utf16FlyString const& type, HighResolutionTime::DOMHighResTimeStamp time_stamp)
    : m_type(type)
    , m_time_stamp(time_stamp)
{
    // NB: libweb_rust finds the core of an event at this offset into the event's cell.
    static_assert(offsetof(Event, m_event_core) == RustFFI::EVENT_CORE_OFFSET);

    // NB: The fields libweb_rust reads start after all of the base class, where every C++ ABI places them, and not in
    //     its tail padding, where only the Itanium ABI could.
    static_assert(offsetof(Event, m_event_core) >= sizeof(Bindings::GCAllocatedWrappable));
    m_event_core.initialized = true;
    m_event_core.is_trusted = true;
}

// https://dom.spec.whatwg.org/#inner-event-creation-steps
Event::Event(Utf16FlyString const& type, EventInit const& event_init, HighResolutionTime::DOMHighResTimeStamp time_stamp)
    : m_type(type)
    , m_time_stamp(time_stamp)
{
    m_event_core.bubbles = event_init.bubbles;
    m_event_core.cancelable = event_init.cancelable;
    m_event_core.composed = event_init.composed;
    m_event_core.initialized = true;
    m_event_core.is_trusted = true;
}

void Event::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    RustFFI::rust_dom_trace_event_core(&m_event_core, reinterpret_cast<GCVisitor*>(&visitor));
    visitor.visit(m_touch_target_list);
}

void Event::set_touch_target_list(ReadonlySpan<GC::Member<EventTarget>> touch_targets)
{
    m_touch_target_list.clear_with_capacity();
    for (auto const& touch_target : touch_targets)
        m_touch_target_list.append(touch_target.ptr());
}

void Event::set_cancelled_flag()
{
    if (m_event_core.cancelable && !m_event_core.in_passive_listener)
        m_event_core.canceled = true;
}

// https://dom.spec.whatwg.org/#concept-event-initialize
void Event::initialize_event(Utf16FlyString const& type, bool bubbles, bool cancelable)
{
    // 1. Set event’s initialized flag.
    m_event_core.initialized = true;

    // 2. Unset event’s stop propagation flag, stop immediate propagation flag, and canceled flag.
    m_event_core.stop_propagation = false;
    m_event_core.stop_immediate_propagation = false;
    m_event_core.canceled = false;

    // 3. Set event’s isTrusted attribute to false.
    m_event_core.is_trusted = false;

    // 4. Set event’s target to null.
    m_event_core.target = nullptr;

    // 5. Set event’s type attribute to type.
    m_type = type;

    // 6. Set event’s bubbles attribute to bubbles.
    m_event_core.bubbles = bubbles;

    // 8. Set event’s cancelable attribute to cancelable.
    m_event_core.cancelable = cancelable;
}

// https://dom.spec.whatwg.org/#dom-event-initevent
void Event::init_event(Utf16FlyString const& type, bool bubbles, bool cancelable)
{
    // 1. If this’s dispatch flag is set, then return.
    if (m_event_core.dispatch)
        return;

    // 2. Initialize this with type, bubbles, and cancelable.
    initialize_event(type, bubbles, cancelable);
}

}

// NB: The exports for the Rust bindings of Event, declared on the Rust side in
//     Libraries/LibWeb/Bindings/Rust/src/dom/event.rs.
namespace Web::DOM {

enum class EventSteps : u8 {
    StopPropagation,
    StopImmediatePropagation,
    PreventDefault,
    SetCancelBubble,
    SetReturnValue,
};

enum class EventWindowValue : u8 {
    TargetOrComposedPath,
    CurrentTarget,
};

extern "C" {
FlatPtr web_dom_event_type(Event*);
double web_dom_event_time_stamp(Event*);
void web_dom_event_steps(Event*, EventSteps, bool value);
JSObject* web_dom_event_window_value(EventTarget&, JS::Realm&, EventWindowValue);
void web_dom_event_init_event(Event*, FlatPtr type, bool bubbles, bool cancelable);
}

FlatPtr web_dom_event_type(Event* event)
{
    return event->type().to_raw_leaked();
}

double web_dom_event_time_stamp(Event* event)
{
    return event->time_stamp();
}

void web_dom_event_steps(Event* event, EventSteps which, bool value)
{
    switch (which) {
    case EventSteps::StopPropagation:
        event->stop_propagation();
        return;
    case EventSteps::StopImmediatePropagation:
        event->stop_immediate_propagation();
        return;
    case EventSteps::PreventDefault:
        event->prevent_default();
        return;
    case EventSteps::SetCancelBubble:
        event->set_cancel_bubble(value);
        return;
    case EventSteps::SetReturnValue:
        event->set_return_value(value);
        return;
    }
    VERIFY_NOT_REACHED();
}

// NB: A Window as the bindings convert it to a JS value for an event in the realm: the WindowProxy of its browsing
//     context. A Window without one is its own wrapper as the target or in the composed path, and the WindowProxy of
//     its relevant realm as the currentTarget.
JSObject* web_dom_event_window_value(EventTarget& target, JS::Realm& realm, EventWindowValue which)
{
    auto& window = as<HTML::Window>(target);
    if (auto browsing_context = window.browsing_context())
        return JS::HostABI::object_to_abi(&browsing_context->window_proxy_for(Bindings::host_defined_wrapper_world(realm), realm)->object());
    if (which == EventWindowValue::CurrentTarget)
        return JS::HostABI::object_to_abi(&window.window()->object());
    return JS::HostABI::object_to_abi(Bindings::wrap(Bindings::host_defined_wrapper_world(realm), realm, GC::Ref<EventTarget> { window }).ptr());
}

void web_dom_event_init_event(Event* event, FlatPtr type, bool bubbles, bool cancelable)
{
    event->init_event(Utf16FlyString { Utf16String::from_raw(type) }, bubbles, cancelable);
}

}

namespace Web::DOM {

extern "C" {

// Called by the Rust bindings of Event, see Bindings/Rust/src/dom/event.rs, which lend the type.
WEB_API Event* web_dom_event_create_for_constructor(JS::Realm*, FlatPtr type, bool bubbles, bool cancelable, bool composed);

Event* web_dom_event_create_for_constructor(JS::Realm* realm, FlatPtr type, bool bubbles, bool cancelable, bool composed)
{
    auto type_string = Utf16String::from_raw(type);
    auto time_stamp = HighResolutionTime::current_high_resolution_time(HTML::relevant_global_object(realm->global_object()));
    auto event = Event::create_for_constructor(Utf16FlyString::from_utf16(type_string.utf16_view()), EventInit { bubbles, cancelable, composed }, time_stamp);
    // https://dom.spec.whatwg.org/#dom-event-istrusted
    // When an event is created the attribute must be initialized to false.
    event->set_is_trusted(false);
    return event.ptr();
}
}

}
