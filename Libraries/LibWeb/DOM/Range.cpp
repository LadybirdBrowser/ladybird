/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2024-2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/RootedNodeList.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Selection/Selection.h>

namespace Web::DOM {

extern "C" {

// Defined in Bindings/Rust/src/dom/range.rs.
void* web_dom_range_create(Node* start_container, u32 start_offset, Node* end_container, u32 end_offset);
}

GC::Ref<Range> Range::create(Document& document)
{
    return create(document, 0, document, 0);
}

GC::Ref<Range> Range::create(GC::Ref<Node> start_container, WebIDL::UnsignedLong start_offset, GC::Ref<Node> end_container, WebIDL::UnsignedLong end_offset)
{
    auto* range = web_dom_range_create(start_container.ptr(), start_offset, end_container.ptr(), end_offset);
    return GC::Ref { *static_cast<Range*>(range) };
}

GC::Ref<Range> Range::clone_range() const
{
    return Range::create(start_container(), start_offset(), end_container(), end_offset());
}

Gfx::DoubleRect Range::bounding_client_rect()
{
    auto rect = RustFFI::rust_dom_range_bounding_client_rect(this);
    return { rect.x, rect.y, rect.width, rect.height };
}

}
