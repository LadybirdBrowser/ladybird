/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/Realm.h>
#include <LibWeb/Bindings/RustEventTarget.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/AbortSignal.h>
#include <LibWeb/DOM/EventDispatcher.h>
#include <LibWeb/DOM/IDLEventListener.h>
#include <LibWeb/DOM/Utils.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/WebIDL/CallbackType.h>

// Defined by the generated Rust bindings.
extern "C" JSObject* web_rust_bindings_wrap(JSVM*, void* realm, u16 interface_name, void* cell);

namespace Web::Bindings {

GC_DEFINE_ALLOCATOR(RustEventTarget);
GC_DEFINE_ALLOCATOR(RustEvent);
GC_DEFINE_ALLOCATOR(RustUIEvent);
GC_DEFINE_ALLOCATOR(RustMouseEvent);

static GC::Ref<JS::HostObject> wrapper_of_owner(JS::Realm& realm, InterfaceName interface_name, RustInterfaceCell& owner)
{
    auto* wrapper = web_rust_bindings_wrap(JS::HostABI::vm_to_abi(realm.vm()), &realm, to_underlying(interface_name), &owner);
    return as<JS::HostObject>(*JS::HostABI::object_from_abi(wrapper));
}

GC::Ref<RustEventTarget> RustEventTarget::create()
{
    return GC::Heap::the().allocate<RustEventTarget>();
}

void RustEventTarget::set_owner(InterfaceName interface_name, RustInterfaceCell& owner, GetTheParent get_the_parent)
{
    VERIFY(!m_owner);
    m_owner_interface_name = interface_name;
    m_owner = owner;
    m_get_the_parent = get_the_parent;
}

DOM::EventTarget* RustEventTarget::get_parent(DOM::Event const&)
{
    VERIFY(m_owner);
    return m_get_the_parent(m_owner.ptr());
}

void RustEventTarget::event_listener_list_changed()
{
    if (m_event_listener_list_changed)
        m_event_listener_list_changed(m_owner.ptr());
}

GC::Ref<JS::HostObject> RustEventTarget::create_wrapper(JS::Realm& realm)
{
    VERIFY(m_owner);
    return wrapper_of_owner(realm, m_owner_interface_name, *m_owner);
}

void RustEventTarget::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_owner);
}

GC::Ref<RustEvent> RustEvent::create(Utf16FlyString const& type, DOM::EventInit const& event_init, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return GC::Heap::the().allocate<RustEvent>(type, event_init, time_stamp);
}

RustEvent::RustEvent(Utf16FlyString const& type, DOM::EventInit const& event_init, HighResolutionTime::DOMHighResTimeStamp time_stamp)
    : DOM::Event(type, event_init, time_stamp)
{
}

void RustEventOwner::set(InterfaceName interface_name, RustInterfaceCell& owner)
{
    VERIFY(!m_cell);
    m_interface_name = interface_name;
    m_cell = owner;
}

RustInterfaceCell* RustEventOwner::get(InterfaceName interface_name) const
{
    return m_interface_name == interface_name ? m_cell.ptr() : nullptr;
}

GC::Ref<JS::HostObject> RustEventOwner::create_wrapper(JS::Realm& realm) const
{
    VERIFY(m_cell);
    return wrapper_of_owner(realm, m_interface_name, *m_cell);
}

void RustEventOwner::visit_edges(GC::Cell::Visitor& visitor)
{
    visitor.visit(m_cell);
}

void RustEvent::set_owner(InterfaceName interface_name, RustInterfaceCell& owner)
{
    m_owner.set(interface_name, owner);
}

GC::Ref<JS::HostObject> RustEvent::create_wrapper(JS::Realm& realm)
{
    return m_owner.create_wrapper(realm);
}

void RustEvent::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    m_owner.visit_edges(visitor);
}

RustInterfaceCell* RustEvent::rust_event_owner(InterfaceName interface_name) const
{
    return m_owner.get(interface_name);
}

