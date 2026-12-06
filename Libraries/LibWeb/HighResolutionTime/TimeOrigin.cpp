/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>

namespace Web::HighResolutionTime {

extern "C" {
double web_high_resolution_time_current_high_resolution_time(JSObject* global_object);
double web_high_resolution_time_get_time_origin_timestamp(JSObject* global_object);
double web_high_resolution_time_estimated_monotonic_time_of_the_unix_epoch();
double web_high_resolution_time_coarsen_time(double timestamp);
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

// https://w3c.github.io/hr-time/#dfn-relative-high-resolution-coarse-time
static DOMHighResTimeStamp relative_high_resolution_coarsen_time(DOMHighResTimeStamp coarsen_time, HTML::EnvironmentSettingsObject const& global_settings_object)
{
    // The relative high resolution coarse time given a moment from the monotonic clock coarseTime and a global object global, is the duration from global's relevant settings object's time origin to coarseTime.
    auto time_origin = global_settings_object.time_origin();
    return coarsen_time - time_origin;
}

// https://w3c.github.io/hr-time/#dfn-relative-high-resolution-time
DOMHighResTimeStamp relative_high_resolution_time(DOMHighResTimeStamp time, HTML::EnvironmentSettingsObject const& global_settings_object)
{
    // 1. Let coarse time be the result of calling coarsen time with time and global’s relevant settings object’s cross-origin isolated capability.
    auto coarse_time = coarsen_time(time, global_settings_object.cross_origin_isolated_capability());

    // 2. Return the relative high resolution coarse time for coarse time and global.
    return relative_high_resolution_coarsen_time(coarse_time, global_settings_object);
}

extern "C" {

double web_high_resolution_time_current_high_resolution_time(JSObject* global_object)
{
    return current_high_resolution_time(HTML::relevant_settings_object(*JS::HostABI::object_from_abi(global_object)));
}

double web_high_resolution_time_get_time_origin_timestamp(JSObject* global_object)
{
    return get_time_origin_timestamp(HTML::relevant_settings_object(*JS::HostABI::object_from_abi(global_object)));
}

double web_high_resolution_time_estimated_monotonic_time_of_the_unix_epoch()
{
    return estimated_monotonic_time_of_the_unix_epoch();
}

double web_high_resolution_time_coarsen_time(double timestamp)
{
    return coarsen_time(timestamp);
}
}

}
