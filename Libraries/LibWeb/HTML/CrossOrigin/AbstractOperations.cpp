/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Variant.h>
#include <LibGC/CellAllocator.h>
#include <LibGC/Heap.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/HTML/CrossOrigin/AbstractOperations.h>
#include <LibWeb/HTML/Location.h>
#include <LibWeb/HTML/RemoteWindow.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>

namespace Web::HTML {

static Optional<Variant<GC::Ref<Location const>, GC::Ref<Window const>, GC::Ref<RemoteWindow const>>> cross_origin_exposed_platform_object(WindowProxy const* window_proxy, Bindings::Wrappable const* wrappable)
{
    // NOTE: A WindowProxy is checked against its [[Window]], which is the Window object the bindings operate on, or the
    //       RemoteWindow standing for one hosted by another process.
    if (window_proxy) {
        if (auto remote_window = window_proxy->remote_window())
            return GC::Ref<RemoteWindow const> { *remote_window };
        if (auto window = window_proxy->window())
            return GC::Ref<Window const> { *window };
    } else if (wrappable) {
        if (auto const* window = as_if<Window>(*wrappable))
            return GC::Ref<Window const> { *window };
        if (auto const* location = as_if<Location>(*wrappable))
            return GC::Ref<Location const> { *location };
    }
    return {};
}

// Called by the Rust bindings, in Libraries/LibWeb/Bindings/Rust/src/html/cross_origin.rs, which perform the security
// check of https://html.spec.whatwg.org/multipage/nav-history-apis.html#integration-with-idl.
extern "C" {
u8 web_html_cross_origin_platform_object_kind(WindowProxy const* window_proxy, Bindings::Wrappable const* wrappable);
}

// What kind of platform object the WindowProxy, or else the wrappable of the platform object, is, as the security check
// sees it: 1 for a Location object and 2 for a Window object (or the WindowProxy of one) that is not same origin-domain
// with the current settings object, and 0 for any other object.
u8 web_html_cross_origin_platform_object_kind(WindowProxy const* window_proxy, Bindings::Wrappable const* wrappable)
{
    auto platform_object = cross_origin_exposed_platform_object(window_proxy, wrappable);
    if (!platform_object.has_value())
        return 0;
    if (platform_object->visit([](auto object) { return is_platform_object_same_origin(*object); }))
        return 0;
    return platform_object->has<GC::Ref<Location const>>() ? 1 : 2;
}

bool is_platform_object_same_origin(Location const& location)
{
    // 1. Return true if the current settings object's origin is same origin-domain with O's relevant settings object's origin, and false otherwise.
    if (auto remote_window = location.remote_window())
        return is_platform_object_same_origin(*remote_window);
    return HTML::current_settings_object().origin().is_same_origin_domain(HTML::relevant_settings_object(*location.window()).origin());
}

bool is_platform_object_same_origin(Window const& window)
{
    // 1. Return true if the current settings object's origin is same origin-domain with O's relevant settings object's origin, and false otherwise.
    return HTML::current_settings_object().origin().is_same_origin_domain(HTML::relevant_settings_object(window).origin());
}

bool is_platform_object_same_origin(RemoteWindow const&)
{
    // 1. Return true if the current settings object's origin is same origin-domain with O's relevant settings object's origin, and false otherwise.
    // NB: O's relevant settings object lives in the process hosting the Window. A document same origin-domain with
    //     it is hosted there too, so no document of this process is.
    return false;
}

GC_DEFINE_ALLOCATOR(CrossOriginPropertyDescriptorMap);

CrossOriginPropertyDescriptorMap::CrossOriginPropertyDescriptorMap()
    : GC::WeakContainer(heap())
{
}

Optional<CrossOriginDescriptor> CrossOriginPropertyDescriptorMap::get(CrossOriginKey const& key) const
{
    return m_descriptors.get(key).copy();
}

void CrossOriginPropertyDescriptorMap::set(CrossOriginKey const& key, CrossOriginDescriptor descriptor)
{
    m_descriptors.set(key, descriptor);
}

void CrossOriginPropertyDescriptorMap::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    for (auto const& [key, descriptor] : m_descriptors) {
        if (!key.current_realm)
            continue;
        auto& current_realm = *GC::as_cell(key.current_realm.ptr().ptr());
        visitor.visit_ephemeron(current_realm, descriptor.first);
        visitor.visit_ephemeron(current_realm, descriptor.second);
    }
}

