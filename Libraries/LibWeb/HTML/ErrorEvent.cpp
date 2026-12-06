/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Bindings/RustEventTarget.h>
#include <LibWeb/HTML/ErrorEvent.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/error_event.rs.
DOM::Event* web_rust_error_event_create(HighResolutionTime::DOMHighResTimeStamp time_stamp, FlatPtr type, FlatPtr message);
}

GC::Ref<DOM::Event> create_error_event(HighResolutionTime::DOMHighResTimeStamp time_stamp, Utf16FlyString const& type, Utf16String const& message)
{
    return *web_rust_error_event_create(time_stamp, type.raw_identity(), message.raw_identity());
}

}
