/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Selector.h>

namespace Web::CSS {

Utf16String serialize_pseudo_element(PseudoElement pseudo_element)
{
    if (pseudo_element == PseudoElement::UnknownWebKit)
        return {};
    return Utf16String::formatted("::{}", pseudo_element_name(pseudo_element));
}

}
