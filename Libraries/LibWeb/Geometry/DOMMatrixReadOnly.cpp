/*
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 * Copyright (c) 2024, Kenneth Myhra <kennethmyhra@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Geometry/DOMMatrixReadOnly.h>

namespace Web::Geometry {

// Defined in Bindings/Rust/src/geometry/exports.rs.
extern "C" bool web_dom_matrix_read_only_is_2d(void const* matrix);

bool DOMMatrixReadOnly::is2d() const
{
    return web_dom_matrix_read_only_is_2d(this);
}

}
