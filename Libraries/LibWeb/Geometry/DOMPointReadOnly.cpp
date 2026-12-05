/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2024, Kenneth Myhra <kennethmyhra@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Geometry/DOMPointReadOnly.h>

namespace Web::Geometry {

extern "C" {

// Defined in Bindings/Rust/src/geometry/exports.rs.
void* web_dom_point_read_only_create(double x, double y, double z, double w);
}

GC::Ref<DOMPointReadOnly> DOMPointReadOnly::create(double x, double y, double z, double w)
{
    return GC::Ref { *static_cast<DOMPointReadOnly*>(web_dom_point_read_only_create(x, y, z, w)) };
}

}
