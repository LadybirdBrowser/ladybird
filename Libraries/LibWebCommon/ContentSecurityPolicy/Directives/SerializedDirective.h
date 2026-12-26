/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>

namespace Web::ContentSecurityPolicy::Directives {

struct SerializedDirective {
    Utf16FlyString name;
    Vector<Utf16String> value;
};

}

#include <LibWebCommon/ContentSecurityPolicy/Directives/SerializedDirectiveCodecs.h>
