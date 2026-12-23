/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2020-2021, the SerenityOS developers.
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Parser/Parser.h>

namespace Web::CSS::Parser {

Optional<SelectorList> Parser::parse_as_selector(Utf16View source, SelectorParsingMode mode)
{
    return parse_selector_list_in_rust(source, m_declared_namespaces, false, mode == SelectorParsingMode::Forgiving);
}

}
