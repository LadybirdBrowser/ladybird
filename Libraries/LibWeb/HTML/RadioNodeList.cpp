/*
 * Copyright (c) 2023, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/RadioNodeList.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(RadioNodeList);

GC::Ref<RadioNodeList> RadioNodeList::create(HTMLFormElement const& form, DOM::RustFFI::CollectionFilter filter, Utf16FlyString name)
{
    return GC::Heap::the().allocate<RadioNodeList>(form, filter, move(name));
}

RadioNodeList::RadioNodeList(HTMLFormElement const& form, DOM::RustFFI::CollectionFilter filter, Utf16FlyString name)
    : DOM::LiveNodeList(form, Scope::Descendants, filter, move(name))
{
}

RadioNodeList::~RadioNodeList() = default;

}
