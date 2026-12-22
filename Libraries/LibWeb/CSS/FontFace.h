/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>

namespace Web::CSS {

// https://drafts.csswg.org/css-font-loading/#fontface-interface
class FontFace final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(FontFace, font_face)
};

}
