/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/SVG/AttributeNames.h>
#include <LibWeb/SVG/SVGClipPathElement.h>
#include <LibWeb/SVG/SVGUnitTypes.h>

namespace Web::SVG {

SVGClipPathElement::SVGClipPathElement(DOM::RustMadePrefix prefix)
    : SVGGraphicsElement(prefix)
{
}

SVGClipPathElement::~SVGClipPathElement()
{
}

void SVGClipPathElement::attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    Base::attribute_changed(name, old_value, value, namespace_);

    if (name == AttributeNames::clipPathUnits) {
        m_clip_path_units = parse_units(value.value_or({}));
        mark_resource_box_referencing_elements_for_layout_update();
    }
}

}
