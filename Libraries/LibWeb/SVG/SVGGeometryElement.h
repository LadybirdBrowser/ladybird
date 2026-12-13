/*
 * Copyright (c) 2020, Matthew Olsson <mattco@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Geometry/DOMPoint.h>
#include <LibWeb/SVG/SVGGraphicsElement.h>

namespace Web::Layout::RustFFI {

struct FfiPathVertex;

}

namespace Web::SVG {

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGGeometryElement
class SVGGeometryElement : public SVGGraphicsElement {
    WEB_WRAPPABLE(SVGGeometryElement, SVGGraphicsElement);

public:
    // https://svgwg.org/svg2-draft/paths.html#TermEquivalentPath
    void equivalent_path_vertices(void* context, void (*push)(void*, Layout::RustFFI::FfiPathVertex const*, size_t));

    WebIDL::ExceptionOr<bool> is_point_in_fill(Bindings::DOMPointInit const&);
    WebIDL::ExceptionOr<bool> is_point_in_stroke(Bindings::DOMPointInit const&);
    WebIDL::ExceptionOr<float> get_total_length();
    WebIDL::ExceptionOr<GC::Ref<Geometry::DOMPoint>> get_point_at_length(float distance);

protected:
    explicit SVGGeometryElement(DOM::RustMadePrefix);
    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;

private:
    bool with_computed_values(Function<void(CSSPixelSize viewport_size, CSS::ComputedValues const&)> const&);
};

}
