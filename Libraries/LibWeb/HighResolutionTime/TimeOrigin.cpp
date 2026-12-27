/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>

namespace Web::HighResolutionTime {

extern "C" {
double web_high_resolution_time_relative_high_resolution_time(double, HTML::EnvironmentSettingsObject const&);
double web_high_resolution_time_current_high_resolution_time(HTML::EnvironmentSettingsObject&);
double web_high_resolution_time_get_time_origin_timestamp(HTML::EnvironmentSettingsObject&);
double web_high_resolution_time_estimated_monotonic_time_of_the_unix_epoch();
}

// https://w3c.github.io/hr-time/#dfn-get-time-origin-timestamp
DOMHighResTimeStamp get_time_origin_timestamp(HTML::EnvironmentSettingsObject const& global_settings_object)
{
    // To get time origin timestamp, given a global object global, run the following steps, which return a duration:
    // 1. Let timeOrigin be global's relevant settings object's time origin.
    auto time_origin = global_settings_object.time_origin();

    // 2. Return the duration from the estimated monotonic time of the Unix epoch to timeOrigin.
    return time_origin - estimated_monotonic_time_of_the_unix_epoch();
}

// https://w3c.github.io/hr-time/#dfn-current-high-resolution-time
DOMHighResTimeStamp current_high_resolution_time(HTML::EnvironmentSettingsObject const& global_settings_object)
{
    // The current high resolution time given a global object current global must return the result
    // of relative high resolution time given unsafe shared current time and current global.
    return HighResolutionTime::relative_high_resolution_time(HighResolutionTime::unsafe_shared_current_time(), global_settings_object);
}

// https://w3c.github.io/hr-time/#dfn-relative-high-resolution-time
DOMHighResTimeStamp relative_high_resolution_time(DOMHighResTimeStamp time, HTML::EnvironmentSettingsObject const& global_settings_object)
{
    return web_high_resolution_time_relative_high_resolution_time(time, global_settings_object);
}

extern "C" {

double web_high_resolution_time_current_high_resolution_time(HTML::EnvironmentSettingsObject& settings_object)
{
    return current_high_resolution_time(settings_object);
}

double web_high_resolution_time_get_time_origin_timestamp(HTML::EnvironmentSettingsObject& settings_object)
{
    return get_time_origin_timestamp(settings_object);
}

double web_high_resolution_time_estimated_monotonic_time_of_the_unix_epoch()
{
    return estimated_monotonic_time_of_the_unix_epoch();
}
}

}
