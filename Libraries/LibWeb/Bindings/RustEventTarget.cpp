/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/Bindings/RustEventTarget.h>
#include <LibWeb/HTML/RemoteWindow.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>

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

bool web_bindings_dispatch_event(DOM::EventTarget* target, DOM::Event* event)
{
    return target->dispatch_event(*event);
}

bool web_bindings_dispatch_event_with_legacy_output_did_listeners_throw_flag(DOM::EventTarget* target, DOM::Event* event)
{
    bool legacy_output_did_listeners_throw_flag = false;
    DOM::RustFFI::rust_dom_dispatch(event, target, target, &legacy_output_did_listeners_throw_flag);
    return legacy_output_did_listeners_throw_flag;
}

// Declared on the Rust side in Libraries/LibWeb/Bindings/Rust/src/bindings/dom_event_target.rs.
extern "C" {

DOM::EventTarget* web_bindings_window_of_window_proxy(HTML::WindowProxy&);
DOM::EventTarget* web_bindings_window_or_remote_window_of_window_proxy(HTML::WindowProxy&, HTML::RemoteWindow** remote_window);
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
