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
void web_bindings_preserve_identity_of_platform_object(JSObject*);
void web_bindings_finalize_platform_object(JSObject*);
void web_bindings_preserve_wrapper_after_adding_an_own_property(JSObject*);
void* web_bindings_dom_exception_error_data(JSObject*);
bool web_bindings_is_main_world_document_wrapper(JSObject*);
bool web_bindings_wrappable_for_each_supported_property_name(Wrappable*, void* context, bool (*callback)(void* context, FlatPtr name));
bool web_bindings_wrappable_is_supported_property_name(Wrappable*, FlatPtr name);
}

// Preserves the wrapper so that an own property that script added to it stays alive as long as the wrappable does.
void web_bindings_preserve_wrapper_after_adding_an_own_property(JSObject* abi_wrapper)
{
    auto& object = wrapper_from_abi(abi_wrapper);
    if (!wrapper_realm(object).host_defined())
        return;
    if (auto* wrappable = wrappable_of(object)) {
        preserve_wrapper(*wrappable, object);
        // Preservation is one-shot and sticky (append-only per wrapper), so once a
        // non-legacy wrapper has been preserved there is no reason to keep routing its
        // expando writes through the slow add-own-property path: clearing the flag lets
        // subsequent adds use the AddOwnProperty inline cache. Legacy platform objects
        // keep the slow path, since their named-property visibility is impl-data-dependent
        // rather than shape-dependent and must not be bypassed by the cache.
        if (!legacy_platform_object_info_of(object))
            object.clear_requires_slow_add_own_property();
    }
}

// The preserve_identity hook of wrappers: script made the identity of the wrapper outlive the references to it, so the
// wrapper must not be dropped and recreated anymore.
void web_bindings_preserve_identity_of_platform_object(JSObject* abi_wrapper)
{
    auto& wrapper = wrapper_from_abi(abi_wrapper);
    if (!wrapper_realm(wrapper).host_defined())
        return;
    if (auto* wrappable = wrappable_of(wrapper))
        preserve_wrapper(*wrappable, wrapper);
}

// The finalize hook of every wrapper host class, which removes the wrapper from its world.
void web_bindings_finalize_platform_object(JSObject* abi_wrapper)
{
    auto& wrapper = wrapper_from_abi(abi_wrapper);
    auto* wrappable = wrappable_of(wrapper);
    if (!wrappable)
        return;

    auto& realm = wrapper_realm(wrapper);
    if (realm.host_defined())
        host_defined_wrapper_world(realm).clear_wrapper(*wrappable, wrapper);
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
