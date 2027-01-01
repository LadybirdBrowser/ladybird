/*
 * Copyright (c) 2021-2023, Sam Atkins <atkinssj@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebCommon/CSS/PreferredColorScheme.h>

namespace Web::CSS {

PreferredColorScheme preferred_color_scheme_from_string(Utf16View value)
{
    if (value.equals_ignoring_ascii_case(u"light"sv))
        return PreferredColorScheme::Light;
    if (value.equals_ignoring_ascii_case(u"dark"sv))
        return PreferredColorScheme::Dark;
    return PreferredColorScheme::Auto;
}

}
