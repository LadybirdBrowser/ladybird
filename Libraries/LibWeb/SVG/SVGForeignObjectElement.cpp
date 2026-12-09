/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/CSS/ElementBoxKind.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/SVG/AttributeNames.h>
#include <LibWeb/SVG/SVGForeignObjectElement.h>

namespace Web::SVG {

SVGForeignObjectElement::SVGForeignObjectElement(DOM::RustMadePrefix prefix)
    : SVGGraphicsElement(prefix)
{
}

SVGForeignObjectElement::~SVGForeignObjectElement() = default;

CSS::ElementBoxKind SVGForeignObjectElement::box_kind() const
{
    // NB: A mask or a pattern renders its content only where it is referenced, and foreign content is not part of
    //     that rendering. Thus a foreignObject in a never-rendered subtree gets no box.
    if (is_in_never_rendered_subtree())
        return CSS::ElementBoxKind::NoBox;
    return CSS::ElementBoxKind::SvgForeignObject;
}

}
