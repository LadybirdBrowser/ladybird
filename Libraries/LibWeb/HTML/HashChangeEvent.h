/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/String.h>
#include <AK/Utf16FlyString.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HighResolutionTime/DOMHighResTimeStamp.h>

namespace Web::HTML {

// The Event of a new trusted HashChangeEvent whose time stamp is the given one, for the implementation to fire.
GC::Ref<DOM::Event> create_hash_change_event(HighResolutionTime::DOMHighResTimeStamp, Utf16FlyString const& type, String const& old_url, String const& new_url);

// The Event of a new HashChangeEvent whose type is the empty string, for createEvent().
GC::Ref<DOM::Event> create_hash_change_event(HighResolutionTime::DOMHighResTimeStamp);

}
