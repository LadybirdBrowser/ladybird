/*
 * Copyright (c) 2023, Kenneth Myhra <kennethmyhra@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/FormDataEvent.h>
#include <LibWeb/XHR/FormData.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/form_data_event.rs.
DOM::Event* web_rust_form_data_event_create(HighResolutionTime::DOMHighResTimeStamp time_stamp, FlatPtr type, bool bubbles, bool cancelable, bool composed, XHR::FormData* form_data);
}

GC::Ref<DOM::Event> create_form_data_event(HighResolutionTime::DOMHighResTimeStamp time_stamp, Utf16FlyString const& type, DOM::EventInit const& event_init, XHR::FormData& form_data)
{
    return *web_rust_form_data_event_create(time_stamp, type.raw_identity(), event_init.bubbles, event_init.cancelable, event_init.composed, &form_data);
}

}
