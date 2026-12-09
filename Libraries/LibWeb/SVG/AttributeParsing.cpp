/*
 * Copyright (c) 2020, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2022, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2023, MacDue <macdue@dueutil.tech>
 * Copyright (c) 2024, Tim Ledbetter <timledbetter@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16View.h>
#include <LibWeb/SVG/AttributeParsing.h>
#include <LibWeb/SVG/ParserRustFFI.h>

namespace Web::SVG {

static RustFFI::FfiUtf16View ffi_svg_input(Utf16View input)
{
    return {
        .latin1 = input.has_latin1_storage() ? input.latin1_span().data() : nullptr,
        .utf16 = input.has_latin1_storage() ? nullptr : reinterpret_cast<u16 const*>(input.utf16_span().data()),
        .length = input.length_in_code_units(),
    };
}

Optional<float> parse_number(Utf16View input)
{
    float value;
    if (!RustFFI::rust_parse_svg_number(ffi_svg_input(input), &value))
        return {};
    return value;
}

Optional<NumberPercentage> parse_number_percentage(Utf16View input)
{
    float value;
    bool is_percentage;
    if (!RustFFI::rust_parse_svg_number_percentage(ffi_svg_input(input), &value, &is_percentage))
        return {};
    return NumberPercentage { value, is_percentage };
}

Vector<float> parse_table_values(Utf16View input)
{
    Vector<float> values;
    RustFFI::rust_parse_svg_table_values(ffi_svg_input(input), &values, [](void* context, float const* data, size_t length) {
        auto& values = *static_cast<Vector<float>*>(context);
        values.ensure_capacity(length);
        for (size_t i = 0; i < length; ++i)
            values.unchecked_append(data[i]);
    });
    return values;
}

Optional<double> parse_clock_value_in_milliseconds(Utf16View input)
{
    double value;
    if (!RustFFI::rust_parse_svg_clock_value_in_milliseconds(ffi_svg_input(input), &value))
        return {};
    return value;
}

}
