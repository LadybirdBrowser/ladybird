/*
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/DOM/ParentNode.h>
#include <LibWeb/HTML/HTMLOptionsCollection.h>
#include <LibWeb/HTML/HTMLSelectElement.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(HTMLOptionsCollection);

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-selected
void option_set_selected(HTMLOptionElement& option, bool selected)
{
    DOM::RustFFI::rust_html_option_set_selected(&option, selected);
}

GC::Ref<HTMLOptionsCollection> HTMLOptionsCollection::create(HTMLSelectElement& select)
{
    return GC::Heap::the().allocate<HTMLOptionsCollection>(select);
}

HTMLOptionsCollection::HTMLOptionsCollection(HTMLSelectElement& select)
    : DOM::HTMLCollection(select, Scope::Descendants, BuiltinFilter { .filter = DOM::RustFFI::CollectionFilter::SelectOptions }, AttributeInvalidationType::None)
{
}

HTMLOptionsCollection::~HTMLOptionsCollection() = default;

HTMLSelectElement& HTMLOptionsCollection::select()
{
    return as<HTMLSelectElement>(*root());
}

WebIDL::ExceptionOr<void> set_value_of_indexed_property_of_options(HTMLSelectElement& select, u32 index, Optional<GC::Ref<DOM::Element>> option)
{
    return DOM::throw_if_not_valid(DOM::RustFFI::rust_html_options_set_value_of_indexed_property(&select, index, option.has_value() ? option->ptr() : nullptr));
}

}
