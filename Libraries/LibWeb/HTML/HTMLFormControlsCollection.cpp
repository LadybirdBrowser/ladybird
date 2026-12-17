/*
 * Copyright (c) 2023, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/HTMLCollection.h>
#include <LibWeb/DOM/ParentNode.h>
#include <LibWeb/HTML/HTMLFormControlsCollection.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/RadioNodeList.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(HTMLFormControlsCollection);

GC::Ref<HTMLFormControlsCollection> HTMLFormControlsCollection::create(HTMLFormElement& form)
{
    return GC::Heap::the().allocate<HTMLFormControlsCollection>(form);
}

HTMLFormControlsCollection::HTMLFormControlsCollection(HTMLFormElement& form)
    : DOM::HTMLCollection(form, Scope::Descendants, Filter { .filter = DOM::RustFFI::CollectionFilter::FormControls })
{
}

HTMLFormControlsCollection::~HTMLFormControlsCollection() = default;

// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmlformcontrolscollection-nameditem
Variant<Empty, GC::Ref<DOM::Element>, GC::Ref<RadioNodeList>> HTMLFormControlsCollection::named_item_or_radio_node_list(Utf16View name) const
{
    // 1. If name is the empty string, return null and stop the algorithm.
    if (name.is_empty())
        return {};

    // 2. If, at the time the method is called, there is exactly one node in the collection that has either an id attribute or a name attribute equal to name, then return that node and stop the algorithm.
    // 3. Otherwise, if there are no nodes in the collection that have either an id attribute or a name attribute equal to name, then return null and stop the algorithm.
    bool multiple_matching = false;
    DOM::Element* matching_element = nullptr;
    for (auto const& element : collect_matching_elements()) {
        bool id_matches = element->id().has_value() && element->id()->view() == name;
        bool name_matches = element->name().has_value() && element->name()->view() == name;
        if (!id_matches && !name_matches)
            continue;
        if (matching_element) {
            multiple_matching = true;
            break;
        }
        matching_element = element.ptr();
    }

    if (!matching_element)
        return {};

    if (!multiple_matching)
        return GC::Ref { *matching_element };

    // 4. Otherwise, create a new RadioNodeList object representing a live view of the HTMLFormControlsCollection object, further filtered so that the only nodes in the
    //    RadioNodeList object are those that have either an id attribute or a name attribute equal to name. The nodes in the RadioNodeList object must be sorted in tree
    //    order. Return that RadioNodeList object.
    return RadioNodeList::create(as<HTMLFormElement>(*root()), DOM::RustFFI::CollectionFilter::NamedFormControls, Utf16FlyString::from_utf16(name));
}

}
