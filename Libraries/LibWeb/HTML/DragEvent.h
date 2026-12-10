/*
 * Copyright (c) 2024, Maciej <sppmacd@pm.me>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Forward.h>
#include <LibWeb/UIEvents/MouseEvent.h>

namespace Web::HTML {

GC::Ref<DOM::Event> create_drag_event_for_create_event(HighResolutionTime::DOMHighResTimeStamp);

}
