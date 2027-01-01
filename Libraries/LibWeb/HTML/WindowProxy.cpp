/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/RemoteNavigable.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(WindowProxy);

extern "C" {
// Defined in Libraries/LibWeb/Bindings/Rust/src/html/window_proxy.rs.
void web_html_create_window_proxy_object_in_no_realm(WindowProxy*);
void web_html_window_proxy_set_window(WindowProxy*, Window*, RemoteNavigable*);
WindowProxy* web_html_window_proxy_for_wrapper_world(WindowProxy*, GC::ForeignCell&);
// Called by Libraries/LibWeb/Bindings/Rust/src/html/window_proxy.rs.
WindowProxy* web_html_create_window_proxy();
}

WindowProxy* web_html_create_window_proxy()
{
    return WindowProxy::create().ptr();
}

GC::Ref<WindowProxy> WindowProxy::create()
{
    return GC::Heap::the().allocate<WindowProxy>();
}

GC::Ref<WindowProxy> WindowProxy::create(RemoteNavigable& navigable)
{
    auto window_proxy = create();
    web_html_create_window_proxy_object_in_no_realm(window_proxy.ptr());
    window_proxy->set_window(navigable);
    return window_proxy;
}

WindowProxy::WindowProxy()
{
    // NB: Rust reads a WindowProxy as the WindowProxyPrefix it starts with.
    static_assert(offsetof(WindowProxy, m_core) == offsetof(DOM::RustFFI::WindowProxyPrefix, core));
    static_assert(offsetof(WindowProxy, m_core) >= sizeof(GC::Cell));
}

WindowProxy::~WindowProxy() = default;

void WindowProxy::finalize()
{
    Base::finalize();
    DOM::RustFFI::rust_html_destroy_window_proxy_core(&m_core);
}

void WindowProxy::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    DOM::RustFFI::rust_html_trace_window_proxy(&m_core, reinterpret_cast<GCVisitor*>(&visitor));
}

void WindowProxy::set_window(GC::Ref<Window> window)
{
    web_html_window_proxy_set_window(this, window.ptr(), nullptr);
}

void WindowProxy::set_window(RemoteNavigable& navigable)
{
    web_html_window_proxy_set_window(this, nullptr, &navigable);
}

void WindowProxy::set_remote_window_over_provisional_window(RemoteNavigable& navigable)
{
    web_html_window_proxy_set_window(this, this->window().ptr(), &navigable);
}

GC::Ref<WindowProxy> WindowProxy::window_proxy_for(GC::ForeignCell& wrapper_world)
{
    return *web_html_window_proxy_for_wrapper_world(this, wrapper_world);
}

GC::Ptr<BrowsingContext> WindowProxy::associated_browsing_context() const
{
    auto window = this->window();
    if (!window)
        return nullptr;
    return window->browsing_context();
}

GC::Ptr<Navigable> WindowProxy::navigable() const
{
    if (auto remote_navigable = GC::Ptr<RemoteNavigable> { m_core.remote_navigable })
        return remote_navigable->has_been_destroyed() ? nullptr : remote_navigable;
    if (auto window = this->window())
        return window->navigable();
    return nullptr;
}

}

// NB: What Rust/src/html/browsing_context.rs asks of C++.
namespace Web::DOM::RustFFI {

HTML::Navigable* web_html_window_proxy_navigable(void* window_proxy)
{
    return static_cast<HTML::WindowProxy*>(window_proxy)->navigable().ptr();
}

}
