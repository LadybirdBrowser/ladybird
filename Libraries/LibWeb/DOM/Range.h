/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGfx/Rect.h>
#include <LibWeb/Bindings/Range.h>
#include <LibWeb/DOM/AbstractRange.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/Export.h>
#include <LibWeb/HTML/Parser/ParserScriptingMode.h>
#include <LibWeb/TrustedTypes/TrustedHTML.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::HTML {

enum class ParserScriptingMode : u8;

}

namespace Web::DOM {

// NB: libweb_rust defines the type, see Rust/src/dom/range.rs.
using RelativeBoundaryPointPosition = RustFFI::RelativeBoundaryPointPosition;

// https://dom.spec.whatwg.org/#concept-range-bp-position
Optional<RelativeBoundaryPointPosition> position_of_boundary_point_relative_to_other_boundary_point_in_flat_tree(BoundaryPoint a, BoundaryPoint b);

// The DOMException a range method throws, as libweb_rust answers it, given the argument that caused it.
WebIDL::ExceptionOr<void> throw_range_exception(RustFFI::RangeException, u32 argument);

// The callbacks of the range algorithms in libweb_rust, which DOM::Node registers with the other DOM hooks.
struct RustRangeHooks {
    static void selected_range_changed(Node* document);
    static void highlighted_range_changed(Node* document, AbstractRange*);
};

// https://dom.spec.whatwg.org/#concept-live-range
class WEB_API Range final : public AbstractRange {
    WEB_RUST_INTERFACE(Range, range)

public:
    [[nodiscard]] static GC::Ref<Range> create(Document&);
    [[nodiscard]] static GC::Ref<Range> create(GC::Ref<Node> start_container, WebIDL::UnsignedLong start_offset, GC::Ref<Node> end_container, WebIDL::UnsignedLong end_offset);

    WebIDL::ExceptionOr<void> set_start(GC::Ref<Node> node, WebIDL::UnsignedLong offset);
    WebIDL::ExceptionOr<void> set_end(GC::Ref<Node> node, WebIDL::UnsignedLong offset);

    GC::Ref<Range> clone_range() const;

    bool intersects_node(GC::Ref<Node>) const;

    Utf16String to_string() const;

    // NB: Only the hooks of Selection/Selection.cpp call this.
    void set_associated_with_selection(bool);

    // NB: For WebContent, which cannot call into Rust directly.
    Gfx::DoubleRect bounding_client_rect();

    // NB: Null if the steps threw.
    GC::Ptr<DocumentFragment> create_contextual_fragment(Utf16String const& fragment, HTML::ParserScriptingMode = HTML::ParserScriptingMode::Fragment);
};

template<>
inline bool AbstractRange::fast_is<Range>() const { return core().flags & RustFFI::RANGE_IS_LIVE; }

}
