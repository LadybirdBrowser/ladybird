/*
 * Copyright (c) 2025, Lucien Fiorini <lucienfiorini@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/SVG/SVGAnimatedEnumeration.h>
#include <LibWeb/SVG/SVGFEBlendElement.h>

namespace Web::SVG {

SVGFEBlendElement::SVGFEBlendElement(DOM::RustMadePrefix prefix)
    : SVGElement(prefix)
{
}

void SVGFEBlendElement::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    SVGFilterPrimitiveStandardAttributes::visit_edges(visitor);
    visitor.visit(m_in1);
    visitor.visit(m_in2);
}

GC::Ref<SVGAnimatedString> SVGFEBlendElement::in1()
{
    if (!m_in1)
        m_in1 = SVGAnimatedString::create(*this, AttributeNames::in);

    return *m_in1;
}

GC::Ref<SVGAnimatedString> SVGFEBlendElement::in2()
{
    if (!m_in2)
        m_in2 = SVGAnimatedString::create(*this, AttributeNames::in2);

    return *m_in2;
}

// https://drafts.fxtf.org/filter-effects/#dom-svgfeblendelement-mode
GC::Ref<SVGAnimatedEnumeration> SVGFEBlendElement::mode_for_bindings()
{
    // NB: The mode attribute takes a <blend-mode>, which does not include plus-darker and plus-lighter.
    static constexpr Array keywords {
        SVGAnimatedEnumeration::Keyword { "normal"sv, SVG_FEBLEND_MODE_NORMAL },
        SVGAnimatedEnumeration::Keyword { "multiply"sv, SVG_FEBLEND_MODE_MULTIPLY },
        SVGAnimatedEnumeration::Keyword { "screen"sv, SVG_FEBLEND_MODE_SCREEN },
        SVGAnimatedEnumeration::Keyword { "darken"sv, SVG_FEBLEND_MODE_DARKEN },
        SVGAnimatedEnumeration::Keyword { "lighten"sv, SVG_FEBLEND_MODE_LIGHTEN },
        SVGAnimatedEnumeration::Keyword { "overlay"sv, SVG_FEBLEND_MODE_OVERLAY },
        SVGAnimatedEnumeration::Keyword { "color-dodge"sv, SVG_FEBLEND_MODE_COLOR_DODGE },
        SVGAnimatedEnumeration::Keyword { "color-burn"sv, SVG_FEBLEND_MODE_COLOR_BURN },
        SVGAnimatedEnumeration::Keyword { "hard-light"sv, SVG_FEBLEND_MODE_HARD_LIGHT },
        SVGAnimatedEnumeration::Keyword { "soft-light"sv, SVG_FEBLEND_MODE_SOFT_LIGHT },
        SVGAnimatedEnumeration::Keyword { "difference"sv, SVG_FEBLEND_MODE_DIFFERENCE },
        SVGAnimatedEnumeration::Keyword { "exclusion"sv, SVG_FEBLEND_MODE_EXCLUSION },
        SVGAnimatedEnumeration::Keyword { "hue"sv, SVG_FEBLEND_MODE_HUE },
        SVGAnimatedEnumeration::Keyword { "saturation"sv, SVG_FEBLEND_MODE_SATURATION },
        SVGAnimatedEnumeration::Keyword { "color"sv, SVG_FEBLEND_MODE_COLOR },
        SVGAnimatedEnumeration::Keyword { "luminosity"sv, SVG_FEBLEND_MODE_LUMINOSITY },
    };
    return svg_animated_enumeration_for_attribute(AttributeNames::mode, keywords, SVG_FEBLEND_MODE_NORMAL);
}

}
