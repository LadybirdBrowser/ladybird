/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/HTMLOListElement.h>
#include <LibWeb/HTML/Numbers.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::HTML {

HTMLOListElement::HTMLOListElement(DOM::VtableProbe probe)
    : HTMLElement(probe)
{
}

// https://html.spec.whatwg.org/multipage/grouping-content.html#dom-ol-start
WebIDL::Long HTMLOListElement::start()
{
    // The start IDL attribute must reflect the content attribute of the same name, with a default value of 1.
    auto content_attribute_value = get_attribute(AttributeNames::start).value_or("1"_utf16);
    if (auto maybe_number = HTML::parse_integer(content_attribute_value); maybe_number.has_value())
        return *maybe_number;
    return 1;
}

void HTMLOListElement::set_start(WebIDL::Long start)
{
    set_attribute_value(AttributeNames::start, Utf16String::number(start));
}

}
