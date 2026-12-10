/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2024, Glenn Skrzypczak <glenn.skrzypczak@gmail.com>
 * Copyright (c) 2025, Felipe Muñoz Mazur <felipe.munoz.mazur@protonmail.com>
 * Copyright (c) 2025, Simon Farre <simon.farre.cx@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StringBuilder.h>
#include <LibGC/Heap.h>
#include <LibJS/Runtime/ExternalMemory.h>
#include <LibWeb/Bindings/EventTarget.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/RustEventTarget.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/ContentSecurityPolicy/BlockingAlgorithms.h>
#include <LibWeb/DOM/AbortSignal.h>
#include <LibWeb/DOM/BindingsGlue.h>
#include <LibWeb/DOM/DOMEventListener.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/EventDispatcher.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/DOM/IDLEventListener.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/Gamepad/EventNames.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/EventHandler.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/FormAssociatedElement.h>
#include <LibWeb/HTML/GlobalEventHandlers.h>
#include <LibWeb/HTML/HTMLBodyElement.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/HTMLFrameSetElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/Navigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Storage.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/KeyboardEvent.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWeb/WebIDL/AbstractOperations.h>
#include <LibWeb/WebIDL/CallbackType.h>
#include <LibWebCommon/UIEvents/KeyCode.h>

namespace Web::Bindings {

// Defined in Libraries/LibWeb/Bindings/Rust/src/bindings/callback.rs.
extern "C" HTML::Window* web_bindings_callback_associated_window(WebIDL::CallbackType&);
extern "C" WrapperWorld* web_bindings_callback_associated_wrapper_world(WebIDL::CallbackType&);

HTML::Window* window_from_callback(WebIDL::CallbackType& callback)
{
    return web_bindings_callback_associated_window(callback);
}

WrapperWorld& wrapper_world_from_callback(WebIDL::CallbackType& callback)
{
    return *web_bindings_callback_associated_wrapper_world(callback);
}

}

namespace Web::DOM {

extern "C" {
// Defined in Bindings/Rust/src/dom/event_handlers.rs.
WebIDL::CallbackType* web_dom_create_event_handler_listener_callback(WebIDL::CallbackType* event_handler_value, HTML::EnvironmentSettingsObject*, Bindings::WrapperWorld* other_world);

// Called by Bindings/Rust/src/dom/event_handler_processing.rs and Bindings/Rust/src/dom/event_handlers.rs.
WebIDL::CallbackType* web_dom_current_event_handler_for_event(Event&, UncompiledEventHandler*, Bindings::RustInterfaceCell** special_error_event, Bindings::RustInterfaceCell** before_unload_event, bool* is_beforeunload);
WebIDL::CallbackType* web_dom_current_other_world_event_handler_for_event(Event&, Bindings::WrapperWorld&, Bindings::RustInterfaceCell** special_error_event, Bindings::RustInterfaceCell** before_unload_event, bool* is_beforeunload);
WebIDL::CallbackType* web_dom_event_handler_callback_for_event(Event&, WebIDL::CallbackType&, Bindings::RustInterfaceCell** special_error_event, Bindings::RustInterfaceCell** before_unload_event, bool* is_beforeunload);
bool web_dom_uncompiled_event_handler(UncompiledEventHandler const&, EventTarget** element, EventTarget** document, EventTarget** form_owner, HTML::EnvironmentSettingsObject** settings_object, FlatPtr* body);
void web_dom_set_event_handler_value(HTML::EventHandler&, WebIDL::CallbackType*);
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

    // NB: The fields libweb_rust reads start after all of the base class, where every C++ ABI places them, and not in
    //     its tail padding, where only the Itanium ABI could.
    static_assert(offsetof(EventTarget, m_event_target_core) >= sizeof(Bindings::GCAllocatedWrappable));

    static_assert(sizeof(OwnPtr<Data>) == sizeof(Data*));
    static_assert(offsetof(Data, event_listener_list) == 0);
}

EventTarget::Data::~Data()
{
    RustFFI::rust_dom_event_listener_list_destroy(&event_listener_list);
}

ReadonlySpan<GC::Member<DOMEventListener>> EventTarget::event_listeners() const
{
    if (!m_data)
        return {};
    return { m_data->event_listener_list.items, m_data->event_listener_list.size };
}

EventTarget::EventTarget(RustMadePrefix)
    : GCAllocatedWrappable(EmbedderTypeIdIsWritten {})
{
}

EventTarget::~EventTarget() = default;

// https://dom.spec.whatwg.org/#dom-eventtarget-eventtarget
GC::Ref<EventTarget> EventTarget::create()
{
    // The new EventTarget() constructor steps are to do nothing.
    return GC::Heap::the().allocate<EventTarget>();
}

void EventTarget::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);

    // NB: libweb_rust traces the fields it defines of a target that is no node, see Rust/src/dom/trace.rs. Every node
    //     is an object libweb_rust defines, which traces them before it calls this.
    RustFFI::rust_dom_trace_event_target(this, reinterpret_cast<GCVisitor*>(&visitor));
    if (m_data)
        visit_data_edges(visitor);
}

void EventTarget::visit_data_edges(Cell::Visitor& visitor)
{
    auto const* data = m_data.ptr();
    if (!data)
        return;
    visitor.visit(data->event_handler_map);
    if (data->other_world_event_handler_maps) {
        for (auto const& [world, handler_map] : *data->other_world_event_handler_maps) {
            visitor.visit(world);
            visitor.visit(handler_map);
        }
    }
}