GC::Ref<RustUIEvent> RustUIEvent::create(Utf16FlyString const& type, UIEvents::UIEventInit const& event_init, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return GC::Heap::the().allocate<RustUIEvent>(type, event_init, time_stamp);
}

RustUIEvent::RustUIEvent(Utf16FlyString const& type, UIEvents::UIEventInit const& event_init, HighResolutionTime::DOMHighResTimeStamp time_stamp)
    : UIEvent(type, event_init, time_stamp)
{
}

void RustUIEvent::set_owner(InterfaceName interface_name, RustInterfaceCell& owner, Which which)
{
    m_owner.set(interface_name, owner);
    m_which = which;
}

u32 RustUIEvent::which() const
{
    if (!m_which)
        return Base::which();
    return m_which(m_owner.cell());
}

GC::Ref<JS::HostObject> RustUIEvent::create_wrapper(JS::Realm& realm)
{
    return m_owner.create_wrapper(realm);
}

void RustUIEvent::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    m_owner.visit_edges(visitor);
}

RustInterfaceCell* RustUIEvent::rust_event_owner(InterfaceName interface_name) const
{
    return m_owner.get(interface_name);
}

GC::Ref<RustMouseEvent> RustMouseEvent::create(Utf16FlyString const& type, UIEvents::MouseEventOptions const& options, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return GC::Heap::the().allocate<RustMouseEvent>(type, options, page_x, page_y, offset_x, offset_y, time_stamp);
}

RustMouseEvent::RustMouseEvent(Utf16FlyString const& type, UIEvents::MouseEventOptions const& options, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp time_stamp)
    : MouseEvent(type, options, page_x, page_y, offset_x, offset_y, time_stamp)
{
}

void RustMouseEvent::set_owner(InterfaceName interface_name, RustInterfaceCell& owner)
{
    m_owner.set(interface_name, owner);
}

GC::Ref<JS::HostObject> RustMouseEvent::create_wrapper(JS::Realm& realm)
{
    return m_owner.create_wrapper(realm);
}

void RustMouseEvent::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    m_owner.visit_edges(visitor);
}

RustInterfaceCell* RustMouseEvent::rust_event_owner(InterfaceName interface_name) const
{
    return m_owner.get(interface_name);
}

}

using namespace Web;
using namespace Web::Bindings;

