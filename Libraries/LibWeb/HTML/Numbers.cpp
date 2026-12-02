/*
 * Copyright (c) 2023, Jonatan Klemets <jonatan.r.klemets@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16View.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/HTML/Numbers.h>

// NB: libweb_rust runs the algorithms, see Rust/src/html/microsyntaxes.rs.

namespace Web::HTML {

template<typename Callback>
static decltype(auto) with_code_units(Utf16View string, Callback callback)
{
    if (string.has_latin1_storage())
        return callback(string.latin1_span().data(), nullptr, string.length_in_code_units());
    return callback(nullptr, reinterpret_cast<u16 const*>(string.utf16_span().data()), string.length_in_code_units());
}

static Optional<Utf16View> integer_digits(Utf16View string, bool non_negative)
{
    size_t start = 0;
    size_t length = 0;
    auto found = with_code_units(string, [&](u8 const* latin1, u16 const* utf16, size_t string_length) {
        return DOM::RustFFI::rust_html_integer_digits(latin1, utf16, string_length, non_negative, &start, &length);
    });
    if (!found)
        return {};
    return string.substring_view(start, length);
}

// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-integers
Optional<Utf16View> parse_integer_digits(Utf16View string)
{
    return integer_digits(string, false);
}

Optional<i32> parse_integer(Utf16View string)
{
    i32 value = 0;
    auto parsed = with_code_units(string, [&](u8 const* latin1, u16 const* utf16, size_t length) {
        return DOM::RustFFI::rust_html_parse_integer(latin1, utf16, length, &value);
    });
    if (!parsed)
        return {};
    return value;
}

// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-non-negative-integers
Optional<Utf16View> parse_non_negative_integer_digits(Utf16View string)
{
    return integer_digits(string, true);
}

// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-non-negative-integers
Optional<u32> parse_non_negative_integer(Utf16View string)
{
    u32 value = 0;
    auto parsed = with_code_units(string, [&](u8 const* latin1, u16 const* utf16, size_t length) {
        return DOM::RustFFI::rust_html_parse_non_negative_integer(latin1, utf16, length, &value);
    });
    if (!parsed)
        return {};
    return value;
}

// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-floating-point-number-values
Optional<double> parse_floating_point_number(Utf16View string)
{
    double value = 0;
    auto parsed = with_code_units(string, [&](u8 const* latin1, u16 const* utf16, size_t length) {
        return DOM::RustFFI::rust_html_parse_floating_point_number(latin1, utf16, length, &value);
    });
    if (!parsed)
        return {};
    return value;
}

// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-a-list-of-floating-point-numbers
Vector<double> parse_list_of_floating_point_numbers(Utf16View string)
{
    Vector<double> numbers;
    with_code_units(string, [&](u8 const* latin1, u16 const* utf16, size_t length) {
        DOM::RustFFI::rust_html_parse_list_of_floating_point_numbers(latin1, utf16, length, &numbers, [](void* list, double number) {
            static_cast<Vector<double>*>(list)->append(number);
        });
    });
    return numbers;
}

// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#valid-floating-point-number
bool is_valid_floating_point_number(Utf16View string)
{
    return with_code_units(string, DOM::RustFFI::rust_html_is_valid_floating_point_number);
}

// This implements step 8 in the spec here:
// https://html.spec.whatwg.org/multipage/tables.html#algorithm-for-processing-rows
WebIDL::UnsignedLong table_cell_column_span(Optional<Utf16String> const& col_span_attribute)
{
    if (!col_span_attribute.has_value())
        return DOM::RustFFI::rust_html_table_cell_column_span(false, nullptr, nullptr, 0);
    return with_code_units(*col_span_attribute, [](u8 const* latin1, u16 const* utf16, size_t length) {
        return DOM::RustFFI::rust_html_table_cell_column_span(true, latin1, utf16, length);
    });
}

// This implements step 9 in the spec here:
// https://html.spec.whatwg.org/multipage/tables.html#algorithm-for-processing-rows
WebIDL::UnsignedLong table_cell_row_span(Optional<Utf16String> const& row_span_attribute)
{
    if (!row_span_attribute.has_value())
        return DOM::RustFFI::rust_html_table_cell_row_span(false, nullptr, nullptr, 0);
    return with_code_units(*row_span_attribute, [](u8 const* latin1, u16 const* utf16, size_t length) {
        return DOM::RustFFI::rust_html_table_cell_row_span(true, latin1, utf16, length);
    });
}

}
