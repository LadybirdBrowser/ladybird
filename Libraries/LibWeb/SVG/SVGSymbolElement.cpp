/*
 * Copyright (c) 2023, Preston Taylor <95388976+PrestonLTaylor@users.noreply.github.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/CSS/ElementBoxKind.h>
#include <LibWeb/CSS/StyleValues/DisplayStyleValue.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/SVG/SVGSymbolElement.h>
#include <LibWeb/SVG/SVGUseElement.h>

namespace Web::SVG {

SVGSymbolElement::SVGSymbolElement(DOM::RustMadePrefix prefix)
    : SVGGraphicsElement(prefix)
{
}

bool SVGSymbolElement::is_direct_child_of_use_shadow_tree() const
{
    auto maybe_shadow_root = parent();
    if (!is<DOM::ShadowRoot>(maybe_shadow_root)) {
        return false;
    }

    auto host = static_cast<DOM::ShadowRoot const&>(*maybe_shadow_root).host();
    return is<SVGUseElement>(host);
}

CSS::ElementBoxKind SVGSymbolElement::box_kind() const
{
    // https://svgwg.org/svg2-draft/render.html#TermNeverRenderedElement
    // [..] it also includes a ‘symbol’ element that is not the instance root of a use-element shadow tree.
    if (!is_direct_child_of_use_shadow_tree())
        return CSS::ElementBoxKind::NoBox;
    return CSS::ElementBoxKind::SvgGraphics;
}

}
