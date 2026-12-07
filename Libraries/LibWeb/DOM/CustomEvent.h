/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HighResolutionTime/DOMHighResTimeStamp.h>

namespace Web::Bindings {

enum class InterfaceName : u16;
class RustInterfaceCell;

}

namespace Web::DOM {

// NB: The detail is the wrapper, in the realm of the settings object, of an object of an interface implemented in Rust.
WEB_API GC::Ref<Event> create_custom_event(HighResolutionTime::DOMHighResTimeStamp, Utf16FlyString const& type, HTML::EnvironmentSettingsObject& detail_settings_object, Bindings::InterfaceName, Bindings::RustInterfaceCell& detail);

template<typename T>
requires(IsBaseOf<Bindings::RustInterfaceCell, T> && requires { T::s_interface_name; })
GC::Ref<Event> create_custom_event(HighResolutionTime::DOMHighResTimeStamp time_stamp, Utf16FlyString const& type, HTML::EnvironmentSettingsObject& detail_settings_object, T& detail)
{
    return create_custom_event(time_stamp, type, detail_settings_object, T::s_interface_name, detail);
}

GC::Ref<Event> create_custom_event(HighResolutionTime::DOMHighResTimeStamp);

}
