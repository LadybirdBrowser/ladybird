/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/Zoom.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/Layout/Node.h>

namespace Web::CSS {

// https://drafts.csswg.org/css-viewport/#unscaled
// The unscaled value of a CSS length relative to an element is the scaled value divided by the element's effective
// zoom.
double unscaled(double value, double effective_zoom)
{
    return effective_zoom == 1 ? value : value / effective_zoom;
}

CSSPixels unscaled(CSSPixels value, double effective_zoom)
{
    if (effective_zoom == 1)
        return value;
    return CSSPixels::nearest_value_for(unscaled(value.to_double(), effective_zoom));
}

// https://drafts.csswg.org/css-viewport/#effective-zoom
double effective_zoom(DOM::Element const& element)
{
    auto const* inherited_values = element.style_inherited_set_values();
    return inherited_values ? effective_zoom_of(*inherited_values) : 1;
}

}
