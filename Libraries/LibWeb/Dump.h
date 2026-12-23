/*
 * Copyright (c) 2018-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/StringBuilder.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web {

WEB_API void dump_tree(HTML::LocalNavigable&);
void dump_tree(StringBuilder&, DOM::Node const&);
WEB_API void dump_tree(DOM::Node const&);
WEB_API void dump_tree(StringBuilder&, Layout::Node const&, bool interactive = false);
WEB_API void dump_tree(Layout::Node const&);
WEB_API void dump_sheet(CSS::StyleSheetState const&);

inline void dump_indent(StringBuilder& builder, int indent_levels)
{
    builder.append_repeated("  "sv, indent_levels);
}

}
