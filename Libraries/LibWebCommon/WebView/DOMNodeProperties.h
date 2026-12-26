/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/JsonValue.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/Forward.h>

namespace WebView {

struct WEBCOMMON_API DOMNodeProperties {
    enum class Type {
        AppliedStyleRules,
        ComputedStyle,
        Layout,
        UsedFonts,
    };

    Type type { Type::ComputedStyle };
    JsonValue properties;
};

}

#include <LibWebCommon/WebView/DOMNodePropertiesCodecs.h>
