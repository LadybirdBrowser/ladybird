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
    enum class ReadOnly : u8 {
        Yes,
        No,
    };

    [[nodiscard]] static GC::Ref<SVGPointList> create(SVGElement&, Utf16FlyString const& reflected_attribute, ReadOnly);

    // https://svgwg.org/svg2-draft/types.html#TermSynchronizeList
    void synchronize();
};

// https://svgwg.org/svg2-draft/shapes.html#InterfaceSVGAnimatedPoints
class SVGAnimatedPoints {
public:
    virtual ~SVGAnimatedPoints() = default;

    GC::Ref<SVGPointList> points_for_bindings();
    GC::Ref<SVGPointList> animated_points();

protected:
    void visit_edges(GC::Cell::Visitor&);
    void attribute_changed(Utf16FlyString const& name, Optional<Utf16FlyString> const& namespace_);

    virtual SVGElement& svg_animated_points_element() = 0;

private:
    GC::Ptr<SVGPointList> m_points_list;
    GC::Ptr<SVGPointList> m_animated_points_list;
};

}
