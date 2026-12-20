/*
 * Copyright (c) 2020, Matthew Olsson <mattco@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/SVG/SVGGraphicsElement.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGGeometryElement
// NB: The members of the interface are implemented in Bindings/Rust/src/svg/svg_geometry_element.rs.
class SVGGeometryElement : public SVGGraphicsElement {
    WEB_WRAPPABLE(SVGGeometryElement, SVGGraphicsElement);

public:
    virtual ~SVGGeometryElement() override = default;

protected:
    explicit SVGGeometryElement(DOM::RustMadePrefix prefix)
        : SVGGraphicsElement(prefix)
    {
    }
};

}
