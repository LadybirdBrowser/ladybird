/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/GlobalObject.h>
#include <LibWeb/Bindings/PlatformObject.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/CrossOrigin/AbstractOperations.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/RemoteNavigable.h>
#include <LibWeb/HTML/RemoteWindow.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(WindowProxy);

// The internal methods of the exotic object, which the Rust bindings define in
// Libraries/LibWeb/Bindings/Rust/src/html/window_proxy.rs.
extern "C" JSHostObjectHooks const web_html_window_proxy_hooks;

constexpr JSHostClass window_proxy_host_class = JS::make_host_class(JS_HOST_CLASS_OBJECT, "WindowProxy"sv, nullptr, &web_html_window_proxy_hooks, nullptr,
    Bindings::platform_object_host_class_flags
        | JS_HOST_CLASS_MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS
        | JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE
        | JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS);

// NB: Direct getters read the wrappable slot of any platform object without checking what it holds, so it stays null
//     here. [[Window]] is not an implementation object that this proxy wraps.
GC::Ref<WindowProxy> WindowProxy::create(JS::Realm& realm)
{
    auto object = JS::HostObject::create(realm, window_proxy_host_class, nullptr);
    auto window_proxy = realm.create<WindowProxy>(object);
    object->set_host_data(window_proxy);
    return window_proxy;
}

WindowProxy::WindowProxy(GC::Ref<JS::HostObject> object)
    : m_object(object)
{
}

JS::Realm& WindowProxy::realm() const
{
    return m_object->shape().realm();
}

void WindowProxy::visit_edges(JS::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_object);
    visitor.visit(m_window);
    visitor.visit(m_remote_window);
    visitor.visit(m_cross_origin_window_wrapper);
}

void WindowProxy::set_window(GC::Ref<Window> window)
{
    m_window = move(window);
    m_remote_window = nullptr;
    m_cross_origin_window_wrapper = nullptr;

    if (!is_of_main_world()) {
        m_object->set_prototype(nullptr);
        return;
    }

    // OPTIMIZATION: Model the current Window wrapper as an engine-internal
    // prototype of the stable WindowProxy. WindowProxy's [[GetPrototypeOf]]
    // still exposes Window's public prototype, while ordinary property caches
    // can guard and load through this hidden link. Retargeting the proxy after
    // navigation changes its shape and invalidates those caches naturally.

    // The proxy's shape keeps its realm alive, so it follows the Window instead of pinning the realm it was created in.
    auto& window_realm = m_window->principal_realm();
    auto& window_wrapper = Bindings::platform_object_for_window(*m_window, window_realm);
    m_object->set_realm_and_prototype(window_realm, &window_wrapper);
}

void WindowProxy::set_window(GC::Ref<RemoteWindow> window)
{
    m_window = nullptr;
    set_remote_window_over_provisional_window(window);
}

void WindowProxy::set_remote_window_over_provisional_window(GC::Ref<RemoteWindow> window)
{
    m_remote_window = window;
    m_cross_origin_window_wrapper = nullptr;

    if (!is_of_main_world()) {
        m_object->set_prototype(nullptr);
        return;
    }

    // A Window of another process has no realm here, so the proxy belongs to none instead of pinning the realm of the
    // Window it followed.
    m_object->set_realm_and_prototype(vm().empty_realm(), nullptr);
}

// Only a proxy of the main world stands for a Window of another process, in the empty realm.
bool WindowProxy::is_of_main_world() const
{
    if (&realm() == &vm().empty_realm())
        return true;
    return realm().host_defined() && Bindings::host_defined_wrapper_world(realm()).is_main_world();
}

JS::HostObject& WindowProxy::cross_origin_window_wrapper() const
{
    if (m_cross_origin_window_wrapper)
        return *m_cross_origin_window_wrapper;

    auto& window_wrapper = Bindings::platform_object_for_window(*const_cast<Window*>(m_window.ptr()), realm());
    Bindings::web_bindings_preserve_identity_of_platform_object(reinterpret_cast<JSObject*>(&window_wrapper));
    m_cross_origin_window_wrapper = window_wrapper;
    return window_wrapper;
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
JSObject* web_html_window_proxy_same_origin_window_wrapper(JSObject* object, bool* is_of_main_world);
bool web_html_window_proxy_is_same_origin(JSObject* object);
u32 web_html_window_proxy_document_tree_child_navigable_count(JSObject* object);
bool web_html_window_proxy_document_tree_child_navigable(JSObject* object, u32 index, JSValue* value);
bool web_html_window_proxy_document_tree_child_navigable_target_named(JSObject* object, FlatPtr name, JSValue* value);
JSObject* web_html_window_proxy_cross_origin_object(JSObject* object);
}

