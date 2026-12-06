/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/TypeCasts.h>
#include <LibJS/HostClassBuilder.h>
#include <LibWeb/Bindings/PlatformObject.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/WebIDL/DOMException.h>

namespace Web::Bindings {

JSHostObjectHooks const* legacy_platform_object_hooks()
{
    return &web_bindings_legacy_platform_object_hooks;
}

// What the internal methods of platform objects, which the Rust bindings define in
// Libraries/LibWeb/Bindings/Rust/src/bindings/platform_object.rs, ask LibWeb's C++ for.
extern "C" {
void* web_bindings_dom_exception_error_data(WebIDL::DOMException*);
bool web_bindings_wrappable_for_each_supported_property_name(Wrappable*, void* context, bool (*callback)(void* context, FlatPtr name));
bool web_bindings_wrappable_is_supported_property_name(Wrappable*, FlatPtr name);
}

void* web_bindings_dom_exception_error_data(WebIDL::DOMException* exception)
{
    return &exception->error_data();
}

// Calls the callback with each supported property name, which it lends as the raw word of an AK::Utf16FlyString, until
// the callback returns false. Returns whether it got through every name.
bool web_bindings_wrappable_for_each_supported_property_name(Wrappable* wrappable, void* context, bool (*callback)(void* context, FlatPtr name))
{
    for (auto const& name : wrappable->supported_property_names()) {
        if (!callback(context, name.raw_identity()))
            return false;
    }
    return true;
}

bool web_bindings_wrappable_is_supported_property_name(Wrappable* wrappable, FlatPtr name)
{
    LentUtf16FlyString lent_name { name };
    return wrappable->is_supported_property_name(*lent_name);
}

}
