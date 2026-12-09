/*
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/SVG/SVGElement.h>

namespace Web::SVG {

// https://www.w3.org/TR/filter-effects-1/#InterfaceSVGComponentTransferFunctionElement
// NB: The members of the interface are implemented in Bindings/Rust/src/svg/svg_component_transfer_function_element.rs.
class SVGComponentTransferFunctionElement : public SVGElement {
    WEB_WRAPPABLE(SVGComponentTransferFunctionElement, SVGElement);

public:
    virtual ~SVGComponentTransferFunctionElement() override = default;

protected:
    explicit SVGComponentTransferFunctionElement(DOM::RustMadePrefix prefix)
        : SVGElement(prefix)
    {
    }
};

}
