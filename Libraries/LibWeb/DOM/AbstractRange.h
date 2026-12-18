/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/AbstractRange.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::DOM {

// https://dom.spec.whatwg.org/#concept-range-bp
struct BoundaryPoint {
    GC::Ref<Node> node;
    WebIDL::UnsignedLong offset;
};

// https://dom.spec.whatwg.org/#abstractrange
class WEB_API AbstractRange : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(AbstractRange, abstract_range)

public:
    template<typename T>
    bool fast_is() const = delete;

    BoundaryPoint start() const { return { start_container(), start_offset() }; }
    GC::Ref<Node> start_container() const { return *core().start_container; }
    WebIDL::UnsignedLong start_offset() const { return core().start_offset; }

    BoundaryPoint end() const { return { end_container(), end_offset() }; }
    GC::Ref<Node> end_container() const { return *core().end_container; }
    WebIDL::UnsignedLong end_offset() const { return core().end_offset; }

    // https://dom.spec.whatwg.org/#range-collapsed
    bool collapsed() const
    {
        // A range is collapsed if its start node is its end node and its start offset is its end offset.
        return start_container() == end_container() && start_offset() == end_offset();
    }

    GC::Ref<Node> common_ancestor_container() const;

    bool operator==(AbstractRange const& other) const
    {
        return start_container() == other.start_container()
            && start_offset() == other.start_offset()
            && end_container() == other.end_container()
            && end_offset() == other.end_offset();
    }

protected:
    RustFFI::RangeCore const& core() const
    {
        return *reinterpret_cast<RustFFI::RangeCore const*>(reinterpret_cast<u8 const*>(this) + RustFFI::RANGE_CORE_OFFSET);
    }
};

}
