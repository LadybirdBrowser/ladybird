/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/SVG/SVGTextPositioningElement.h>

namespace Web::SVG {

SVGTextContentElement::SVGTextContentElement(DOM::RustMadePrefix prefix)
    : SVGGraphicsElement(prefix)
{
}

void SVGTextContentElement::attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    Base::attribute_changed(name, old_value, value, namespace_);

    // The attributes adjust the advances of the element's characters, so the text has to be laid out with their new
    // values.
    if (old_value != value && name.is_one_of(AttributeNames::textLength, AttributeNames::lengthAdjust))
        set_needs_layout_update(DOM::SetNeedsLayoutReason::StyleChange);

    // The attributes position the characters of a text positioning element, so the text has to be laid out with their
    // new values.
    if (old_value != value && is<SVGTextPositioningElement>(*this) && name.is_one_of(AttributeNames::x, AttributeNames::y, AttributeNames::dx, AttributeNames::dy))
        set_needs_layout_update(DOM::SetNeedsLayoutReason::StyleChange);
}

}
