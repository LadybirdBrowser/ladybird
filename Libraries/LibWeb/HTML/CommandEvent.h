/*
 * Copyright (c) 2025, Glenn Skrzypczak <glenn.skrzypczak@gmail.com>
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

// The Event of a new trusted CommandEvent whose time stamp is the given one, for the implementation to fire.
GC::Ref<DOM::Event> create_command_event(HighResolutionTime::DOMHighResTimeStamp, Utf16FlyString const& type, DOM::EventInit const&, DOM::Element& source, Utf16String const& command);

}
