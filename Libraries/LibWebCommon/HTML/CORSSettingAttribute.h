/*
 * Copyright (c) 2023, Srikavin Ramkumar <me@srikavin.me>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Types.h>
#include <AK/Utf16View.h>
#include <LibWebCommon/Export.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#cors-settings-attribute
enum class CORSSettingAttribute : u8 {
    NoCORS,
    Anonymous,
    UseCredentials,
};

[[nodiscard]] WEBCOMMON_API CORSSettingAttribute cors_setting_attribute_from_keyword(Optional<Utf16View> keyword);

}

#include <LibWebCommon/HTML/CORSSettingAttributeCodecs.h>
