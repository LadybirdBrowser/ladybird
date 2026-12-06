/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/TypeCasts.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/Realm.h>
#include <LibWeb/Bindings/PlatformObject.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/WebIDL/DOMException.h>

namespace Web::Bindings {

static JS::Realm& wrapper_realm(JS::HostObject const& wrapper)
{
    return wrapper.shape().realm();
}

static Wrappable* wrappable_of(JS::HostObject const& wrapper)
{
    return static_cast<Wrappable*>(wrapper.wrappable().ptr());
}

static JS::HostObject& wrapper_from_abi(JSObject* wrapper)
{
    return static_cast<JS::HostObject&>(*JS::HostABI::object_from_abi(wrapper));
}

JSHostObjectHooks const* legacy_platform_object_hooks()
{
    return &web_bindings_legacy_platform_object_hooks;
}

// What the internal methods of platform objects, which the Rust bindings define in
// Libraries/LibWeb/Bindings/Rust/src/bindings/platform_object.rs, ask LibWeb's C++ for.
extern "C" {
void* web_bindings_dom_exception_error_data(JSObject*);
bool web_bindings_is_main_world_document_wrapper(JSObject*);
bool web_bindings_wrappable_for_each_supported_property_name(Wrappable*, void* context, bool (*callback)(void* context, FlatPtr name));
bool web_bindings_wrappable_is_supported_property_name(Wrappable*, FlatPtr name);
}

// The error_data hook of DOMException wrappers.
void* web_bindings_dom_exception_error_data(JSObject* wrapper)
{
    return &wrapped_implementation_of<WebIDL::DOMException>(wrapper_from_abi(wrapper)).error_data();
}

bool web_bindings_is_main_world_document_wrapper(JSObject* abi_wrapper)
{
    auto& wrapper = wrapper_from_abi(abi_wrapper);
    return is<DOM::Document>(wrappable_of(wrapper)) && host_defined_wrapper_world(wrapper_realm(wrapper)).is_main_world();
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