// Declared on the Rust side in Libraries/LibWeb/Bindings/Rust/src/bindings/event_target.rs.
extern "C" {

RustEventTarget* web_bindings_create_event_target();
void web_bindings_set_event_target_owner(RustEventTarget*, u16 interface_name, RustInterfaceCell* owner, RustEventTarget::GetTheParent);
void web_bindings_set_event_listener_list_changed_steps(RustEventTarget*, RustEventTarget::EventListenerListChanged);
bool web_bindings_has_event_listener(DOM::EventTarget*, ReadonlyBytes type);
bool web_bindings_has_event_listeners(DOM::EventTarget*);
JSValue web_bindings_event_handler_attribute(RustEventTarget*, ReadonlyBytes name);
void web_bindings_set_event_handler_attribute(RustEventTarget*, ReadonlyBytes name, JSValue);
void web_bindings_add_event_listener(void* realm, DOM::EventTarget*, ReadonlyBytes type, JSObject* callback);
void web_bindings_add_event_listener_without_options(DOM::EventTarget*, ReadonlyBytes type, WebIDL::CallbackType*);
void web_bindings_remove_event_listener_without_options(DOM::EventTarget*, ReadonlyBytes type, WebIDL::CallbackType*);
DOM::Event* web_bindings_create_event(void* realm, ReadonlyBytes type, bool bubbles, bool cancelable, bool composed);
RustEvent* web_bindings_create_rust_event(void* realm, FlatPtr type, bool bubbles, bool cancelable, bool composed);
void web_bindings_set_event_owner(RustEvent*, u16 interface_name, RustInterfaceCell* owner);
void web_bindings_set_mouse_event_owner(RustMouseEvent*, u16 interface_name, RustInterfaceCell* owner);
RustUIEvent* web_bindings_create_rust_ui_event(void* realm, FlatPtr type, bool bubbles, bool cancelable, bool composed, JSObject* view, i32 detail);
void web_bindings_set_ui_event_owner(RustUIEvent*, u16 interface_name, RustInterfaceCell* owner, RustUIEvent::Which);
void web_bindings_ui_event_set_view(RustUIEvent*, JSObject* view);
DOM::EventTarget* web_bindings_event_related_target(DOM::Event*);
void web_bindings_event_set_related_target(DOM::Event*, JSObject* related_target);
void web_bindings_event_set_is_trusted(DOM::Event*, bool is_trusted);
bool web_bindings_dispatch_event(DOM::EventTarget*, DOM::Event*);
bool web_bindings_dispatch_event_with_legacy_output_did_listeners_throw_flag(DOM::EventTarget*, DOM::Event*);
bool web_bindings_event_canceled(DOM::Event*);
void web_bindings_event_set_canceled(DOM::Event*);
bool web_bindings_event_dispatched(DOM::Event*);
FlatPtr web_bindings_event_type(DOM::Event const*);
bool web_bindings_event_is_trusted(DOM::Event const*);
double web_bindings_event_time_stamp(DOM::Event const*);
bool web_bindings_event_cancelable(DOM::Event const*);
void web_bindings_initialize_event(RustEvent*, FlatPtr type, bool bubbles, bool cancelable);
DOM::EventTarget* web_bindings_event_retarget_against_current_target(DOM::Event*, DOM::EventTarget* object);
}

RustEventTarget* web_bindings_create_event_target()
{
    return RustEventTarget::create().ptr();
}

void web_bindings_set_event_target_owner(RustEventTarget* event_target, u16 interface_name, RustInterfaceCell* owner, RustEventTarget::GetTheParent get_the_parent)
{
    event_target->set_owner(static_cast<InterfaceName>(interface_name), *owner, get_the_parent);
}

void web_bindings_set_event_listener_list_changed_steps(RustEventTarget* event_target, RustEventTarget::EventListenerListChanged steps)
{
    event_target->set_event_listener_list_changed_steps(steps);
}

bool web_bindings_has_event_listener(DOM::EventTarget* event_target, ReadonlyBytes type)
{
    return event_target->has_event_listener(Utf16FlyString::from_utf8_without_validation(type));
}

bool web_bindings_has_event_listeners(DOM::EventTarget* event_target)
{
    return event_target->has_event_listeners();
}

// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-idl-attributes
JSValue web_bindings_event_handler_attribute(RustEventTarget* event_target, ReadonlyBytes name)
{
    auto* callback = event_target->event_handler_attribute(Utf16FlyString::from_utf8_without_validation(name));
    if (!callback)
        return JS::HostABI::value_to_abi(JS::js_null());
    return JS::HostABI::value_to_abi(callback->callback.ptr());
}

// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-idl-attributes
void web_bindings_set_event_handler_attribute(RustEventTarget* event_target, ReadonlyBytes name, JSValue raw_value)
{
    // NB: EventHandler is [LegacyTreatNonObjectAsNull], so a value that is not an object sets the handler to null.
    auto value = JS::HostABI::value_from_abi(raw_value);
    GC::Ptr<WebIDL::CallbackType> callback;
    if (value.is_object())
        callback = GC::Heap::the().allocate<WebIDL::CallbackType>(value.as_object(), HTML::incumbent_realm(), WebIDL::OperationReturnsPromise::No);
    event_target->set_event_handler_attribute(Utf16FlyString::from_utf8_without_validation(name), callback);
}

