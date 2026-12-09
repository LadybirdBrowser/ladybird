/*
 * Copyright (c) 2023, MacDue <macdue@dueutil.tech>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/SVG/AttributeParsing.h>
#include <LibWeb/SVG/SVGTextContentElement.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/text.html#TextPathElement
class SVGTextPathElement
    : public SVGTextContentElement {
    WEB_WRAPPABLE(SVGTextPathElement, SVGTextContentElement);

public:
    // The `href`/`xlink:href` this element names a shape with, and the parsed `startOffset`, as the element publishes
    // them to layout.
    Optional<Utf16String> href_attribute_value() const;
    Optional<NumberPercentage> const& parsed_start_offset() const { return m_start_offset; }

protected:
    explicit SVGTextPathElement(DOM::RustMadePrefix);
    virtual void visit_edges(Cell::Visitor&) override;
    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;

private:
    Optional<NumberPercentage> m_start_offset;
};

}
