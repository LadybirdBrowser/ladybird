/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/FontFace.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::CSS {

class WEB_API FontFace final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(FontFace, font_face)

public:
    [[nodiscard]] static GC::Ref<FontFace> create(FontFaceState&);

    FontFaceState& state() const;
};

}
