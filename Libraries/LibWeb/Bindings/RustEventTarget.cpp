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

RustEventTarget::RustEventTarget()
{
    // NB: Rust reads a RustEventTarget as the RustEventTargetPrefix it starts with.
    static_assert(offsetof(RustEventTarget, m_core) == offsetof(DOM::RustFFI::RustEventTargetPrefix, core));

    // NB: The core starts after all of the base class, and not in its tail padding, where only the Itanium ABI could
    //     place it.
    static_assert(offsetof(RustEventTarget, m_core) >= sizeof(DOM::EventTarget));

    set_event_target_core_flag(DOM::RustFFI::EVENT_TARGET_IS_RUST_EVENT_TARGET);
}

void RustEventTarget::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_core.owner);
}

}

using namespace Web;
using namespace Web::Bindings;

// Declared on the Rust side in Libraries/LibWeb/Bindings/Rust/src/bindings/event_target.rs.
extern "C" {

RustEventTarget* web_bindings_create_event_target();
}

RustEventTarget* web_bindings_create_event_target()
{
    return RustEventTarget::create().ptr();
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