// https://dom.spec.whatwg.org/#add-an-event-listener, for a listener whose callback is the function, with no options.
void web_bindings_add_event_listener(void* realm, DOM::EventTarget* target, ReadonlyBytes type, JSObject* callback)
{
    auto& js_realm = *static_cast<JS::Realm*>(realm);
    auto callback_type = GC::Heap::the().allocate<WebIDL::CallbackType>(*JS::HostABI::object_from_abi(callback), js_realm);
    target->add_event_listener(Utf16FlyString::from_utf8_without_validation(type), DOM::IDLEventListener::create(callback_type), {});
}

void web_bindings_add_event_listener_without_options(DOM::EventTarget* target, ReadonlyBytes type, WebIDL::CallbackType* callback)
{
    target->add_event_listener(Utf16FlyString::from_utf8_without_validation(type), DOM::IDLEventListener::create(*callback), {});
}

void web_bindings_remove_event_listener_without_options(DOM::EventTarget* target, ReadonlyBytes type, WebIDL::CallbackType* callback)
{
    target->remove_event_listener(Utf16FlyString::from_utf8_without_validation(type), DOM::IDLEventListener::create(*callback), {});
}

DOM::Event* web_bindings_create_event(void* realm, ReadonlyBytes type, bool bubbles, bool cancelable, bool composed)
{
    auto& js_realm = *static_cast<JS::Realm*>(realm);
    DOM::EventInit event_init { .bubbles = bubbles, .cancelable = cancelable, .composed = composed };
    return DOM::Event::create(Utf16FlyString::from_utf8_without_validation(type), event_init, HighResolutionTime::current_high_resolution_time(js_realm.global_object())).ptr();
}

RustEvent* web_bindings_create_rust_event(void* realm, FlatPtr type, bool bubbles, bool cancelable, bool composed)
{
    auto& js_realm = *static_cast<JS::Realm*>(realm);
    DOM::EventInit event_init { .bubbles = bubbles, .cancelable = cancelable, .composed = composed };
    auto type_string = Utf16String::from_raw(type);
    return RustEvent::create(Utf16FlyString::from_utf16(type_string.utf16_view()), event_init, HighResolutionTime::current_high_resolution_time(js_realm.global_object())).ptr();
}

void web_bindings_set_event_owner(RustEvent* event, u16 interface_name, RustInterfaceCell* owner)
{
    event->set_owner(static_cast<InterfaceName>(interface_name), *owner);
}

void web_bindings_set_mouse_event_owner(RustMouseEvent* event, u16 interface_name, RustInterfaceCell* owner)
{
    event->set_owner(static_cast<InterfaceName>(interface_name), *owner);
}

RustUIEvent* web_bindings_create_rust_ui_event(void* realm, FlatPtr type, bool bubbles, bool cancelable, bool composed, JSObject* view, i32 detail)
{
    auto& js_realm = *static_cast<JS::Realm*>(realm);
    UIEvents::UIEventInit event_init;
    event_init.bubbles = bubbles;
    event_init.cancelable = cancelable;
    event_init.composed = composed;
    event_init.view = view ? HTML::WindowProxy::from_object(*JS::HostABI::object_from_abi(view)) : nullptr;
    event_init.detail = detail;
    auto type_string = Utf16String::from_raw(type);
    return RustUIEvent::create(Utf16FlyString::from_utf16(type_string.utf16_view()), event_init, HighResolutionTime::current_high_resolution_time(js_realm.global_object())).ptr();
}

void web_bindings_set_ui_event_owner(RustUIEvent* event, u16 interface_name, RustInterfaceCell* owner, RustUIEvent::Which which)
{
    event->set_owner(static_cast<InterfaceName>(interface_name), *owner, which);
}

void web_bindings_ui_event_set_view(RustUIEvent* event, JSObject* view)
{
    event->set_view(view ? HTML::WindowProxy::from_object(*JS::HostABI::object_from_abi(view)) : nullptr);
}

