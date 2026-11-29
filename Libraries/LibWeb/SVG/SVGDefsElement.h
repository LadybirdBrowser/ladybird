/*
 * Copyright (c) 2022, Simon Danner <danner.simon@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Layout/Node.h>
#include <LibWeb/SVG/SVGGraphicsElement.h>

namespace Web::SVG {

class SVGDefsElement final : public SVGGraphicsElement {
    WEB_WRAPPABLE(SVGDefsElement, SVGGraphicsElement);

public:
    virtual ~SVGDefsElement();

private:
    explicit SVGDefsElement(DOM::RustMadePrefix);
};

}
