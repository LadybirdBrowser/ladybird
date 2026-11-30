/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/HTML/HTMLFieldSetElement.h>
#include <LibWeb/HTML/HTMLLegendElement.h>

namespace Web::HTML {

HTMLLegendElement::HTMLLegendElement(DOM::VtableProbe probe)
    : HTMLElement(probe)
{
}

void HTMLLegendElement::inserted()
{
    Base::inserted();
    DOM::RustFFI::rust_dom_run_class_insertion_steps(this);
}

void HTMLLegendElement::moved_from(IsSubtreeRoot is_subtree_root, GC::Ptr<DOM::Node> old_ancestor)
{
    Base::moved_from(is_subtree_root, old_ancestor);
    DOM::RustFFI::rust_dom_run_class_moving_steps(this, is_subtree_root, old_ancestor.ptr());
}

// https://html.spec.whatwg.org/multipage/form-elements.html#dom-legend-form
HTMLFormElement* HTMLLegendElement::form()
{
    // The form IDL attribute's behavior depends on whether the legend element is in a fieldset element or not.
    // If the legend has a fieldset element as its parent, then the form IDL attribute must return the same value as the form IDL attribute on that fieldset element.
    if (auto* field_set = as_if<HTML::HTMLFieldSetElement>(parent_element().ptr())) {
        return field_set->form();
    }

    // Otherwise, it must return null.
    return nullptr;
}

}
