/*
 * Copyright (c) 2023, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/HTML/RadioNodeList.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(RadioNodeList);

GC::Ref<RadioNodeList> RadioNodeList::create(DOM::Node const& root, Scope scope, Filter filter, Kind kind)
{
    return GC::Heap::the().allocate<RadioNodeList>(root, scope, filter, kind);
}

RadioNodeList::RadioNodeList(DOM::Node const& root, Scope scope, Filter filter, Kind kind)
    : DOM::LiveNodeList(root, scope, filter, kind)
{
}

RadioNodeList::~RadioNodeList() = default;

}
