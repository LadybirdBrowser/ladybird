/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/HTMLTableColElement.h>
#include <LibWeb/HTML/Numbers.h>

namespace Web::HTML {

HTMLTableColElement::HTMLTableColElement(DOM::VtableProbe probe)
    : HTMLElement(probe)
{
}

// https://html.spec.whatwg.org/multipage/tables.html#dom-colgroup-span
WebIDL::UnsignedLong HTMLTableColElement::span() const
{
    // The span IDL attribute must reflect the content attribute of the same name. It is clamped to the range [1, 1000], and its default value is 1.
    if (auto span_string = get_attribute(HTML::AttributeNames::span); span_string.has_value()) {
        if (auto span_digits = parse_non_negative_integer_digits(*span_string); span_digits.has_value()) {
            auto span = span_digits->to_number<i64>();
            // NOTE: If span has no value at this point, the value must be larger than NumericLimits<i64>::max(), so return the maximum value of 1000.
            if (!span.has_value())
                return 1000;
            return clamp(*span, 1, 1000);
        }
    }
    return 1;
}

void HTMLTableColElement::set_span(unsigned int value)
{
    if (value > 2147483647)
        value = 1;
    set_attribute_value(HTML::AttributeNames::span, Utf16String::number(value));
}

}
