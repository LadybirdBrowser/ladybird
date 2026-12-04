/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/SVGPointList.h>
#include <LibWeb/Forward.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/shapes.html#InterfaceSVGPointList
// SVGPointList is implemented in Bindings/Rust/src/svg/svg_point_list.rs.
class SVGPointList final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(SVGPointList, svg_point_list)

public:
    // https://svgwg.org/svg2-draft/types.html#TermSynchronizeList
    void synchronize();
};

// https://svgwg.org/svg2-draft/shapes.html#InterfaceSVGAnimatedPoints
class SVGAnimatedPoints {
public:
    virtual ~SVGAnimatedPoints() = default;

    enum class PointsList : u8 {
        Points,
        AnimatedPoints,
    };

    // Returns the list that the element keeps, after it keeps the given list if it has none. The points and
    // animatedPoints attributes in Bindings/Rust/src/svg/svg_animated_points.rs create the lists.
    GC::Ptr<SVGPointList> points_list(PointsList, GC::Ptr<SVGPointList> list_to_keep);

protected:
    void visit_edges(GC::Cell::Visitor&);
    void attribute_changed(Utf16FlyString const& name, Optional<Utf16FlyString> const& namespace_);

private:
    GC::Ptr<SVGPointList> m_points_list;
    GC::Ptr<SVGPointList> m_animated_points_list;
};

}
