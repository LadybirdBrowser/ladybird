/*
 * Copyright (c) 2025, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "SVGViewElement.h"
#include <LibWeb/DOM/Document.h>
#include <LibWeb/SVG/AttributeNames.h>
#include <LibWeb/SVG/SVGSVGElement.h>

namespace Web::SVG {

SVGViewElement::SVGViewElement(DOM::RustMadePrefix prefix)
    : SVGGraphicsElement(prefix)
{
}

void SVGViewElement::attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    Base::attribute_changed(name, old_value, value, namespace_);

    // An <svg> that has made this element its active view takes its view box from here, so the change has to reach
    // that element's published facts as well as this one's.
    if (name == AttributeNames::viewBox) {
        document().for_each_in_subtree_of_type<SVGSVGElement>([](auto& svg_element) {
            svg_element.publish_svg_attribute_facts();
            return TraversalDecision::Continue;
        });
    }
}

}
