/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/AbstractRange.h>
#include <LibWeb/DOM/Node.h>

namespace Web::DOM {

// NB: The Rust definition of the core asserts the same layout.
static_assert(sizeof(RustFFI::RangeCore) == 20 && alignof(RustFFI::RangeCore) == 4);
static_assert(offsetof(RustFFI::RangeCore, start_container) == 0);
static_assert(offsetof(RustFFI::RangeCore, start_offset) == 4);
static_assert(offsetof(RustFFI::RangeCore, end_container) == 8);
static_assert(offsetof(RustFFI::RangeCore, end_offset) == 12);
static_assert(offsetof(RustFFI::RangeCore, flags) == 16);

// https://dom.spec.whatwg.org/#dom-range-commonancestorcontainer
GC::Ref<Node> AbstractRange::common_ancestor_container() const
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/range.rs.
    return const_cast<Node&>(*RustFFI::rust_dom_range_common_ancestor(this));
}

}
