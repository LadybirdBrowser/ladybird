/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebCommon/HTML/FileFilter.h>

namespace Web::HTML {

void FileFilter::add_filter(FilterType filter)
{
    if (!filters.contains_slow(filter))
        filters.append(move(filter));
}

}
