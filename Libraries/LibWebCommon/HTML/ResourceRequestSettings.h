/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWebCommon/HTML/CORSSettingAttribute.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>

namespace Web::HTML {

// What an image or media element's attributes say about the request for its resource.
struct ResourceRequestSettings {
    CORSSettingAttribute cors_setting { CORSSettingAttribute::NoCORS };
    ReferrerPolicy::ReferrerPolicy referrer_policy { ReferrerPolicy::ReferrerPolicy::EmptyString };
    // https://html.spec.whatwg.org/multipage/images.html#use-srcset-or-picture
    bool uses_srcset_or_picture { false };
};

}

#include <LibWebCommon/HTML/ResourceRequestSettingsCodecs.h>