size_t EventTarget::external_memory_size() const
{
    auto size = Base::external_memory_size();
    if (!m_data)
        return size;

    size = JS::saturating_add_external_memory_size(size, m_data->event_listener_list.capacity * sizeof(GC::Member<DOMEventListener>));
    size = JS::saturating_add_external_memory_size(size, JS::hash_map_external_memory_size(m_data->event_handler_map));
    if (auto const* maps = m_data->other_world_event_handler_maps.ptr()) {
        size = JS::saturating_add_external_memory_size(size, JS::hash_map_external_memory_size(*maps));
        for (auto const& entry : *maps)
            size = JS::saturating_add_external_memory_size(size, JS::hash_map_external_memory_size(entry.value));
    }
    return size;
}

EventTarget::ClonedEventListeners EventTarget::event_listener_list_matching(Utf16FlyString const& type) const
{
    ClonedEventListeners list;
    for (auto const& listener : event_listeners()) {
        if (listener->type == type)
            list.append(*listener);
    }
    return list;
}

static void invalidate_compositor_keyboard_scroll_state(EventTarget& target, DOMEventListener const& listener)
{
    if (!AK::first_is_one_of(listener.type, u"keydown"sv, u"keypress"sv))
        return;
    if (auto* window = as_if<HTML::Window>(target))
        window->associated_document().page().keyboard_scroll_event_path_changed(target);
    else if (auto* node = as_if<Node>(target))
        node->document().page().keyboard_scroll_event_path_changed(target);
}

static bool is_blocking_keyboard_event_listener(DOMEventListener const& listener)
{
    return AK::first_is_one_of(listener.type, u"keydown"sv, u"keypress"sv) && listener.passive() != true;
}

static bool is_blocking_wheel_event_listener(DOMEventListener const& listener)
{
    return AK::first_is_one_of(listener.type, u"wheel"sv, u"mousewheel"sv) && listener.passive() != true;
}

static void invalidate_compositor_wheel_event_listener_state(EventTarget& event_target, DOMEventListener const& listener)
{
    if (!is_blocking_wheel_event_listener(listener))
        return;

    if (auto* window = as_if<HTML::Window>(event_target)) {
        auto& document = window->associated_document();
        document.set_needs_to_record_display_list();
        document.page().invalidate_compositor_wheel_event_listener_state(document);
        return;
    }

    if (auto* node = as_if<Node>(event_target)) {
        // The document remembers that a blocking listener lives in it, so that a node arriving
        // under this one later derives the state it inherits.
        node->document().set_may_have_blocking_wheel_event_listener();
        node->update_inside_blocking_wheel_event_handler_state_for_subtree();
        node->set_needs_repaint();
        node->document().page().invalidate_compositor_wheel_event_listener_state(node->document());
    }
}

static bool is_css_animation_event_listener(DOMEventListener const& listener)
{
    return AK::first_is_one_of(listener.type,
        HTML::EventNames::animationcancel,
        HTML::EventNames::animationend,
        HTML::EventNames::animationiteration,
        HTML::EventNames::animationstart,
        HTML::EventNames::webkitAnimationEnd,
        HTML::EventNames::webkitAnimationIteration,
        HTML::EventNames::webkitAnimationStart);
}

static void wake_animation_frame_pump_for_animation_event_listener(EventTarget& event_target, DOMEventListener const& listener)
{
    if (!is_css_animation_event_listener(listener))
        return;

    if (auto* window = as_if<HTML::Window>(event_target)) {
        if (Core::StatsLog::the())
            set_rendering_pending(window->associated_document(), RenderingPendingReason::NeedsRenderingUpdate, 1);
        window->associated_document().page().client().request_frame();
        return;
    }

    if (auto* node = as_if<Node>(event_target)) {
        set_rendering_pending(node->document(), RenderingPendingReason::NeedsRenderingUpdate, 1);
        node->document().page().client().request_frame();
    }
}

static void prepare_to_observe_css_animation_events(EventTarget& event_target, DOMEventListener const& listener)
{
    if (!is_css_animation_event_listener(listener))
        return;

    if (auto* window = as_if<HTML::Window>(event_target)) {
        window->associated_document().prepare_to_observe_css_animation_events();
        return;
    }

    if (auto* node = as_if<Node>(event_target))
        node->document().prepare_to_observe_css_animation_events();
}

static void update_needs_beforeunload_check(EventTarget& event_target, DOMEventListener const& listener)
{
    if (listener.type != HTML::EventNames::beforeunload)
        return;

    auto* window = as_if<HTML::Window>(event_target);
    if (!window)
        return;

    auto navigable = window->associated_document().navigable();
    if (!navigable)
        return;

    navigable->page().update_needs_beforeunload_check();
}

// A storage event made in another process reaches this one only through the mirror of the map it changed, and a
// window that has never touched its storage has no mirror. So the moment a window starts listening for storage
// events, its Storage objects are created, which connects the mirrors and brings the events.
static void connect_storage_for_storage_event_listener(EventTarget& event_target, DOMEventListener const& listener)
{
    if (listener.type != HTML::EventNames::storage)
        return;

    auto* window = as_if<HTML::Window>(event_target);
    if (!window)
        return;
    auto document = window->associated_document_if_any();
    if (!document || !document->is_fully_active())
        return;

    if (auto local_storage = window->local_storage(); !local_storage.is_error())
        local_storage.value()->connect();
    if (auto session_storage = window->session_storage(); !session_storage.is_error())
        session_storage.value()->connect();
}

