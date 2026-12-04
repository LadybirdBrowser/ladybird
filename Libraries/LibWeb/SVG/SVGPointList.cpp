/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/SVG/AttributeNames.h>
#include <LibWeb/SVG/SVGPointList.h>
#include <LibWeb/SVG/SVGPolygonElement.h>
#include <LibWeb/SVG/SVGPolylineElement.h>

namespace Web::SVG {

extern "C" {
// Defined in Bindings/Rust/src/svg/svg_point_list.rs.
void web_rust_svg_point_list_synchronize(JSVM*, SVGPointList*);
}

void SVGPointList::synchronize()
{
    web_rust_svg_point_list_synchronize(JS::HostABI::vm_to_abi(JS::VM::the()), this);
}

// The elements that have the members of SVGAnimatedPoints, as svg_animated_points.rs numbers them.
enum class AnimatedPointsElement : u8 {
    Polyline,
    Polygon,
};
static_assert(to_underlying(AnimatedPointsElement::Polygon) == 1);

extern "C" {
// Called by Bindings/Rust/src/svg/svg_animated_points.rs.
WEB_API SVGPointList* web_svg_animated_points_list(DOM::Element*, AnimatedPointsElement, SVGAnimatedPoints::PointsList, SVGPointList* list_to_keep);
}

// Returns the list that the polyline or polygon element keeps, after it keeps the given list if it has none.
SVGPointList* web_svg_animated_points_list(DOM::Element* element, AnimatedPointsElement kind, SVGAnimatedPoints::PointsList which, SVGPointList* list_to_keep)
{
    // NB: The bindings of the element's interface say which kind of element it is.
    SVGAnimatedPoints& animated_points = kind == AnimatedPointsElement::Polyline
        ? static_cast<SVGAnimatedPoints&>(static_cast<SVGPolylineElement&>(*element))
        : static_cast<SVGAnimatedPoints&>(static_cast<SVGPolygonElement&>(*element));
    return animated_points.points_list(which, list_to_keep).ptr();
}

GC::Ptr<SVGPointList> SVGAnimatedPoints::points_list(PointsList which, GC::Ptr<SVGPointList> list_to_keep)
{
    auto& list = which == PointsList::Points ? m_points_list : m_animated_points_list;
    if (!list)
        list = list_to_keep;
    return list;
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
