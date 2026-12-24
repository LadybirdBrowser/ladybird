/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibURL/RustIntegration.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/CrossOrigin/AbstractOperations.h>
#include <LibWeb/HTML/CrossOrigin/CrossOriginPropertyDescriptorMap.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/RemoteNavigable.h>
#include <LibWeb/HTML/RemoteWindow.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(WindowProxy);

// What the Rust bindings, in Libraries/LibWeb/Bindings/Rust/src/html/window_proxy.rs, do with the exotic object.
extern "C" {
GC::Cell* web_html_create_window_proxy_object_in_no_realm(WindowProxy*);
void web_html_window_proxy_object_did_change_window(GC::Cell* object, Bindings::Wrappable* window);
}

GC::Ref<WindowProxy> WindowProxy::create()
{
    return GC::Heap::the().allocate<WindowProxy>();
}

GC::Ref<WindowProxy> WindowProxy::create(GC::Ref<RemoteWindow> window)
{
    auto window_proxy = create();
    window_proxy->m_object = web_html_create_window_proxy_object_in_no_realm(window_proxy.ptr());
    window_proxy->set_window(window);
    return window_proxy;
}

WindowProxy::~WindowProxy() = default;

void WindowProxy::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_object);
    visitor.visit(m_window);
    visitor.visit(m_remote_window);
    visitor.visit(m_main_world_window_proxy);
    visitor.visit(m_remote_cross_origin_property_descriptor_map);
}

template<typename Callback>
void WindowProxy::for_each_other_world_window_proxy(Callback callback)
{
    if (m_other_world_window_proxies)
        m_other_world_window_proxies->for_each(callback);
}

void WindowProxy::set_window(GC::Ref<Window> window)
{
    m_window = window;
    m_remote_window = nullptr;
    did_change_window();
    for_each_other_world_window_proxy([&](WindowProxy& window_proxy) {
        window_proxy.set_window(window);
    });
}

void WindowProxy::set_window(GC::Ref<RemoteWindow> window)
{
    m_window = nullptr;
    m_remote_window = window;
    did_change_window();
    for_each_other_world_window_proxy([&](WindowProxy& window_proxy) {
        window_proxy.set_window(window);
    });
}

void WindowProxy::set_remote_window_over_provisional_window(GC::Ref<RemoteWindow> window)
{
    m_remote_window = window;
    did_change_window();
    for_each_other_world_window_proxy([&](WindowProxy& window_proxy) {
        window_proxy.set_remote_window_over_provisional_window(window);
    });
}

WindowProxy& WindowProxy::window_proxy_for(Bindings::WrapperWorld& wrapper_world)
{
    VERIFY(!m_main_world_window_proxy);
    if (wrapper_world.is_main_world())
        return *this;
    if (!m_other_world_window_proxies)
        m_other_world_window_proxies = make<Bindings::WrapperWorldWeakValueCache<WindowProxy>>();
    if (auto window_proxy = m_other_world_window_proxies->get(wrapper_world))
        return *window_proxy;

    auto window_proxy = create();
    window_proxy->m_main_world_window_proxy = this;
    window_proxy->m_window = m_window;
    window_proxy->m_remote_window = m_remote_window;
    m_other_world_window_proxies->set(wrapper_world, window_proxy);
    return *window_proxy;
}

CrossOriginPropertyDescriptorMap& WindowProxy::remote_cross_origin_property_descriptor_map()
{
    VERIFY(m_remote_window);
    if (!m_remote_cross_origin_property_descriptor_map)
        m_remote_cross_origin_property_descriptor_map = heap().allocate<CrossOriginPropertyDescriptorMap>();
    return *m_remote_cross_origin_property_descriptor_map;
}

// NB: The Rust bindings retarget the exotic object at the [[Window]], or at none for a Window of another process. An
//     exotic object they create later starts out at the [[Window]] it has then.
void WindowProxy::did_change_window()
{
    // NB: The map is that of the [[Window]], which is another now.
    m_remote_cross_origin_property_descriptor_map = nullptr;
    if (!m_object)
        return;
    web_html_window_proxy_object_did_change_window(m_object.ptr(), m_remote_window ? nullptr : m_window.ptr());
}

GC::Ptr<BrowsingContext> WindowProxy::associated_browsing_context() const
{
    if (!m_window)
        return nullptr;
    return m_window->browsing_context();
}

GC::Ptr<Navigable> WindowProxy::navigable() const
{
    if (m_remote_window)
        return m_remote_window->navigable();
    if (m_window)
        return m_window->navigable();
    return nullptr;
}