static WindowProxy& window_proxy_of(JSObject* object)
{
    return static_cast<WindowProxy&>(*static_cast<JS::HostObject&>(*JS::HostABI::object_from_abi(object)).host_data());
}

static bool is_platform_object_same_origin(WindowProxy const& window_proxy)
{
    if (auto remote_window = window_proxy.remote_window())
        return is_platform_object_same_origin(*remote_window);
    return is_platform_object_same_origin(*window_proxy.window());
}

// W's wrapper in the realm of the WindowProxy, if IsPlatformObjectSameOrigin(W) is true, where W is the value of the
// [[Window]] internal slot of the WindowProxy, and null otherwise.
JSObject* web_html_window_proxy_same_origin_window_wrapper(JSObject* object, bool* is_of_main_world)
{
    auto& window_proxy = window_proxy_of(object);
    if (!is_platform_object_same_origin(window_proxy))
        return nullptr;
    auto& realm = window_proxy.realm();
    *is_of_main_world = Bindings::host_defined_wrapper_world(realm).is_main_world();
    return JS::HostABI::object_to_abi(&Bindings::platform_object_for_window(*window_proxy.window(), realm));
}

// IsPlatformObjectSameOrigin(W).
bool web_html_window_proxy_is_same_origin(JSObject* object)
{
    return is_platform_object_same_origin(window_proxy_of(object));
}

static Vector<GC::Root<Navigable>> document_tree_child_navigables(WindowProxy const& window_proxy)
{
    if (auto remote_window = window_proxy.remote_window())
        return remote_window->document_tree_child_navigables();
    return window_proxy.window()->associated_document().document_tree_child_navigables();
}

static JSValue active_window_proxy_value(Navigable& navigable)
{
    auto window_proxy = navigable.active_window_proxy();
    if (!window_proxy)
        return JS::HostABI::value_to_abi(JS::js_null());
    return JS::HostABI::value_to_abi(&window_proxy->object());
}

// The size of the document-tree child navigables of W's associated Document.
u32 web_html_window_proxy_document_tree_child_navigable_count(JSObject* object)
{
    return document_tree_child_navigables(window_proxy_of(object)).size();
}

// The active WindowProxy of the document-tree child navigable of W's associated Document at the index, sorted in
// ascending order, with navigableA being less than navigableB if navigableA's container was inserted into W's
// associated Document earlier than navigableB's container was, or null if it has none, if there is one at the index.
bool web_html_window_proxy_document_tree_child_navigable(JSObject* object, u32 index, JSValue* value)
{
    // NOTE: children are coming sorted in required order from document_tree_child_navigables()
    auto children = document_tree_child_navigables(window_proxy_of(object));
    if (index >= children.size())
        return false;
    *value = active_window_proxy_value(*children[index]);
    return true;
}

// The active WindowProxy of the named object of W with the name, if the name is in W's document-tree child navigable
// target name property set.
bool web_html_window_proxy_document_tree_child_navigable_target_named(JSObject* object, FlatPtr name, JSValue* value)
{
    auto& window_proxy = window_proxy_of(object);
    auto navigable_property_set = window_proxy.remote_window()
        ? window_proxy.remote_window()->document_tree_child_navigable_target_name_property_set()
        : window_proxy.window()->document_tree_child_navigable_target_name_property_set();
    auto navigable = navigable_property_set.get(Utf16FlyString::from_raw(name));
    if (!navigable.has_value())
        return false;
    *value = active_window_proxy_value(*navigable.value());
    return true;
}

// The object whose [[CrossOriginPropertyDescriptorMap]] CrossOriginGetOwnPropertyHelper(W, P) uses: W's wrapper in the
// realm of the WindowProxy, or for a Window hosted by another process, the WindowProxy object.
JSObject* web_html_window_proxy_cross_origin_object(JSObject* object)
{
    auto& window_proxy = window_proxy_of(object);
    if (window_proxy.remote_window())
        return object;
    return JS::HostABI::object_to_abi(&window_proxy.cross_origin_window_wrapper());
}

}
