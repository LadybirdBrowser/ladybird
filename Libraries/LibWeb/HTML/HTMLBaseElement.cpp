/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/HTML/HTMLBaseElement.h>

namespace Web::HTML {

HTMLBaseElement::HTMLBaseElement(DOM::VtableProbe probe)
    : HTMLElement(probe)
{
}

void HTMLBaseElement::inserted()
{
    Base::inserted();
    DOM::RustFFI::rust_dom_run_class_insertion_steps(this);
}

void HTMLBaseElement::removed_from(IsSubtreeRoot is_subtree_root, Node* old_ancestor, Node& old_root)
{
    Base::removed_from(is_subtree_root, old_ancestor, old_root);
    DOM::RustFFI::rust_dom_run_class_removing_steps(this, is_subtree_root, old_ancestor, &old_root);
}

void HTMLBaseElement::moved_from(IsSubtreeRoot is_subtree_root, GC::Ptr<DOM::Node> old_ancestor)
{
    Base::moved_from(is_subtree_root, old_ancestor);
    DOM::RustFFI::rust_dom_run_class_moving_steps(this, is_subtree_root, old_ancestor.ptr());
}

// https://html.spec.whatwg.org/multipage/semantics.html#dom-base-href
Utf16String HTMLBaseElement::href() const
{
    // 1. Let document be element's node document.
    auto const& document = this->document();

    // 2. Let url be the value of the href attribute of this element, if it has one, and the empty string otherwise.
    auto url = get_attribute_ns({}, AttributeNames::href);
    auto url_view = url.has_value() ? url->utf16_view() : u""sv;

    // 3. Let urlRecord be the result of parsing url with document's fallback base URL, and document's character encoding. (Thus, the base element isn't affected by other base elements or itself.)
    auto encoding = document.encoding_or_default();
    auto url_record = DOMURL::parse(url_view, document.fallback_base_url(), encoding.utf16_view());

    // 4. If urlRecord is failure, return url.
    if (!url_record.has_value())
        return url.has_value() ? url.release_value() : Utf16String {};

    // 5. Return the serialization of urlRecord.
    return utf16_string_from_url_ascii(url_record->to_string());
}

// https://html.spec.whatwg.org/multipage/semantics.html#dom-base-href
void HTMLBaseElement::set_href(Utf16View href)
{
    // The href IDL attribute, on setting, must set the href content attribute to the given new value.
    set_attribute_value(AttributeNames::href, href);
}

}
