/*
 * Copyright (c) 2026, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Forward.h>

namespace Web::CSS {

// Drop the rule cache of a scope one of its sheets changed in, and the scope's counter styles when the sheet can
// change them.
void invalidate_rule_cache_after_style_sheet_change(StyleScope&, StyleSheetState const& sheet);

// Drop the rule cache of every scope that owns `style_sheet`, because the rules it contributes to them moved.
void invalidate_rule_cache_for_style_sheet_owners(StyleSheetState const& style_sheet);

}
