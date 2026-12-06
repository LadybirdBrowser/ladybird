/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HighResolutionTime/Clocks.h>
#include <LibWebCommon/HighResolutionTime/DOMHighResTimeStamp.h>

namespace Web::HighResolutionTime {

// NB: These take the relevant settings object of the global object that the spec gives them, which is all that they
//     use of it.
DOMHighResTimeStamp get_time_origin_timestamp(HTML::EnvironmentSettingsObject const&);
WEB_API DOMHighResTimeStamp current_high_resolution_time(HTML::EnvironmentSettingsObject const&);
DOMHighResTimeStamp relative_high_resolution_time(DOMHighResTimeStamp, HTML::EnvironmentSettingsObject const&);

}
