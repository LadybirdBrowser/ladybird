/*
 * Copyright (c) 2024, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/CSS/StyleSheetIdentifier.h>

namespace Web::CSS {

// What names each of the CSS style sheets of the document, and the sheets they import.
WEB_API Vector<StyleSheetIdentifier> style_sheet_identifiers_of(DOM::Document const&);

}
