/*
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/DOMMatrix.h>
#include <LibWeb/Geometry/DOMMatrixReadOnly.h>

namespace Web::Geometry {

// https://drafts.fxtf.org/geometry/#dommatrix
// The C++ side of a DOMMatrix, which is implemented in Rust (Libraries/LibWeb/Bindings/Rust/src/geometry).
class WEB_API DOMMatrix final : public DOMMatrixReadOnly {
    WEB_RUST_INTERFACE(DOMMatrix, dom_matrix)
};

}
