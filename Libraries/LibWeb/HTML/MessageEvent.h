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

namespace Web::HTML {

// NB: The implementation only fires MessageEvents whose data is a string.
struct MessageEventInit {
    Utf16String data;
    GC::RootVector<GC::Ref<MessagePort>> ports {};
    GC::Ptr<MessagePort> source;
};

// A trusted MessageEvent with the given origin, or the empty string if none is given.
WEB_API GC::Ref<DOM::Event> create_message_event(Utf16FlyString const& type, MessageEventInit const&, Optional<URL::Origin> const& origin = {});

}
