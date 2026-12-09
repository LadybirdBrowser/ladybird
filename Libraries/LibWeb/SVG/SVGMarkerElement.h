/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/SVG/AttributeNames.h>
#include <LibWeb/SVG/SVGElement.h>
#include <LibWeb/SVG/SVGFitToViewBox.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/painting.html#InterfaceSVGMarkerElement
class SVGMarkerElement final
    : public SVGElement
    , public SVGFitToViewBox {
    WEB_WRAPPABLE(SVGMarkerElement, SVGElement);

public:
    virtual ~SVGMarkerElement() override = default;

private:
    explicit SVGMarkerElement(DOM::RustMadePrefix);

    virtual void initialize_element() override;
    virtual void visit_edges(Cell::Visitor&) override;
    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;
};

}
