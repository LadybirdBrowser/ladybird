/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/WeakInlines.h>
#include <LibJS/HostClassBuilder.h>
#include <LibWeb/Bindings/PlatformObject.h>
#include <LibWeb/Bindings/Wrappable.h>

namespace Web::Bindings {

Wrappable::Wrappable() = default;

Wrappable::Wrappable(EmbedderTypeIdIsWritten tag)
    : GC::Cell(tag)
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

// Defined in Libraries/LibWeb/Bindings/Rust/src/bindings/wrapper.rs.
extern "C" Wrappable* web_bindings_wrappable_of_object(JSObject*);

Wrappable* wrappable_impl_from(JS::Object* object)
{
    return object ? web_bindings_wrappable_of_object(JS::HostABI::object_to_abi(object)) : nullptr;
}

Wrappable const* wrappable_impl_from(JS::Object const* object)
{
    return wrappable_impl_from(const_cast<JS::Object*>(object));
}

}
