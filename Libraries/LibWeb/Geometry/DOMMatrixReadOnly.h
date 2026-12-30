/*
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 * Copyright (c) 2024, Kenneth Myhra <kennethmyhra@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>

namespace Web::Geometry {

// https://drafts.fxtf.org/geometry/#dommatrixreadonly
// The C++ side of a DOMMatrixReadOnly, which is implemented in Rust (Libraries/LibWeb/Bindings/Rust/src/geometry). A
// DOMMatrixReadOnly that C++ receives from script can be a DOMMatrix.
class WEB_API DOMMatrixReadOnly : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(DOMMatrixReadOnly, dom_matrix_read_only)

public:
    bool is2d() const;
};

}