// The state of a WindowProxy that the internal methods of its exotic object, which the Rust bindings define, read.
extern "C" {
GC::Cell* web_html_window_proxy_object(WindowProxy* window_proxy);
void web_html_window_proxy_set_object(WindowProxy* window_proxy, GC::Cell* object);
Bindings::Wrappable* web_html_window_proxy_window(WindowProxy* window_proxy);
Bindings::Wrappable* web_html_window_proxy_same_origin_window(WindowProxy* window_proxy);
bool web_html_window_proxy_is_same_origin(WindowProxy* window_proxy);
u32 web_html_window_proxy_document_tree_child_navigable_count(WindowProxy* window_proxy);
bool web_html_window_proxy_document_tree_child_navigable(WindowProxy* window_proxy, u32 index, WindowProxy** active_window_proxy);
void web_html_window_proxy_document_tree_child_navigables(WindowProxy* window_proxy, void* navigables, void (*on_navigable)(void*, Navigable*));
void web_html_window_proxy_window_origin(WindowProxy* window_proxy, void* origin, void (*on_origin)(void*, URL::FFI::FfiOrigin const*));
}

// The exotic object of the WindowProxy, or null if no realm handed it to script yet.
GC::Cell* web_html_window_proxy_object(WindowProxy* window_proxy)
{
    return window_proxy->object().ptr();
}

// Makes the exotic object that the Rust bindings created for the WindowProxy its own.
void web_html_window_proxy_set_object(WindowProxy* window_proxy, GC::Cell* object)
{
    VERIFY(!window_proxy->object());
    window_proxy->set_object(*object);
}

// W, where W is the value of the [[Window]] internal slot of the WindowProxy, if it is a Window of this process, or
// null otherwise.
Bindings::Wrappable* web_html_window_proxy_window(WindowProxy* window_proxy)
{
    if (window_proxy->remote_window())
        return nullptr;
    return window_proxy->window().ptr();
}

static bool is_platform_object_same_origin(WindowProxy const& window_proxy)
{
    if (auto remote_window = window_proxy.remote_window())
        return is_platform_object_same_origin(*remote_window);
    return is_platform_object_same_origin(*window_proxy.window());
}

// W, if IsPlatformObjectSameOrigin(W) is true, where W is the value of the [[Window]] internal slot of the WindowProxy,
// and null otherwise.
Bindings::Wrappable* web_html_window_proxy_same_origin_window(WindowProxy* window_proxy)
{
    if (!is_platform_object_same_origin(*window_proxy))
        return nullptr;
    return window_proxy->window().ptr();
}

// IsPlatformObjectSameOrigin(W).
bool web_html_window_proxy_is_same_origin(WindowProxy* window_proxy)
{
    return is_platform_object_same_origin(*window_proxy);
}

static Vector<GC::Root<Navigable>> document_tree_child_navigables(WindowProxy const& window_proxy)
{
    if (auto remote_window = window_proxy.remote_window())
        return remote_window->document_tree_child_navigables();
    return window_proxy.window()->associated_document().document_tree_child_navigables();
}

// The size of the document-tree child navigables of W's associated Document.
u32 web_html_window_proxy_document_tree_child_navigable_count(WindowProxy* window_proxy)
{
    return document_tree_child_navigables(*window_proxy).size();
}

// The active WindowProxy of the document-tree child navigable of W's associated Document at the index, sorted in
// ascending order, with navigableA being less than navigableB if navigableA's container was inserted into W's
// associated Document earlier than navigableB's container was, or null if it has none, if there is one at the index.
bool web_html_window_proxy_document_tree_child_navigable(WindowProxy* window_proxy, u32 index, WindowProxy** active_window_proxy)
{
    // NOTE: children are coming sorted in required order from document_tree_child_navigables()
    auto children = document_tree_child_navigables(*window_proxy);
    if (index >= children.size())
        return false;
    *active_window_proxy = children[index]->active_window_proxy().ptr();
    return true;
}

// Calls on_navigable with each document-tree child navigable of W's associated Document, in their order.
void web_html_window_proxy_document_tree_child_navigables(WindowProxy* window_proxy, void* navigables, void (*on_navigable)(void*, Navigable*))
{
    for (auto const& navigable : document_tree_child_navigables(*window_proxy))
        on_navigable(navigables, navigable.ptr());
}

// Calls on_origin with W's origin.
void web_html_window_proxy_window_origin(WindowProxy* window_proxy, void* origin, void (*on_origin)(void*, URL::FFI::FfiOrigin const*))
{
    auto const& window_origin = window_proxy->remote_window()
        ? window_proxy->remote_window()->origin()
        : window_proxy->window()->associated_document().origin();
    URL::RustIntegration::lend_origin_to_ffi(window_origin, [&](auto const& ffi_origin) { on_origin(origin, &ffi_origin); });
}

}
