/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/SVG/AttributeNames.h>
#include <LibWeb/SVG/SVGElement.h>
#include <LibWeb/SVG/SVGPointList.h>

namespace Web::SVG {

extern "C" {
// Defined in Bindings/Rust/src/svg/svg_point_list.rs.
SVGPointList* web_rust_svg_point_list_create(JSVM*, SVGElement*, size_t reflected_attribute, bool read_only);
void web_rust_svg_point_list_synchronize(JSVM*, SVGPointList*);
}

GC::Ref<SVGPointList> SVGPointList::create(SVGElement& element, Utf16FlyString const& reflected_attribute, ReadOnly read_only)
{
    return *web_rust_svg_point_list_create(JS::HostABI::vm_to_abi(JS::VM::the()), &element, reflected_attribute.to_utf16_string().into_raw(), read_only == ReadOnly::Yes);
}

void SVGPointList::synchronize()
{
    web_rust_svg_point_list_synchronize(JS::HostABI::vm_to_abi(JS::VM::the()), this);
}

// https://svgwg.org/svg2-draft/shapes.html#__svg__SVGAnimatedPoints__points
GC::Ref<SVGPointList> SVGAnimatedPoints::points_for_bindings()
{
    // On getting points, an SVGPointList object is returned that reflects the base value of the reflected attribute.
    if (!m_points_list)
        m_points_list = SVGPointList::create(svg_animated_points_element(), AttributeNames::points, SVGPointList::ReadOnly::No);
    return *m_points_list;
}

// https://svgwg.org/svg2-draft/shapes.html#__svg__SVGAnimatedPoints__animatedPoints
GC::Ref<SVGPointList> SVGAnimatedPoints::animated_points()
{
    // On getting animatedPoints, an SVGPointList object is returned that reflects the animated value of the reflected
    // attribute.
    // NB: List interface objects reflected through the animVal IDL attribute are always read only.
    // FIXME: Reflect the animated value once SMIL animation can affect it.
    if (!m_animated_points_list)
        m_animated_points_list = SVGPointList::create(svg_animated_points_element(), AttributeNames::points, SVGPointList::ReadOnly::Yes);
    return *m_animated_points_list;
}

void SVGAnimatedPoints::visit_edges(GC::Cell::Visitor& visitor)
{
    visitor.visit(m_points_list);
    visitor.visit(m_animated_points_list);
}

void SVGAnimatedPoints::attribute_changed(Utf16FlyString const& name, Optional<Utf16FlyString> const& namespace_)
{
    // https://svgwg.org/svg2-draft/types.html#SynchronizingReflectedValues
    if (namespace_.has_value() || name != AttributeNames::points)
        return;
    if (m_points_list)
        m_points_list->synchronize();
    if (m_animated_points_list)
        m_animated_points_list->synchronize();
}

}
