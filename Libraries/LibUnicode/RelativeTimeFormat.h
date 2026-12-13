/*
 * Copyright (c) 2022-2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/StringView.h>
#include <AK/Utf16String.h>
#include <AK/Utf16View.h>
#include <AK/Vector.h>
#include <LibUnicode/Forward.h>

namespace Unicode {

// These are just the subset of fields in the CLDR required for ECMA-402.
enum class TimeUnit {
    Second,
    Minute,
    Hour,
    Day,
    Week,
    Month,
    Quarter,
    Year,
};
Utf16String time_unit_to_string(TimeUnit);

enum class NumericDisplay {
    Always,
    Auto,
};

class RelativeTimeFormat {
public:
    AK_ALLOC_WITH_KMALLOC;

    static NonnullOwnPtr<RelativeTimeFormat> create(Utf16View locale, Style style);
    virtual ~RelativeTimeFormat() = default;

    virtual size_t memory_size() const = 0;

    struct Partition {
        Utf16String type;
        Utf16String value;
        Utf16String unit;
    };

    virtual Utf16String format(double, TimeUnit, NumericDisplay) const = 0;
    virtual Vector<Partition> format_to_parts(double, TimeUnit, NumericDisplay) const = 0;

protected:
    RelativeTimeFormat() = default;
};

}