DOM::EventTarget* web_bindings_event_related_target(DOM::Event* event)
{
    return event->related_target().ptr();
}

void web_bindings_event_set_related_target(DOM::Event* event, JSObject* related_target)
{
    event->set_related_target(related_target ? Bindings::impl_from<DOM::EventTarget>(JS::HostABI::object_from_abi(related_target)) : nullptr);
}

void web_bindings_event_set_is_trusted(DOM::Event* event, bool is_trusted)
{
    event->set_is_trusted(is_trusted);
}

bool web_bindings_dispatch_event(DOM::EventTarget* target, DOM::Event* event)
{
    return target->dispatch_event(*event);
}

bool web_bindings_dispatch_event_with_legacy_output_did_listeners_throw_flag(DOM::EventTarget* target, DOM::Event* event)
{
    bool legacy_output_did_listeners_throw_flag = false;
    DOM::EventDispatcher::dispatch(*target, *event, false, legacy_output_did_listeners_throw_flag);
    return legacy_output_did_listeners_throw_flag;
}

bool web_bindings_event_canceled(DOM::Event* event)
{
    return event->cancelled();
}

void web_bindings_event_set_canceled(DOM::Event* event)
{
    event->set_cancelled(true);
}

bool web_bindings_event_dispatched(DOM::Event* event)
{
    return event->dispatched();
}

FlatPtr web_bindings_event_type(DOM::Event const* event)
{
    return event->type().raw_identity();
}

bool web_bindings_event_is_trusted(DOM::Event const* event)
{
    return event->is_trusted();
}

double web_bindings_event_time_stamp(DOM::Event const* event)
{
    return event->time_stamp();
}

bool web_bindings_event_cancelable(DOM::Event const* event)
{
    return event->cancelable();
}

void web_bindings_initialize_event(RustEvent* event, FlatPtr type, bool bubbles, bool cancelable)
{
    auto type_string = Utf16String::from_raw(type);
    event->initialize_event(Utf16FlyString::from_utf16(type_string.utf16_view()), bubbles, cancelable);
}

DOM::EventTarget* web_bindings_event_retarget_against_current_target(DOM::Event* event, DOM::EventTarget* object)
{
    return DOM::retarget(object, event->current_target().ptr());
}

// Declared on the Rust side in Libraries/LibWeb/Bindings/Rust/src/bindings/dom_event_target.rs.
extern "C" {

DOM::EventTarget* web_bindings_window_of_window_proxy(JSObject* object);
void web_bindings_append_event_listener(DOM::EventTarget*, size_t type, JSObject* callback, bool capture, bool passive, bool once, DOM::AbortSignal* signal);
}

DOM::EventTarget* web_bindings_window_of_window_proxy(JSObject* object)
{
    auto* window_proxy = HTML::WindowProxy::from_object(*JS::HostABI::object_from_abi(object));
    if (!window_proxy)
        return nullptr;
    return window_proxy->window().ptr();
}

void web_bindings_append_event_listener(DOM::EventTarget* target, size_t type, JSObject* callback, bool capture, bool passive, bool once, DOM::AbortSignal* signal)
{
    // NB: This makes the IDL callback interface type value of the callback that the bindings converted the callback
    //     argument to, with the incumbent realm as its callback context, which is the realm that was incumbent then.
    //     https://webidl.spec.whatwg.org/#js-callback-interface
    auto callback_type = GC::Heap::the().allocate<WebIDL::CallbackType>(*JS::HostABI::object_from_abi(callback), HTML::incumbent_realm());

    auto listener = GC::Heap::the().allocate<DOM::DOMEventListener>();
    listener->type = Utf16FlyString::from_raw(static_cast<FlatPtr>(type));
    listener->callback = DOM::IDLEventListener::create(callback_type);
    listener->signal = signal;
    listener->set_capture(capture);
    listener->set_passive(passive);
    listener->set_once(once);
    target->append_event_listener(*listener);
}
