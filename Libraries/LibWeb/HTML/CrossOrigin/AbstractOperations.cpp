/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/CellAllocator.h>
#include <LibGC/Heap.h>
#include <LibGC/WeakInlines.h>
#include <LibWeb/HTML/CrossOrigin/CrossOriginPropertyDescriptorMap.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>

namespace Web::HTML {

// Called by the Rust bindings, in Libraries/LibWeb/Bindings/Rust/src/html/cross_origin.rs.
extern "C" {
bool web_html_is_platform_object_same_origin(Window const&);
}

bool web_html_is_platform_object_same_origin(Window const& window)
{
    return HTML::current_settings_object().origin().is_same_origin_domain(HTML::relevant_settings_object(window).origin());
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
// CrossOriginGetOwnPropertyHelper(O, P) and keep the [[CrossOriginPropertyDescriptorMap]] of a Location or Window.
extern "C" {
CrossOriginPropertyDescriptorMap* web_html_create_cross_origin_property_descriptor_map();
bool web_html_cross_origin_property_descriptor_map_get(CrossOriginPropertyDescriptorMap* map, GC::ForeignCell* current_realm, EnvironmentSettingsObject* relevant_settings_object, u8 property, u64* first, u64* second);
void web_html_cross_origin_property_descriptor_map_set(CrossOriginPropertyDescriptorMap* map, GC::ForeignCell* current_realm, EnvironmentSettingsObject* relevant_settings_object, u8 property, u64 first, u64 second);
}

CrossOriginPropertyDescriptorMap* web_html_create_cross_origin_property_descriptor_map()
{
    return GC::Heap::the().allocate<CrossOriginPropertyDescriptorMap>().ptr();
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