void CrossOriginPropertyDescriptorMap::remove_dead_cells(Badge<GC::Heap>)
{
    m_descriptors.remove_all_matching([](CrossOriginKey const& key, CrossOriginDescriptor const&) {
        return !key.current_realm || !key.current_realm->is_marked();
    });
}

// Called by the Rust bindings, in Libraries/LibWeb/Bindings/Rust/src/html/cross_origin.rs, which run
// CrossOriginGetOwnPropertyHelper(O, P) and keep the [[CrossOriginPropertyDescriptorMap]] of a Location or Window
// object in its host data.
extern "C" {
CrossOriginPropertyDescriptorMap* web_html_create_cross_origin_property_descriptor_map();
CrossOriginPropertyDescriptorMap* web_html_window_proxy_remote_cross_origin_property_descriptor_map(WindowProxy* window_proxy);
bool web_html_cross_origin_property_descriptor_map_get(CrossOriginPropertyDescriptorMap* map, GC::ForeignCell* current_realm, EnvironmentSettingsObject* relevant_settings_object, u8 property, u64* first, u64* second);
void web_html_cross_origin_property_descriptor_map_set(CrossOriginPropertyDescriptorMap* map, GC::ForeignCell* current_realm, EnvironmentSettingsObject* relevant_settings_object, u8 property, u64 first, u64 second);
}

CrossOriginPropertyDescriptorMap* web_html_create_cross_origin_property_descriptor_map()
{
    return GC::Heap::the().allocate<CrossOriginPropertyDescriptorMap>().ptr();
}

// NB: For a Window hosted by another process, O is the WindowProxy object, which holds the map of its wrapper world.
CrossOriginPropertyDescriptorMap* web_html_window_proxy_remote_cross_origin_property_descriptor_map(WindowProxy* window_proxy)
{
    return &window_proxy->remote_cross_origin_property_descriptor_map();
}

// 1. Let crossOriginKey be a tuple consisting of the current settings object, O's relevant settings object, and P.
// NB: The relevant settings object of a Window hosted by another process lives there. It is the same for every entry of
//     the WindowProxy's map, which the Rust bindings pass as null.
static CrossOriginKey cross_origin_key(GC::ForeignCell* current_realm, EnvironmentSettingsObject* relevant_settings_object, u8 property)
{
    return CrossOriginKey {
        .current_realm = current_realm,
        .relevant_settings_object = reinterpret_cast<FlatPtr>(relevant_settings_object),
        .property = property,
    };
}

// The entry of the [[CrossOriginPropertyDescriptorMap]] internal slot of O whose key is crossOriginKey, for the
// property of the entry of CrossOriginProperties(O) at the index, if it contains one.
bool web_html_cross_origin_property_descriptor_map_get(CrossOriginPropertyDescriptorMap* map, GC::ForeignCell* current_realm, EnvironmentSettingsObject* relevant_settings_object, u8 property, u64* first, u64* second)
{
    auto descriptor = map->get(cross_origin_key(current_realm, relevant_settings_object, property));
    if (!descriptor.has_value())
        return false;
    *first = descriptor->first.encoded();
    *second = descriptor->second.encoded();
    return true;
}

// Creates an entry in the value of the [[CrossOriginPropertyDescriptorMap]] internal slot of O with key crossOriginKey.
void web_html_cross_origin_property_descriptor_map_set(CrossOriginPropertyDescriptorMap* map, GC::ForeignCell* current_realm, EnvironmentSettingsObject* relevant_settings_object, u8 property, u64 first, u64 second)
{
    map->set(cross_origin_key(current_realm, relevant_settings_object, property), { CrossOriginDescriptorValue { first }, CrossOriginDescriptorValue { second } });
}

}