static void notify_page_that_window_listens_for_gamepad_events(EventTarget& event_target, DOMEventListener const& listener)
{
    if (!first_is_one_of(listener.type, Gamepad::EventNames::gamepadconnected, Gamepad::EventNames::gamepaddisconnected))
        return;

    auto* window = as_if<HTML::Window>(event_target);
    if (!window)
        return;

    auto& document = window->associated_document();
    if (!document.navigable())
        return;

    if (!document.is_allowed_to_use_feature(PolicyControlledFeature::Gamepad))
        return;

    window->page().client().page_did_start_using_gamepads();
}

// https://dom.spec.whatwg.org/#dom-eventtarget-addeventlistener
void EventTarget::add_event_listener(Utf16FlyString const& type, GC::Ptr<IDLEventListener> callback, AddEventListenerOptions const& options)
{
    // 1. Let capture, passive, once, and signal be the result of flattening more options.

    // 2. Add an event listener with this and an event listener whose type is type, callback is callback, capture is capture, passive is passive,
    //    once is once, and signal is signal.

    auto event_listener = GC::Heap::the().allocate<DOMEventListener>();
    event_listener->type = type;
    event_listener->callback = callback;
    event_listener->signal = options.signal;
    event_listener->set_capture(options.capture);
    event_listener->set_passive(options.passive);
    event_listener->set_once(options.once);
    add_an_event_listener(*event_listener);
}

// https://dom.spec.whatwg.org/#add-an-event-listener
void EventTarget::add_an_event_listener(DOMEventListener& listener)
{
    // FIXME: 1. If eventTarget is a ServiceWorkerGlobalScope object, its service worker’s script resource’s has ever been evaluated flag is set,
    //           and listener’s type matches the type attribute value of any of the service worker events, then report a warning to the console
    //           that this might not give the expected results. [SERVICE-WORKERS]

    ensure_data();

    // 2. If listener’s signal is not null and is aborted, then return.
    if (listener.signal && listener.signal->aborted())
        return;

    // NB: libweb_rust runs steps 3 to 5, see Rust/src/dom/event_listeners.rs, and the steps that follow from appending
    //     the listener, see run_event_listener_list_changed_steps().
    if (!RustFFI::rust_dom_add_an_event_listener(this, &listener))
        return;

    add_abort_steps(listener);
}

// Steps 5 and 6 of https://dom.spec.whatwg.org/#add-an-event-listener, for the bindings, which ran steps 2 to 4 and
// found that step 5 appends the listener.
void EventTarget::append_event_listener(DOMEventListener& listener)
{
    ensure_data();

    // NB: libweb_rust appends the listener, and runs the steps that follow from that, see
    //     run_event_listener_list_changed_steps().
    RustFFI::rust_dom_append_event_listener(this, &listener);

    add_abort_steps(listener);
}

// Step 6 of https://dom.spec.whatwg.org/#add-an-event-listener
void EventTarget::add_abort_steps(DOMEventListener& listener)
{
    // 6. If listener’s signal is not null, then add the following abort steps to it:
    if (listener.signal) {
        // NOTE: `this` and `listener` are protected by AbortSignal using GC::HeapFunction.
        (void)listener.signal->add_abort_algorithm(GC::create_function(GC::Heap::the(), GC::captures(*this, listener), [](EventTarget& self, DOMEventListener& listener) {
            // 1. Remove an event listener with eventTarget and listener.
            self.remove_an_event_listener(listener);
        }));
    }
}

// https://dom.spec.whatwg.org/#dom-eventtarget-removeeventlistener
void EventTarget::remove_event_listener(Utf16FlyString const& type, GC::Ptr<IDLEventListener> callback, EventListenerOptions const& options)
{
    // 1. Let capture be the result of flattening options.
    bool capture = options.capture;

    // 2. If this’s event listener list contains an event listener whose type is type, callback is callback, and capture is capture,
    //    then remove an event listener with this and that event listener.
    // NB: libweb_rust looks for the listener and removes it, see Rust/src/dom/event_listeners.rs.
    RustFFI::rust_dom_remove_matching_event_listener(this, type.raw_identity(), callback.ptr(), capture);
}

// https://dom.spec.whatwg.org/#remove-an-event-listener
void EventTarget::remove_an_event_listener(DOMEventListener& listener)
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/event_listeners.rs.
    RustFFI::rust_dom_remove_an_event_listener(this, &listener);
}

void EventTarget::run_event_listener_list_changed_steps(DOMEventListener const& listener, bool added)
{
    if (added)
        prepare_to_observe_css_animation_events(*this, listener);
    invalidate_compositor_keyboard_scroll_state(*this, listener);
    invalidate_compositor_wheel_event_listener_state(*this, listener);
    if (added)
        wake_animation_frame_pump_for_animation_event_listener(*this, listener);
    update_needs_beforeunload_check(*this, listener);
    event_listener_list_changed();
    if (added) {
        notify_page_that_window_listens_for_gamepad_events(*this, listener);
        connect_storage_for_storage_event_listener(*this, listener);
    }
}

