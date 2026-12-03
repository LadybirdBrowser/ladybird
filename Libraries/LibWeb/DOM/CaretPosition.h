/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGfx/Rect.h>
#include <LibWeb/Bindings/CaretPosition.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::DOM {

// https://drafts.csswg.org/cssom-view/#caretposition
// CaretPosition is implemented in Bindings/Rust/src/dom/caret_position.rs.
class CaretPosition final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(CaretPosition, caret_position)

public:
    [[nodiscard]] static GC::Ref<CaretPosition> create(GC::Ref<Node> offset_node, WebIDL::UnsignedLong offset, Optional<Gfx::FloatRect> client_rect);
};

}
