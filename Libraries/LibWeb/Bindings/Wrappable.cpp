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

JS::Object& wrap(JS::Realm& realm, Wrappable& wrappable)
{
    return *web_bindings_wrap(&realm, &wrappable);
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
