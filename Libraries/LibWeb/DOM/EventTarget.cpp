/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2024, Glenn Skrzypczak <glenn.skrzypczak@gmail.com>
 * Copyright (c) 2025, Felipe Muñoz Mazur <felipe.munoz.mazur@protonmail.com>
 * Copyright (c) 2025, Simon Farre <simon.farre.cx@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibJS/Runtime/ExternalMemory.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/EventTiming/EventTiming.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/WebIDL/CallbackType.h>

namespace Web::DOM {

extern "C" {

// Defined in Bindings/Rust/src/dom/event_target.rs.
void web_dom_event_target_add_event_listener(EventTarget*, FlatPtr type, WebIDL::CallbackType*, bool capture, bool once);
bool web_dom_event_target_dispatch_event(EventTarget*, Event*);
}

GC_DEFINE_ALLOCATOR(EventTarget);

EventTarget::EventTarget()
    : m_event_target_core {}
{
    // NB: The bindings tell an event target from any other wrappable by this flag, or by the class id of a node, see
    //     Rust/src/dom/event_target.rs. The nodes libweb_rust makes construct their event target without it.
    set_embedder_flags(embedder_flags() | RustFFI::WRAPPABLE_IS_EVENT_TARGET_THAT_IS_NO_NODE);

    // NB: libweb_rust reads an event target as the EventTargetPrefix it starts with, and finds the target's event
    //     listener list at the start of the data the prefix points to.
    static_assert(sizeof(EventTarget) == sizeof(RustFFI::EventTargetPrefix));
    static_assert(offsetof(EventTarget, m_event_target_core) == offsetof(RustFFI::EventTargetPrefix, core));
    static_assert(offsetof(EventTarget, m_data) == offsetof(RustFFI::EventTargetPrefix, data));
    static_assert(sizeof(DataPointer) == sizeof(RustFFI::EventTargetData*));

    // NB: The fields libweb_rust reads start after all of the base class, where every C++ ABI places them, and not in
    //     its tail padding, where only the Itanium ABI could.
    static_assert(offsetof(EventTarget, m_event_target_core) >= sizeof(Bindings::GCAllocatedWrappable));
}

EventTarget::EventTarget(RustMadePrefix)
    : GCAllocatedWrappable(EmbedderTypeIdIsWritten {})
{
}

EventTarget::DataPointer::~DataPointer()
{
    RustFFI::rust_dom_event_target_data_destroy(m_pointer);
}

// https://dom.spec.whatwg.org/#dom-eventtarget-eventtarget
GC::Ref<EventTarget> EventTarget::create()
{
    // The new EventTarget() constructor steps are to do nothing.
    return GC::Heap::the().allocate<EventTarget>();
}

void EventTarget::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);

    // NB: libweb_rust traces the fields it defines of a target that is no node, and its data, see Rust/src/dom/trace.rs.
    //     Every node is an object libweb_rust defines, which traces them before it calls this.
    RustFFI::rust_dom_trace_event_target(this, reinterpret_cast<GCVisitor*>(&visitor));
}

size_t EventTarget::external_memory_size() const
{
    return JS::saturating_add_external_memory_size(Base::external_memory_size(), RustFFI::rust_dom_event_target_data_external_memory_size(m_data.ptr()));
}

// https://dom.spec.whatwg.org/#dom-eventtarget-addeventlistener
void EventTarget::add_event_listener(Utf16FlyString const& type, GC::Ref<WebIDL::CallbackType> callback, AddEventListenerOptions const& options)
{
    web_dom_event_target_add_event_listener(this, type.raw_identity(), callback.ptr(), options.capture, options.once);
}

// https://dom.spec.whatwg.org/#dom-eventtarget-removeeventlistener
void EventTarget::remove_event_listener(Utf16FlyString const& type, GC::Ptr<WebIDL::CallbackType> callback, EventListenerOptions const& options)
{
    // 1. Let capture be the result of flattening options.
    bool capture = options.capture;

    // 2. If this’s event listener list contains an event listener whose type is type, callback is callback, and capture is capture,
    //    then remove an event listener with this and that event listener.
    // NB: libweb_rust looks for the listener and removes it, see Rust/src/dom/event_listeners.rs.
    RustFFI::rust_dom_remove_matching_event_listener(this, type.raw_identity(), callback.ptr(), capture);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#erase-all-event-listeners-and-handlers
void EventTarget::erase_all_event_listeners_and_handlers()
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/event_handlers.rs.
    RustFFI::rust_dom_erase_all_event_listeners_and_handlers(this);
}

bool EventTarget::dispatch_event(Event& event)
{
    return web_dom_event_target_dispatch_event(this, &event);
}

bool EventTarget::has_event_listener(Utf16FlyString const& type) const
{
    if (!may_have_event_listener(event_type_summary_bit(type)))
        return false;
    return RustFFI::rust_dom_event_listener_list_has(this, RustFFI::EventListenerQuery::OfType, type.raw_identity());
}

Vector<Utf16FlyString> EventTarget::event_types_of_event_listeners() const
{
    Vector<Utf16FlyString> types;
    auto count = event_listener_count();
    for (size_t index = 0; index < count; ++index) {
        auto type = event_listener_type_at(index);
        if (!types.contains_slow(type))
            types.append(move(type));
    }
    return types;
}

size_t EventTarget::event_listener_count() const
{
    return RustFFI::rust_dom_event_listener_count(this);
}

Utf16FlyString EventTarget::event_listener_type_at(size_t index) const
{
    return Utf16FlyString::from_raw(RustFFI::rust_dom_event_listener_type_at(this, index));
}

bool EventTarget::has_blocking_wheel_event_listener() const
{
    return RustFFI::rust_dom_event_listener_list_has(this, RustFFI::EventListenerQuery::BlockingWheel, 0);
}

bool EventTarget::has_blocking_keyboard_event_listener() const
{
    return RustFFI::rust_dom_event_listener_list_has(this, RustFFI::EventListenerQuery::BlockingKeyboard, 0);
}

}

namespace Web::DOM {

// Called by the dispatch in libweb_rust, see Rust/src/dom/dispatch.rs.
extern "C" {
EventTarget* web_dom_window_of_document(Node* document, RustFFI::WindowOfDocument);
EventTarget* web_dom_relevant_window_of_event_target(EventTarget*);
}

EventTarget* web_dom_window_of_document(Node* document, RustFFI::WindowOfDocument which)
{
    auto& node_document = as<Document>(*document);
    if (which == RustFFI::WindowOfDocument::IfActive && !node_document.is_active())
        return nullptr;
    return node_document.window().ptr();
}

EventTarget* web_dom_relevant_window_of_event_target(EventTarget* target)
{
    return EventTiming::relevant_window_of_event_target(*target);
}

}

namespace Web::DOM {

extern "C" {

// Called by the Rust bindings of EventTarget, see Bindings/Rust/src/dom/event_target.rs.
WEB_API EventTarget* web_dom_event_target_create_for_constructor();

EventTarget* web_dom_event_target_create_for_constructor()
{
    return EventTarget::create().ptr();
}
}

}
