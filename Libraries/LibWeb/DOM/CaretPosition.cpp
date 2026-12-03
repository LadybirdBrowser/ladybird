/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/DOM/CaretPosition.h>
#include <LibWeb/DOM/Node.h>

namespace Web::DOM {

// The rectangle of a caret, as caret_position.rs has it.
struct RustCaretRect {
    float x;
    float y;
    float width;
    float height;
};
static_assert(offsetof(RustCaretRect, x) == 0);
static_assert(offsetof(RustCaretRect, y) == 4);
static_assert(offsetof(RustCaretRect, width) == 8);
static_assert(offsetof(RustCaretRect, height) == 12);
static_assert(sizeof(RustCaretRect) == 16);

extern "C" {
// Defined in Bindings/Rust/src/dom/caret_position.rs.
CaretPosition* web_rust_caret_position_create(JSVM*, Node*, u32 offset, RustCaretRect const* client_rect);
}

GC::Ref<CaretPosition> CaretPosition::create(GC::Ref<Node> offset_node, WebIDL::UnsignedLong offset, Optional<Gfx::FloatRect> client_rect)
{
    Optional<RustCaretRect> rust_client_rect;
    if (client_rect.has_value())
        rust_client_rect = RustCaretRect { .x = client_rect->x(), .y = client_rect->y(), .width = client_rect->width(), .height = client_rect->height() };
    return *web_rust_caret_position_create(JS::HostABI::vm_to_abi(JS::VM::the()), offset_node.ptr(), offset, rust_client_rect.has_value() ? &*rust_client_rect : nullptr);
}

}
