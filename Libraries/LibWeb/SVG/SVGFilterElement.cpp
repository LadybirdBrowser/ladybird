/*
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2025, Lucien Fiorini <lucienfiorini@gmail.com>
 * Copyright (c) 2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/SVG/SVGFilterElement.h>
#include <LibWeb/SVG/SVGUnitTypes.h>

namespace Web::SVG {

SVGFilterElement::SVGFilterElement(DOM::RustMadePrefix prefix)
    : SVGElement(prefix)
{
}

void SVGFilterElement::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    SVGURIReferenceMixin::visit_edges(visitor);
}

// https://drafts.fxtf.org/filter-effects/#element-attrdef-filter-filterunits
GC::Ref<SVGAnimatedEnumeration> SVGFilterElement::filter_units()
{
    return svg_animated_enumeration_for_attribute(AttributeNames::filterUnits, svg_unit_type_keywords, to_underlying(SVGUnitType::ObjectBoundingBox));
}

// https://drafts.fxtf.org/filter-effects/#element-attrdef-filter-primitiveunits
GC::Ref<SVGAnimatedEnumeration> SVGFilterElement::primitive_units()
{
    return svg_animated_enumeration_for_attribute(AttributeNames::primitiveUnits, svg_unit_type_keywords, to_underlying(SVGUnitType::UserSpaceOnUse));
}

}
