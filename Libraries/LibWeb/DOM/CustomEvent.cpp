/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/CustomEvent.h>
#include <LibWeb/DOM/Event.h>

namespace Web::DOM {

extern "C" {
// Defined in Bindings/Rust/src/dom/custom_event.rs.
Event* web_rust_custom_event_create_with_interface_detail(HighResolutionTime::DOMHighResTimeStamp time_stamp, FlatPtr type, HTML::EnvironmentSettingsObject&, Bindings::InterfaceName, Bindings::RustInterfaceCell* detail);
Event* web_rust_custom_event_create_for_create_event(HighResolutionTime::DOMHighResTimeStamp time_stamp);
}

GC::Ref<Event> create_custom_event(HighResolutionTime::DOMHighResTimeStamp time_stamp, Utf16FlyString const& type, HTML::EnvironmentSettingsObject& detail_settings_object, Bindings::InterfaceName interface_name, Bindings::RustInterfaceCell& detail)
{
    return *web_rust_custom_event_create_with_interface_detail(time_stamp, type.raw_identity(), detail_settings_object, interface_name, &detail);
}

GC::Ref<Event> create_custom_event(HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return *web_rust_custom_event_create_for_create_event(time_stamp);
}

}
