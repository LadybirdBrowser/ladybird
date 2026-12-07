/*
 * Copyright (c) 2021, Dex♪ <dexes.ttp@gmail.com>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <LibGC/Ptr.h>
#include <LibGC/RootVector.h>
#include <LibURL/Origin.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HighResolutionTime/DOMHighResTimeStamp.h>

namespace Web::HTML {

// NB: The implementation only fires MessageEvents whose data is a string.
struct MessageEventInit {
    Utf16String data;
    GC::RootVector<GC::Ref<MessagePort>> ports {};
    GC::Ptr<MessagePort> source;
};

// The Event of a new trusted MessageEvent whose time stamp is the given one, for the implementation to fire. Its
// origin is the origin if there is one, and the empty string otherwise.
WEB_API GC::Ref<DOM::Event> create_message_event(HighResolutionTime::DOMHighResTimeStamp, Utf16FlyString const& type, MessageEventInit const&, Optional<URL::Origin> const& origin = {});

// The Event of a new MessageEvent whose time stamp is the given one and whose type is the empty string, for
// createEvent().
GC::Ref<DOM::Event> create_message_event(HighResolutionTime::DOMHighResTimeStamp);

}
