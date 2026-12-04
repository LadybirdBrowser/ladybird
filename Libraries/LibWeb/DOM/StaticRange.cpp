/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/TypeCasts.h>
#include <LibGC/Heap.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/StaticRange.h>

namespace Web::DOM {

GC_DEFINE_ALLOCATOR(StaticRange);

StaticRange::StaticRange(Node& start_container, u32 start_offset, Node& end_container, u32 end_offset)
    : AbstractRange(RustFFI::STATIC_RANGE_TYPE_ID, start_container, start_offset, end_container, end_offset)
{
}

StaticRange::~StaticRange() = default;

// https://dom.spec.whatwg.org/#staticrange-valid
bool StaticRange::is_valid() const
{
    // A StaticRange is valid if all of the following are true:

    // - Its start and end are in the same node tree.
    if (&start_container()->root() != &end_container()->root())
        return false;

    // - Its start offset is between 0 and its start node’s length, inclusive.
    if (start_offset() > start_container()->length())
        return false;

    // - Its end offset is between 0 and its end node’s length, inclusive.
    if (end_offset() > end_container()->length())
        return false;

    // - Its start is before or equal to its end.
    return position_of_boundary_point_relative_to_other_boundary_point(start(), end()) != RelativeBoundaryPointPosition::After;
}

}

namespace Web::DOM {

extern "C" {

// Called by the Rust bindings of StaticRange, see Bindings/Rust/src/dom/static_range.rs.
WEB_API StaticRange* web_dom_static_range_create_for_constructor(Node* start_container, u32 start_offset, Node* end_container, u32 end_offset);

StaticRange* web_dom_static_range_create_for_constructor(Node* start_container, u32 start_offset, Node* end_container, u32 end_offset)
{
    return GC::Heap::the().allocate<StaticRange>(*start_container, start_offset, *end_container, end_offset).ptr();
}
}

}
