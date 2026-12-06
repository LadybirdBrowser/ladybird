/*
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <LibGC/Ptr.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HighResolutionTime/DOMHighResTimeStamp.h>

namespace Web::HTML {

// The Event of a new trusted BeforeUnloadEvent whose time stamp is the given one, for the implementation to
// fire.
GC::Ref<DOM::Event> create_before_unload_event(HighResolutionTime::DOMHighResTimeStamp, Utf16FlyString const& type, DOM::EventInit const&);

// The Event of a new BeforeUnloadEvent whose type is the empty string, for createEvent().
GC::Ref<DOM::Event> create_before_unload_event(HighResolutionTime::DOMHighResTimeStamp);

// The returnValue of the event, if it is a BeforeUnloadEvent.
Optional<Utf16String> before_unload_event_return_value(DOM::Event const&);

}
