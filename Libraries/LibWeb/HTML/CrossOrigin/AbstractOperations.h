/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/CrossOrigin/CrossOriginPropertyDescriptorMap.h>

namespace JS {

class HostObject;

}

namespace Web::HTML {

template<typename Callback>
decltype(auto) invoke_on_window(Window* window, RemoteWindow* remote_window, Callback&& callback)
{
    if (remote_window)
        return callback(*remote_window);
    return callback(*window);
}

bool is_platform_object_same_origin(Location const&);
bool is_platform_object_same_origin(Window const&);
bool is_platform_object_same_origin(RemoteWindow const&);

// The [[CrossOriginPropertyDescriptorMap]] internal slot of a Location or Window wrapper. It lives in a companion cell
// in the wrapper's host data, which is created on first use.
WEB_API CrossOriginPropertyDescriptorMap& cross_origin_property_descriptor_map(JS::HostObject& location_or_window_wrapper);

}
