/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibGC/Ptr.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// A trusted SubmitEvent.
GC::Ref<DOM::Event> create_submit_event(Utf16FlyString const& type, DOM::EventInit const&, GC::Ptr<HTMLElement> submitter);

}
