/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Root.h>
#include <LibGC/WeakInlines.h>
#include <LibJS/Runtime/Realm.h>
#include <LibWeb/Bindings/PlatformObject.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/WebIDL/ExceptionOr.h>

namespace Web::Bindings {

Wrappable::Wrappable() = default;

Wrappable::Wrappable(EmbedderTypeIdIsWritten tag)
    : JS::Cell(tag)
{
}

Optional<URL::Origin> Wrappable::extract_an_origin() const
{
    return {};
}

Vector<Utf16FlyString> Wrappable::supported_property_names() const
{
    return {};
}

bool Wrappable::is_supported_property_name(Utf16FlyString const& name) const
{
    return supported_property_names().contains_slow(name);
}

GC::Ref<JS::HostObject> Wrappable::create_wrapper(JS::Realm& wrapper_realm)
{
    return create_wrapper_for_wrappable(wrapper_realm, GC::Ref { *this });
}

void Wrappable::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
}

void GCAllocatedWrappable::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visit_preserved_wrapper_edges(visitor);
}

void GCAllocatedWrappable::visit_preserved_wrapper_edges(GC::Cell::Visitor& visitor)
{
    // NB: The wrappers that a world other than the main one preserves are ephemerons of the wrappable in the data of
    //     the world's realm, which the Rust bindings visit.
    if (main_world_wrapper_is_preserved()) {
        VERIFY(m_main_world_wrapper);
        visitor.visit(*m_main_world_wrapper);
    }
}

GC::Ptr<JS::HostObject> Wrappable::cached_main_world_wrapper() const
{
    return reinterpret_cast<JS::HostObject*>(m_main_world_wrapper.ptr().ptr());
}

// Until cache_global_object_wrapper() runs for its realm, a new realm is reachable only through the realm execution
// context that creating it returned, which the GC does not see once it is off the execution context stack. Its global
// object wrapper keeps it alive through the wrapper's shape, so the wrapper stays rooted until then. The realm's agent
// holds the root, so that a realm whose setup never finishes does not leave a root behind that outlives its VM's heap.
static Vector<GC::Root<JS::HostObject>>& global_object_wrappers_of_realms_being_set_up(JS::Realm& realm)
{
    return static_cast<HTML::Agent&>(*realm.vm().agent()).global_object_wrappers_of_realms_being_set_up;
}

GC::Ref<JS::HostObject> create_global_object_wrapper(JS::Realm& wrapper_realm, GC::Ref<Wrappable> wrappable)
{
    // This helper is for JS::Realm::initialize_host_defined_realm() global
    // object callbacks. At that point HostDefined is not installed yet, so the
    // wrapper is created first and cache_global_object_wrapper() must be called
    // after the caller installs HostDefined/intrinsics for the new realm.
    VERIFY(!wrapper_realm.host_defined());
    auto wrapper = wrappable->create_wrapper(wrapper_realm);
    global_object_wrappers_of_realms_being_set_up(wrapper_realm).append(GC::make_root(wrapper));
    return wrapper;
}

GC::Ptr<JS::HostObject> wrap(WrapperWorld& wrapper_world, JS::Realm& preferred_realm, GC::Ptr<Wrappable> wrappable)
{
    if (!wrappable)
        return nullptr;
    return wrap(wrapper_world, preferred_realm, GC::Ref { *wrappable });
}

JS::ThrowCompletionOr<void> set_prototype_of_cached_main_world_wrapper(Wrappable& wrappable, JS::Object& prototype)
{
    if (auto wrapper = wrappable.cached_main_world_wrapper()) {
        // Custom-element construction in an isolated world must not install
        // an isolated-world prototype on any main-world wrapper. The agent
        // ownership invariant guarantees that two main-world cells cannot
        // legitimately meet here.
        if (!wrapper->shape().realm().host_defined() || !prototype.shape().realm().host_defined())
            return {};
        auto& wrapper_world = host_defined_wrapper_world(wrapper->shape().realm());
        auto& prototype_world = host_defined_wrapper_world(prototype.shape().realm());
        if (!wrapper_world.is_main_world() || !prototype_world.is_main_world())
            return {};
        TRY(wrapper->internal_set_prototype_of(&prototype));
    }
    return {};
}

// NB: Declared on the Rust side in Libraries/LibWeb/Bindings/Rust/src/bindings/wrapper.rs.
extern "C" void web_bindings_remember_global_object_wrapper(void* realm);

void cache_global_object_wrapper(JS::Realm& realm)
{
    web_bindings_remember_global_object_wrapper(&realm);

    auto& global_object = realm.global_object();
    global_object_wrappers_of_realms_being_set_up(realm).remove_all_matching([&](auto const& wrapper) {
        return wrapper.ptr() == &global_object;
    });
}

// NB: A WindowProxy is a platform object without a wrappable.
Wrappable* wrappable_impl_from(JS::Object* object)
{
    auto* platform_object = object ? as_platform_object(*object) : nullptr;
    if (!platform_object)
        return nullptr;
    return static_cast<Wrappable*>(platform_object->wrappable().ptr());
}

Wrappable const* wrappable_impl_from(JS::Object const* object)
{
    auto const* platform_object = object ? as_platform_object(*object) : nullptr;
    if (!platform_object)
        return nullptr;
    return static_cast<Wrappable const*>(platform_object->wrappable().ptr());
}

}
