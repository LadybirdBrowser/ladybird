/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/HTML/TimeRanges.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/time_ranges.rs.
void* web_rust_time_ranges_create(JSVM*, TimeRanges::Range const* ranges, size_t count);
size_t web_rust_time_ranges_length(Bindings::RustInterfaceCell const*);
TimeRanges::Range web_rust_time_ranges_range(Bindings::RustInterfaceCell const*, size_t index);
}

GC::Ref<TimeRanges> TimeRanges::create(ReadonlySpan<Range> ranges)
{
    return GC::Ref { *static_cast<TimeRanges*>(web_rust_time_ranges_create(JS::HostABI::vm_to_abi(JS::VM::the()), ranges.data(), ranges.size())) };
}

size_t TimeRanges::length() const
{
    return web_rust_time_ranges_length(this);
}

TimeRanges::Range TimeRanges::range(size_t index) const
{
    VERIFY(index < length());
    return web_rust_time_ranges_range(this, index);
}

}
