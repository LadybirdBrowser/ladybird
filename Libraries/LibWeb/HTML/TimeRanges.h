/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Span.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/TimeRanges.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/media.html#time-ranges
class TimeRanges final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(TimeRanges, time_ranges)

public:
    struct Range {
        double start;
        double end;
    };

    [[nodiscard]] static GC::Ref<TimeRanges> create(ReadonlySpan<Range> = {});

    size_t length() const;
    Range range(size_t index) const;
};

}
