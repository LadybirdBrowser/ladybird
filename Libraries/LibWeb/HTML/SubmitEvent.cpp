/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/SubmitEvent.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/submit_event.rs.
DOM::Event* web_rust_submit_event_create(FlatPtr type, bool bubbles, bool cancelable, bool composed, HTMLElement* submitter);
}

GC::Ref<DOM::Event> create_submit_event(Utf16FlyString const& type, DOM::EventInit const& event_init, GC::Ptr<HTMLElement> submitter)
{
    return *web_rust_submit_event_create(type.raw_identity(), event_init.bubbles, event_init.cancelable, event_init.composed, submitter.ptr());
}

}
