/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/SVG/SVGGraphicsElement.h>

namespace Web::SVG {

class SVGGElement final : public SVGGraphicsElement {
    WEB_WRAPPABLE(SVGGElement, SVGGraphicsElement);

public:
    virtual ~SVGGElement() override = default;

private:
    explicit SVGGElement(DOM::RustMadePrefix prefix)
        : SVGGraphicsElement(prefix)
    {
    }
};

}
