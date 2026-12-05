/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Sam Atkins <atkinssj@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Geometry/DOMPoint.h>

namespace Web::Geometry {

extern "C" {

// Defined in Bindings/Rust/src/geometry/exports.rs.
void* web_dom_point_create(double x, double y, double z, double w);
}

GC::Ref<DOMPoint> DOMPoint::create(double x, double y, double z, double w)
{
    return GC::Ref { *static_cast<DOMPoint*>(web_dom_point_create(x, y, z, w)) };
}

}
