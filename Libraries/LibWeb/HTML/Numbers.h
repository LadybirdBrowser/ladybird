/*
 * Copyright (c) 2023, Jonatan Klemets <jonatan.r.klemets@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/Utf16String.h>
#include <LibWeb/Export.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::HTML {

WEB_API Optional<i32> parse_integer(Utf16View string);
Optional<Utf16View> parse_integer_digits(Utf16View string);

WEB_API Optional<u32> parse_non_negative_integer(Utf16View string);
Optional<Utf16View> parse_non_negative_integer_digits(Utf16View string);

WEB_API Optional<double> parse_floating_point_number(Utf16View string);

WEB_API Vector<double> parse_list_of_floating_point_numbers(Utf16View string);

WEB_API bool is_valid_floating_point_number(Utf16View string);

WEB_API WebIDL::ExceptionOr<String> convert_non_negative_integer_to_string(WebIDL::Long);

// https://html.spec.whatwg.org/multipage/tables.html#algorithm-for-processing-rows
// The colspan and rowspan that a cell's colspan and rowspan attributes, as given, are taken as in steps 8 and 9.
WebIDL::UnsignedLong table_cell_column_span(Optional<Utf16String> const& col_span_attribute);
WebIDL::UnsignedLong table_cell_row_span(Optional<Utf16String> const& row_span_attribute);

}
