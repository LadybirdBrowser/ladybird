/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <LibGC/Ptr.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HighResolutionTime/DOMHighResTimeStamp.h>

namespace Web::HTML {

// The Event of a new trusted ErrorEvent whose time stamp is the given one, with the message, for the
// implementation to fire.
GC::Ref<DOM::Event> create_error_event(HighResolutionTime::DOMHighResTimeStamp, Utf16FlyString const& type, Utf16String const& message);

}