// https://html.spec.whatwg.org/multipage/webappapis.html#window-reflecting-body-element-event-handler-set
bool is_window_reflecting_body_element_event_handler(Utf16FlyString const& name)
{
    return name.is_one_of(
        HTML::EventNames::blur,
        HTML::EventNames::error,
        HTML::EventNames::focus,
        HTML::EventNames::load,
        UIEvents::EventNames::resize,
        HTML::EventNames::scroll);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#windoweventhandlers
static bool is_window_event_handler(Utf16FlyString const& name)
{
    return name.is_one_of(
        HTML::EventNames::afterprint,
        HTML::EventNames::beforeprint,
        HTML::EventNames::beforeunload,
        HTML::EventNames::hashchange,
        HTML::EventNames::languagechange,
        HTML::EventNames::message,
        HTML::EventNames::messageerror,
        HTML::EventNames::offline,
        HTML::EventNames::online,
        HTML::EventNames::pagehide,
        HTML::EventNames::pageshow,
        HTML::EventNames::popstate,
        HTML::EventNames::rejectionhandled,
        HTML::EventNames::storage,
        HTML::EventNames::unhandledrejection,
        HTML::EventNames::unload);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#determining-the-target-of-an-event-handler
static EventTarget* determine_target_of_event_handler(EventTarget& event_target, Utf16FlyString const& name)
{
    // To determine the target of an event handler, given an EventTarget object eventTarget on which the event handler is exposed,
    // and an event handler name name, the following steps are taken:

    // 1. If eventTarget is not a body element or a frameset element, then return eventTarget.
    if (!is<HTML::HTMLBodyElement>(event_target) && !is<HTML::HTMLFrameSetElement>(event_target))
        return &event_target;

    auto& event_target_element = static_cast<HTML::HTMLElement&>(event_target);

    // 2. If name is not the name of an attribute member of the WindowEventHandlers interface mixin and the Window-reflecting
    //    body element event handler set does not contain name, then return eventTarget.
    if (!is_window_event_handler(name) && !is_window_reflecting_body_element_event_handler(name))
        return &event_target;

    // 3. If eventTarget's node document is not an active document, then return null.
    if (!event_target_element.document().is_active())
        return nullptr;

    // 4. Return eventTarget's node document's relevant global object.
    return event_target_element.document().window().ptr();
}

static Optional<Utf16FlyString> event_name_from_event_handler_attribute_local_name(Utf16FlyString const& local_name)
{
#undef __ENUMERATE
#define __ENUMERATE(attribute_name, event_name)             \
    if (local_name == HTML::AttributeNames::attribute_name) \
        return event_name;
    ENUMERATE_GLOBAL_EVENT_HANDLERS(__ENUMERATE)
    ENUMERATE_WINDOW_EVENT_HANDLERS(__ENUMERATE)
#undef __ENUMERATE

    return {};
}

// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-attributes:event-handler-idl-attributes-2
WebIDL::CallbackType* EventTarget::event_handler_attribute(Utf16FlyString const& name, UncompiledEventHandler& uncompiled_handler)
{
    // 1. Let eventTarget be the result of determining the target of an event handler given this object and name.
    auto target = determine_target_of_event_handler(*this, name);

    // 2. If eventTarget is null, then return null.
    if (!target)
        return nullptr;

    // 3. Return the result of getting the current value of the event handler given eventTarget and name.
    return target->event_handler_value(name, uncompiled_handler);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#getting-the-current-value-of-the-event-handler
WebIDL::CallbackType* EventTarget::event_handler_value(Utf16FlyString const& name, UncompiledEventHandler& uncompiled_handler)
{
    // 1. Let handlerMap be eventTarget's event handler map. (NOTE: Not necessary)
    if (!m_data)
        return nullptr;
    auto& handler_map = m_data->event_handler_map;

    // 2. Let eventHandler be handlerMap[name].
    auto event_handler_iterator = handler_map.find(name);

    // Optimization: The spec creates all the event handlers exposed on an object up front and has the initial value of the handler set to null.
    //               If the event handler hasn't been set, null would be returned in step 4.
    //               However, this would be very allocation heavy. For example, each DOM::Element includes GlobalEventHandlers, which defines 60+(!) event handler attributes.
    //               Plus, the vast majority of these allocations would be likely wasted, as I imagine web content will only use a handful of these attributes on certain elements, if any at all.
    //               Thus, we treat the event handler not being in the event handler map as being equivalent to an event handler with an initial null value.
    if (event_handler_iterator == handler_map.end())
        return nullptr;

    auto& event_handler = *event_handler_iterator->value;

    // 3. If eventHandler's value is an internal raw uncompiled handler, then:
    // NB: The Rust bindings run the substeps, see web_dom_uncompiled_event_handler().
    if (event_handler.value.has<Utf16String>()) {
        uncompiled_handler = { this, &event_handler, event_handler_iterator->key.raw_identity() };
        return nullptr;
    }

    // 4. Return eventHandler's value.
    return event_handler.value.get<GC::Ptr<WebIDL::CallbackType>>().ptr();
}

// Steps 3.1 to 3.6 of https://html.spec.whatwg.org/multipage/webappapis.html#getting-the-current-value-of-the-event-handler,
// for the Rust bindings, which compile the event handler, in Libraries/LibWeb/Bindings/Rust/src/dom/event_handlers.rs:
// writes element (null if there is none), document, form owner (null if there is none), settings object, and body, an
// AK::Utf16String that the event handler lends, and returns false if scripting is disabled for document.
bool web_dom_uncompiled_event_handler(UncompiledEventHandler const& uncompiled_handler, EventTarget** element_out, EventTarget** document_out, EventTarget** form_owner_out, HTML::EnvironmentSettingsObject** settings_object_out, FlatPtr* body_out)
{
    auto& event_target = *uncompiled_handler.event_target;

    // 1. If eventTarget is an element, then let element be eventTarget, and document be element's node document.
    //    Otherwise, eventTarget is a Window object, let element be null, and document be eventTarget's associated Document.
    GC::Ptr<Element> element;
    GC::Ptr<Document> document;

    if (auto* element_event_target = as_if<Element>(event_target)) {
        element = element_event_target;
        document = &element_event_target->document();
    } else {
        auto& window_event_target = as<HTML::Window>(event_target);
        document = window_event_target.associated_document();
    }

    VERIFY(document);

    // 2. If scripting is disabled for document, then return null.
    if (document->is_scripting_disabled())
        return false;

    // 3. Let body be the uncompiled script body in eventHandler's value.
    *body_out = uncompiled_handler.event_handler->value.get<Utf16String>().raw_identity();

    // FIXME: 4. Let location be the location where the script body originated, as given by eventHandler's value.

    // 5. If element is not null and element has a form owner, let form owner be that form owner. Otherwise, let form owner be null.
    GC::Ptr<HTML::HTMLFormElement> form_owner;
    if (auto* form_associated_element = as_if<HTML::FormAssociatedElement>(element.ptr())) {
        if (auto* form = form_associated_element->form())
            form_owner = form;
    }

    // 6. Let settings object be the relevant settings object of document.
    *settings_object_out = &document->relevant_settings_object();

    *element_out = element.ptr();
    *document_out = document.ptr();
    *form_owner_out = form_owner.ptr();
    return true;
}

// Sets the value of the event handler to the callback, or to null, for the Rust bindings.
void web_dom_set_event_handler_value(HTML::EventHandler& event_handler, WebIDL::CallbackType* value)
{
    event_handler.value = GC::Ptr<WebIDL::CallbackType> { value };
}

// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-attributes:event-handler-idl-attributes-3
void EventTarget::set_event_handler_attribute(Utf16FlyString const& name, GC::Ptr<WebIDL::CallbackType> value)
{
    // 1. Let eventTarget be the result of determining the target of an event handler given this object and name.
    auto event_target = determine_target_of_event_handler(*this, name);

    // 2. If eventTarget is null, then return.
    if (!event_target)
        return;

    // 3. If the given value is null, then deactivate an event handler given eventTarget and name.
    if (!value) {
        event_target->deactivate_event_handler(name);
        return;
    }

    // 4. Otherwise:
    //  1. Let handlerMap be eventTarget's event handler map.
    auto& handler_map = event_target->ensure_data().event_handler_map;

    //  2. Let eventHandler be handlerMap[name].
    auto event_handler_iterator = handler_map.find(name);

    //  3. Set eventHandler's value to the given value.
    if (event_handler_iterator == handler_map.end()) {
        // NOTE: See the optimization comment in get_current_value_of_event_handler about why this is done.
        auto new_event_handler = GC::Heap::the().allocate<HTML::EventHandler>(*value);

        //  4. Activate an event handler given eventTarget and name.
        // Optimization: We pass in the event handler here instead of having activate_event_handler do another hash map lookup just to get the same object.
        //               This handles a new event handler while the other path handles an existing event handler. As such, both paths must have their own
        //               unique call to activate_event_handler.
        event_target->activate_event_handler(name, *new_event_handler);

        handler_map.set(name, new_event_handler);
        return;
    }

    auto& event_handler = event_handler_iterator->value;

    event_handler->value = GC::Ptr(value);

    //  4. Activate an event handler given eventTarget and name.
    //  NOTE: See the optimization comment above.
    event_target->activate_event_handler(name, *event_handler);
}

// The event handler IDL attribute getter for script of a wrapper world other than the main one, as
// event_handler_attribute() is for the main world.
WebIDL::CallbackType* EventTarget::other_world_event_handler_attribute(Utf16FlyString const& name, Bindings::WrapperWorld& world)
{
    // 1. Let eventTarget be the result of determining the target of an event handler given this object and name.
    auto target = determine_target_of_event_handler(*this, name);

    // 2. If eventTarget is null, then return null.
    if (!target)
        return nullptr;

    // 3. Return the result of getting the current value of the event handler given eventTarget and name.
    return target->other_world_event_handler_value(name, world);
}

// Getting the current value of the event handler of a wrapper world other than the main one. Only script of that world
// sets its event handlers, and only to callbacks, so none is uncompiled.
// https://html.spec.whatwg.org/multipage/webappapis.html#getting-the-current-value-of-the-event-handler
WebIDL::CallbackType* EventTarget::other_world_event_handler_value(Utf16FlyString const& name, Bindings::WrapperWorld& world) const
{
    if (!m_data || !m_data->other_world_event_handler_maps)
        return nullptr;
    auto handler_map = m_data->other_world_event_handler_maps->find(world);
    if (handler_map == m_data->other_world_event_handler_maps->end())
        return nullptr;
    auto event_handler = handler_map->value.get(name);
    if (!event_handler.has_value())
        return nullptr;
    return (*event_handler)->value.get<GC::Ptr<WebIDL::CallbackType>>().ptr();
}

// The event handler IDL attribute setter for script of a wrapper world other than the main one, as
// set_event_handler_attribute() is for the main world.
// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-attributes:event-handler-idl-attributes-3
void EventTarget::set_other_world_event_handler_attribute(Utf16FlyString const& name, Bindings::WrapperWorld& world, GC::Ptr<WebIDL::CallbackType> value)
{
    // 1. Let eventTarget be the result of determining the target of an event handler given this object and name.
    auto event_target = determine_target_of_event_handler(*this, name);

    // 2. If eventTarget is null, then return.
    if (!event_target)
        return;

    auto& data = event_target->ensure_data();

    // 3. If the given value is null, then deactivate an event handler given eventTarget and name.
    if (!value) {
        if (!data.other_world_event_handler_maps)
            return;
        auto handler_map = data.other_world_event_handler_maps->find(world);
        if (handler_map == data.other_world_event_handler_maps->end())
            return;
        auto event_handler = handler_map->value.take(name);
        if (!event_handler.has_value())
            return;
        if (auto listener = (*event_handler)->listener)
            event_target->remove_an_event_listener(*listener);
        if (handler_map->value.is_empty())
            data.other_world_event_handler_maps->remove(handler_map);
        return;
    }

    // 4. Otherwise:
    //  1. Let handlerMap be eventTarget's event handler map.
    if (!data.other_world_event_handler_maps)
        data.other_world_event_handler_maps = make<HashMap<GC::Ref<Bindings::WrapperWorld>, HashMap<Utf16FlyString, GC::Ref<HTML::EventHandler>>>>();
    auto& handler_map = data.other_world_event_handler_maps->ensure(world);

    //  2. Let eventHandler be handlerMap[name].
    //  3. Set eventHandler's value to the given value.
    auto& event_handler = handler_map.ensure(name, [&] { return GC::Heap::the().allocate<HTML::EventHandler>(*value); });
    event_handler->value = GC::Ptr(value);

    //  4. Activate an event handler given eventTarget and name.
    event_target->activate_event_handler(name, *event_handler, &world);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#activate-an-event-handler
// NB: The listener of an event handler of other_world, a wrapper world other than the main one, runs the event handler
//     processing algorithm with the event handler of that world.
void EventTarget::activate_event_handler(Utf16FlyString const& name, HTML::EventHandler& event_handler, Bindings::WrapperWorld* other_world)
{
    // 1. Let handlerMap be eventTarget's event handler map.
    // 2. Let eventHandler be handlerMap[name].
    // NOTE: These are achieved by using the passed in event handler.

    // 3. If eventHandler's listener is not null, then return.
    if (event_handler.listener)
        return;

    // 4. Let callback be the result of creating a Web IDL EventListener instance representing a reference to a function of one argument that executes the steps of the event handler processing algorithm, given eventTarget, name, and its argument.
    //    The EventListener's callback context can be arbitrary; it does not impact the steps of the event handler processing algorithm. [DOM]
    // NB: The Rust bindings create the callback, in Libraries/LibWeb/Bindings/Rust/src/dom/event_handlers.rs, in the
    //     realm of the event handler's value if that is a callback, and otherwise in the realm of the relevant settings
    //     object of the document of eventTarget, an element or a Window, whose handler is uncompiled.
    WebIDL::CallbackType* value = nullptr;
    if (auto* callback = event_handler.value.get_pointer<GC::Ptr<WebIDL::CallbackType>>())
        value = callback->ptr();
    HTML::EnvironmentSettingsObject* settings_object = nullptr;
    if (!value) {
        if (auto* node = as_if<Node>(this))
            settings_object = &node->document().relevant_settings_object();
        else
            settings_object = &as<HTML::Window>(*this).associated_document().relevant_settings_object();
    }
    auto& callback = *web_dom_create_event_handler_listener_callback(value, settings_object, other_world);

    // 5. Let listener be a new event listener whose type is the event handler event type corresponding to eventHandler and callback is callback.
    auto listener = GC::Heap::the().allocate<DOMEventListener>();
    listener->type = name;
    listener->callback = IDLEventListener::create(callback);

    // 6. Add an event listener with eventTarget and listener.
    add_an_event_listener(*listener);

    // 7. Set eventHandler's listener to listener.
    event_handler.listener = listener;
}

void EventTarget::deactivate_event_handler(Utf16FlyString const& name)
{
    // 1. Let handlerMap be eventTarget's event handler map.
    auto& handler_map = ensure_data().event_handler_map;

    // 2. Let eventHandler be handlerMap[name].
    auto event_handler_iterator = handler_map.find(name);

    // NOTE: See the optimization comment in get_current_value_of_event_handler about why this is done.
    if (event_handler_iterator == handler_map.end())
        return;

    auto& event_handler = event_handler_iterator->value;

    // 4. Let listener be eventHandler's listener. (NOTE: Not necessary)

    // 5. If listener is not null, then remove an event listener with eventTarget and listener.
    if (event_handler->listener) {
        remove_an_event_listener(*event_handler->listener);
    }

    // 6. Set eventHandler's listener to null.
    event_handler->listener = nullptr;

    // 3. Set eventHandler's value to null.
    // NOTE: This is done out of order since our equivalent of setting value to null is removing the event handler from the map.
    //       Given that event_handler is a reference to an entry, this would invalidate event_handler if we did it in order.
    handler_map.remove(event_handler_iterator);
}

// https://dom.spec.whatwg.org/#remove-all-event-listeners
void EventTarget::remove_all_event_listeners()
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/event_listeners.rs.
    RustFFI::rust_dom_remove_all_event_listeners(this);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#erase-all-event-listeners-and-handlers
void EventTarget::erase_all_event_listeners_and_handlers()
{
    if (!m_data)
        return;

    // 1. If eventTarget has an associated event handler map, then for each name -> eventHandler of eventTarget's
    //    associated event handler map, deactivate an event handler given eventTarget and name.
    // NB: Deactivating an event handler removes it from the map, so collect the names up front.
    for (auto const& name : m_data->event_handler_map.keys())
        deactivate_event_handler(name);
    // NB: The event handlers of the other wrapper worlds go too, whose listeners the next step removes.
    m_data->other_world_event_handler_maps = nullptr;

    // 2. Remove all event listeners given eventTarget.
    remove_all_event_listeners();
}

// Steps 2 to 5 of https://html.spec.whatwg.org/multipage/webappapis.html#the-event-handler-processing-algorithm, given
// the event's currentTarget and type, for the rest of the algorithm in the Rust bindings, in
// Libraries/LibWeb/Bindings/Rust/src/dom/event_handler_processing.rs. For an event handler whose value is an internal
// raw uncompiled handler, writes it to uncompiled_handler and returns null, and the bindings run the steps from step 3
// on through web_dom_event_handler_callback_for_event() once they have compiled it.
WebIDL::CallbackType* web_dom_current_event_handler_for_event(Event& event, UncompiledEventHandler* uncompiled_handler, Bindings::RustInterfaceCell** special_error_event, Bindings::RustInterfaceCell** before_unload_event, bool* is_beforeunload)
{
    // 2. Let callback be the result of getting the current value of the event handler given eventTarget and name.
    auto* callback = event.current_target()->event_handler_value(event.type(), *uncompiled_handler);

    // 3. If callback is null, then return.
    if (!callback)
        return nullptr;

    return web_dom_event_handler_callback_for_event(event, *callback, special_error_event, before_unload_event, is_beforeunload);
}

// Steps 2 to 5 of the event handler processing algorithm, as web_dom_current_event_handler_for_event() runs them, for
// the listener of an event handler of a wrapper world other than the main one.
WebIDL::CallbackType* web_dom_current_other_world_event_handler_for_event(Event& event, Bindings::WrapperWorld& world, Bindings::RustInterfaceCell** special_error_event, Bindings::RustInterfaceCell** before_unload_event, bool* is_beforeunload)
{
    // 2. Let callback be the result of getting the current value of the event handler given eventTarget and name.
    auto* callback = event.current_target()->other_world_event_handler_value(event.type(), world);

    // 3. If callback is null, then return.
    if (!callback)
        return nullptr;

    return web_dom_event_handler_callback_for_event(event, *callback, special_error_event, before_unload_event, is_beforeunload);
}

// Steps 4 and 5 of https://html.spec.whatwg.org/multipage/webappapis.html#the-event-handler-processing-algorithm, given
// callback, see web_dom_current_event_handler_for_event().
WebIDL::CallbackType* web_dom_event_handler_callback_for_event(Event& event, WebIDL::CallbackType& callback, Bindings::RustInterfaceCell** special_error_event, Bindings::RustInterfaceCell** before_unload_event, bool* is_beforeunload)
{
    auto& event_target = *event.current_target();
    auto const& name = event.type();

    // 4. If callback's associated realm's global object is a Window object whose associated Document is not fully
    //    active, then return.
    if (auto* window = Bindings::window_from_callback(callback); window && !window->associated_document().is_fully_active())
        return nullptr;

    // 5. Let special error event handling be true if event is an ErrorEvent object, event's type is error, and event's currentTarget implements the WindowOrWorkerGlobalScope mixin.
    //    Otherwise, let special error event handling be false.
    if (name == HTML::EventNames::error && is<HTML::WindowOrWorkerGlobalScopeMixin>(event_target))
        *special_error_event = event.rust_event_owner(Bindings::InterfaceName::ErrorEvent);

    // NB: Step 7 processes the return value of a BeforeUnloadEvent of type beforeunload.
    *is_beforeunload = name == HTML::EventNames::beforeunload;
    *before_unload_event = event.rust_event_owner(Bindings::InterfaceName::BeforeUnloadEvent);

    return &callback;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-attributes:concept-element-attributes-change-ext
void EventTarget::element_event_handler_attribute_changed(Utf16FlyString const& local_name, Optional<Utf16String> const& value)
{
    // NOTE: Step 1 of this algorithm was handled in HTMLElement::attribute_changed.

    auto event_name = event_name_from_event_handler_attribute_local_name(local_name);
    if (!event_name.has_value())
        return;

    // 2. Let eventTarget be the result of determining the target of an event handler given element and localName.
    // NOTE: element is `this`.
    auto* event_target = determine_target_of_event_handler(*this, *event_name);

    // 3. If eventTarget is null, then return.
    if (!event_target)
        return;

    // 4. If value is null, then deactivate an event handler given eventTarget and localName.
    if (!value.has_value()) {
        event_target->deactivate_event_handler(*event_name);
        return;
    }

    // 5. Otherwise:
    //  1. If the Should element's inline behavior be blocked by Content Security Policy? algorithm returns "Blocked" when executed upon element, "script attribute", and value, then return. [CSP]
    auto& this_as_element = as<DOM::Element>(*this);
    if (ContentSecurityPolicy::should_elements_inline_type_behavior_be_blocked_by_content_security_policy(
            this_as_element,
            ContentSecurityPolicy::Directives::Directive::InlineType::ScriptAttribute,
            value.value())
        == ContentSecurityPolicy::Directives::Directive::Result::Blocked) {
        dbgln("EventTarget: Refusing to add inline event handler as it violates the Content Security Policy.");
        return;
    }

    //  2. Let handlerMap be eventTarget's event handler map.
    auto& handler_map = event_target->ensure_data().event_handler_map;

    //  3. Let eventHandler be handlerMap[localName].
    auto event_handler_iterator = handler_map.find(*event_name);

    //  FIXME: 4. Let location be the script location that triggered the execution of these steps.

    //  FIXME: 5. Set eventHandler's value to the internal raw uncompiled handler value/location.
    //            (This currently sets the value to the uncompiled source code instead of the named struct)

    // NOTE: See the optimization comments in set_event_handler_attribute.

    if (event_handler_iterator == handler_map.end()) {
        auto new_event_handler = GC::Heap::the().allocate<HTML::EventHandler>(*value);

        //  6. Activate an event handler given eventTarget and name.
        event_target->activate_event_handler(*event_name, *new_event_handler);

        handler_map.set(*event_name, new_event_handler);
        return;
    }

    auto& event_handler = event_handler_iterator->value;

    //  6. Activate an event handler given eventTarget and name.
    event_handler->value = *value;
    event_target->activate_event_handler(*event_name, *event_handler);
}

bool EventTarget::dispatch_event(Event& event)
{
    // https://html.spec.whatwg.org/multipage/interaction.html#activation-triggering-input-event
    auto is_activation_triggering_input_event = [&]() -> bool {
        // An activation triggering input event is any event whose isTrusted attribute is true and whose type is one of:
        if (!event.is_trusted())
            return false;

        // keydown, provided the key is neither the Esc key nor a shortcut key reserved by the user agent.
        if (event.type() == UIEvents::EventNames::keydown)
            return UIEvents::keyboard_event_key_code(event) != static_cast<u32>(UIEvents::KeyCode::Key_Escape);

        // mousedown.
        if (event.type() == UIEvents::EventNames::mousedown)
            return true;

        // pointerdown, provided the event's pointerType is "mouse".
        if (event.type() == UIEvents::EventNames::pointerdown) {
            if (auto pointer_type = UIEvents::pointer_event_pointer_type(event); pointer_type.has_value())
                return *pointer_type == u"mouse"sv;
        }

        // pointerup, provided the event's pointerType is not "mouse".
        if (event.type() == UIEvents::EventNames::pointerup) {
            if (auto pointer_type = UIEvents::pointer_event_pointer_type(event); pointer_type.has_value())
                return *pointer_type != u"mouse"sv;
        }

        // touchend.
        if (event.type() == UIEvents::EventNames::touchend)
            return true;

        return false;
    };

    // https://html.spec.whatwg.org/multipage/interaction.html#user-activation-processing-model
    // When a user interaction causes firing of an activation triggering input event in a Document document,
    // the user agent must perform the following activation notification steps before dispatching the event:
    if (is_activation_triggering_input_event()) {
        GC::Ptr<Document> document = [&]() -> GC::Ptr<Document> {
            if (auto* window = as_if<HTML::Window>(*this))
                return window->associated_document();
            if (auto* node = as_if<Node>(*this))
                return node->document();
            return nullptr;
        }();

        if (document)
            HTML::Window::run_activation_notification_steps(*document);
    }

    return EventDispatcher::dispatch(*this, event);
}

bool EventTarget::has_event_listener(Utf16FlyString const& type) const
{
    if (!may_have_event_listener(event_type_summary_bit(type)))
        return false;
    return any_of(event_listeners(), [&type](auto const& listener) { return listener->type == type; });
}

Vector<Utf16FlyString> EventTarget::event_types_of_event_listeners() const
{
    Vector<Utf16FlyString> types;
    for (auto const& listener : event_listeners()) {
        if (!types.contains_slow(listener->type))
            types.append(listener->type);
    }
    return types;
}

bool EventTarget::has_blocking_wheel_event_listener() const
{
    return any_of(event_listeners(), [](auto const& listener) { return is_blocking_wheel_event_listener(*listener); });
}

bool EventTarget::has_blocking_keyboard_event_listener() const
{
    return any_of(event_listeners(), [](auto const& listener) { return is_blocking_keyboard_event_listener(*listener); });
}

bool EventTarget::has_activation_behavior() const
{
    return false;
}

void EventTarget::activation_behavior(Event const&)
{
}

auto EventTarget::ensure_data() -> Data&
{
    if (!m_data)
        m_data = make<Data>();
    return *m_data;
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
