/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/Bindings/RustEventTarget.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/AbortSignal.h>
#include <LibWeb/DOM/EventDispatcher.h>
#include <LibWeb/HTML/RemoteWindow.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/WebIDL/CallbackType.h>

namespace Web::Bindings {

GC_DEFINE_ALLOCATOR(RustEventTarget);

// NB: One of these is made for each object of an interface implemented in Rust that inherits from EventTarget.
static_assert(sizeof(RustEventTarget) == 56);

GC::Ref<RustEventTarget> RustEventTarget::create()
{
    return GC::Heap::the().allocate<RustEventTarget>();
}

void RustEventTarget::set_owner(RustInterfaceCell& owner, OwnerSteps const& steps)
{
    VERIFY(!m_owner);
    m_owner = owner;
    m_owner_steps = &steps;
}

DOM::EventTarget* RustEventTarget::get_parent(DOM::Event const&)
{
    VERIFY(m_owner);
    return m_owner_steps->get_the_parent(m_owner.ptr());
}

void RustEventTarget::event_listener_list_changed()
{
    if (m_owner_steps && m_owner_steps->event_listener_list_changed)
        m_owner_steps->event_listener_list_changed(m_owner.ptr());
}

RustInterfaceCell* RustEventTarget::rust_interface_owner(InterfaceName& interface_name)
{
    VERIFY(m_owner);
    interface_name = static_cast<InterfaceName>(m_owner_steps->interface_name);
    return m_owner.ptr();
}

void RustEventTarget::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_owner);
}

}

using namespace Web;
using namespace Web::Bindings;

// Declared on the Rust side in Libraries/LibWeb/Bindings/Rust/src/bindings/event_target.rs.
extern "C" {

RustEventTarget* web_bindings_create_event_target();
void web_bindings_set_event_target_owner(RustEventTarget*, RustInterfaceCell* owner, RustEventTarget::OwnerSteps const*);
void web_bindings_set_event_listener_list_changed_steps(RustEventTarget*, RustEventTarget::OwnerSteps const*);
bool web_bindings_has_event_listener(DOM::EventTarget*, ReadonlyBytes type);
bool web_bindings_has_event_listeners(DOM::EventTarget*);
void web_bindings_add_event_listener_without_options(DOM::EventTarget*, ReadonlyBytes type, WebIDL::CallbackType*);
void web_bindings_remove_event_listener_without_options(DOM::EventTarget*, ReadonlyBytes type, WebIDL::CallbackType*);
bool web_bindings_dispatch_event(DOM::EventTarget*, DOM::Event*);
bool web_bindings_dispatch_event_with_legacy_output_did_listeners_throw_flag(DOM::EventTarget*, DOM::Event*);
}

RustEventTarget* web_bindings_create_event_target()
{
    return RustEventTarget::create().ptr();
}

void web_bindings_set_event_target_owner(RustEventTarget* event_target, RustInterfaceCell* owner, RustEventTarget::OwnerSteps const* steps)
{
    event_target->set_owner(*owner, *steps);
}

void web_bindings_set_event_listener_list_changed_steps(RustEventTarget* event_target, RustEventTarget::OwnerSteps const* steps)
{
    event_target->set_event_listener_list_changed_steps(*steps);
}

bool web_bindings_has_event_listener(DOM::EventTarget* event_target, ReadonlyBytes type)
{
    return event_target->has_event_listener(Utf16FlyString::from_utf8_without_validation(type));
}

bool web_bindings_has_event_listeners(DOM::EventTarget* event_target)
{
    return event_target->has_event_listeners();
}

void web_bindings_add_event_listener_without_options(DOM::EventTarget* target, ReadonlyBytes type, WebIDL::CallbackType* callback)
{
    target->add_event_listener(Utf16FlyString::from_utf8_without_validation(type), *callback, {});
}

void web_bindings_remove_event_listener_without_options(DOM::EventTarget* target, ReadonlyBytes type, WebIDL::CallbackType* callback)
{
    target->remove_event_listener(Utf16FlyString::from_utf8_without_validation(type), *callback, {});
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

// Declared on the Rust side in Libraries/LibWeb/Bindings/Rust/src/bindings/dom_event_target.rs.
extern "C" {

DOM::EventTarget* web_bindings_window_of_window_proxy(HTML::WindowProxy&);
DOM::EventTarget* web_bindings_window_or_remote_window_of_window_proxy(HTML::WindowProxy&, HTML::RemoteWindow** remote_window);
void web_bindings_append_event_listener(DOM::EventTarget*, size_t type, GC::ForeignCell* callback, HTML::EnvironmentSettingsObject* callback_context, bool capture, bool passive, bool once, DOM::AbortSignal* signal);
}

DOM::EventTarget* web_bindings_window_of_window_proxy(HTML::WindowProxy& window_proxy)
{
    return window_proxy.window().ptr();
}

DOM::EventTarget* web_bindings_window_or_remote_window_of_window_proxy(HTML::WindowProxy& window_proxy, HTML::RemoteWindow** remote_window)
{
    *remote_window = nullptr;
    if (auto remote = window_proxy.remote_window()) {
        *remote_window = remote.ptr();
        return nullptr;
    }
    return window_proxy.window().ptr();
}

void web_bindings_append_event_listener(DOM::EventTarget* target, size_t type, GC::ForeignCell* callback, HTML::EnvironmentSettingsObject* callback_context, bool capture, bool passive, bool once, DOM::AbortSignal* signal)
{
    auto listener = GC::Heap::the().allocate<DOM::DOMEventListener>();
    listener->type = Utf16FlyString::from_raw(static_cast<FlatPtr>(type));
    listener->inline_callback_context = *callback_context;
    listener->inline_callback_object = *callback;
    listener->signal = signal;
    listener->set_capture(capture);
    listener->set_passive(passive);
    listener->set_once(once);
    target->append_event_listener(*listener);
}
