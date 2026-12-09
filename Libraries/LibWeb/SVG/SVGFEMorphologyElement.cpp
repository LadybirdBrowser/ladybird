/*
 * Copyright (c) 2025, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/SVG/AttributeNames.h>
#include <LibWeb/SVG/SVGFEMorphologyElement.h>

namespace Web::SVG {

SVGFEMorphologyElement::SVGFEMorphologyElement(DOM::RustMadePrefix prefix)
    : SVGElement(prefix)
{
}

void SVGFEMorphologyElement::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    SVGFilterPrimitiveStandardAttributes::visit_edges(visitor);
    visitor.visit(m_in1);
    visitor.visit(m_radius_x);
    visitor.visit(m_radius_y);
}

GC::Ref<SVGAnimatedString> SVGFEMorphologyElement::in1()
{
    if (!m_in1)
        m_in1 = SVGAnimatedString::create(*this, AttributeNames::in);

    return *m_in1;
}

// https://drafts.fxtf.org/filter-effects/#dom-svgfemorphologyelement-operator
GC::Ref<SVGAnimatedEnumeration> SVGFEMorphologyElement::operator_for_bindings()
{
    static constexpr Array keywords {
        SVGAnimatedEnumeration::Keyword { "erode"sv, SVG_MORPHOLOGY_OPERATOR_ERODE },
        SVGAnimatedEnumeration::Keyword { "dilate"sv, SVG_MORPHOLOGY_OPERATOR_DILATE },
    };
    return svg_animated_enumeration_for_attribute(AttributeNames::operator_, keywords, SVG_MORPHOLOGY_OPERATOR_ERODE);
}

GC::Ref<SVGAnimatedNumber> SVGFEMorphologyElement::radius_x()
{
    if (!m_radius_x)
        m_radius_x = SVGAnimatedNumber::create(*this, SVG::AttributeNames::radius, 0.0,
            SVGAnimatedNumber::SupportsSecondValue::Yes, SVGAnimatedNumber::ValueRepresented::First);

    return *m_radius_x;
}

GC::Ref<SVGAnimatedNumber> SVGFEMorphologyElement::radius_y()
{
    if (!m_radius_y)
        m_radius_y = SVGAnimatedNumber::create(*this, SVG::AttributeNames::radius, 0.0,
            SVGAnimatedNumber::SupportsSecondValue::Yes, SVGAnimatedNumber::ValueRepresented::Second);

    return *m_radius_y;
}

}
