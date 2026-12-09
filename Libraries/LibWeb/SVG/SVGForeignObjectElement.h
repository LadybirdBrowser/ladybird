/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/SVG/SVGGraphicsElement.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/embedded.html#InterfaceSVGForeignObjectElement
class SVGForeignObjectElement final : public SVGGraphicsElement {
    WEB_WRAPPABLE(SVGForeignObjectElement, SVGGraphicsElement);

public:
    virtual ~SVGForeignObjectElement() override;

    virtual CSS::ElementBoxKind box_kind() const override;

private:
    explicit SVGForeignObjectElement(DOM::RustMadePrefix);
};

}
