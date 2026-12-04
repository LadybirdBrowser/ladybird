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
#include <LibJS/Runtime/Array.h>
#include <LibJS/Runtime/Realm.h>
#include <LibWeb/Bindings/Event.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/BindingsGlue.h>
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

// https://dom.spec.whatwg.org/#dom-event-composedpath
Vector<GC::Root<EventTarget>> Event::composed_path() const
{
    Vector<GC::Root<EventTarget>> composed_path;
    RustFFI::rust_dom_event_composed_path(this, &composed_path, [](void* composed_path, EventTarget* target, RustFFI::ComposedPathPosition position) {
        auto& path = *static_cast<Vector<GC::Root<EventTarget>>*>(composed_path);
        if (position == RustFFI::ComposedPathPosition::Prepend)
            path.prepend(target);
        else
            path.append(target);
    });
    return composed_path;
}

}

namespace Web::Bindings {

DOM::Event* event_from_value(JS::Value value)
{
    if (!value.is_object())
        return nullptr;
    return Bindings::impl_from<DOM::Event>(&value.as_object());
}

DOM::Event* event_from_callback_argument(JS::VM& vm)
{
    return event_from_value(vm.argument(0));
}

JS::Value event(JS::Realm& realm, GC::Ref<DOM::Event> event)
{
    return wrap(host_defined_wrapper_world(realm), realm, event);
}

GC::Ptr<JS::Object> current_target_wrapper(JS::Realm& realm, DOM::Event const& event)
{
    auto current_target = event.current_target();
    if (auto* window = as_if<HTML::Window>(current_target.ptr())) {
        if (auto browsing_context = window->browsing_context())
            return browsing_context->window_proxy_for(Bindings::host_defined_wrapper_world(realm), realm)->object();
        return window->window()->object();
    }
    return wrap(host_defined_wrapper_world(realm), realm, current_target);
}

static JS::Value current_target_value(JS::Realm& realm, DOM::Event const& event)
{
    if (auto current_target = current_target_wrapper(realm, event))
        return current_target;
    return JS::js_null();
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

enum class EventValue : u8 {
    Target,
    CurrentTarget,
    ComposedPath,
};

extern "C" {
FlatPtr web_dom_event_type(Event*);
double web_dom_event_time_stamp(Event*);
void web_dom_event_steps(Event*, EventSteps, bool value);
JSValue web_dom_event_value(Event*, JS::Realm*, EventValue);
void web_dom_event_init_event(Event*, FlatPtr type, bool bubbles, bool cancelable);
}

// NB: An EventTarget as the bindings convert it to a JS value: a Window as its WindowProxy.
static JS::Value event_target_value(JS::Realm& realm, GC::Ptr<EventTarget> target)
{
    if (!target)
        return JS::js_null();
    if (auto* window = as_if<HTML::Window>(target.ptr())) {
        if (auto browsing_context = window->browsing_context())
            return &browsing_context->window_proxy_for(Bindings::host_defined_wrapper_world(realm), realm)->object();
    }
    return Bindings::wrap(Bindings::host_defined_wrapper_world(realm), realm, GC::Ref { *target }).ptr();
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

JSValue web_dom_event_value(Event* event, JS::Realm* realm, EventValue which)
{
    switch (which) {
    case EventValue::Target:
        return JS::HostABI::value_to_abi(event_target_value(*realm, event->target()));
    case EventValue::CurrentTarget:
        return JS::HostABI::value_to_abi(Bindings::current_target_value(*realm, *event));
    case EventValue::ComposedPath: {
        auto composed_path = event->composed_path();
        auto array = MUST(JS::Array::create(*realm, composed_path.size()));
        for (size_t index = 0; index < composed_path.size(); ++index)
            MUST(array->create_data_property(index, event_target_value(*realm, composed_path[index].ptr())));
        return JS::HostABI::value_to_abi(array);
    }
    }
    VERIFY_NOT_REACHED();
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
