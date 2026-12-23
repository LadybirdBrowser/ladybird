/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Selector.h>

namespace Web::CSS {

u8 pseudo_element_to_ffi(Optional<PseudoElement> pseudo_element)
{
    if (!pseudo_element.has_value())
        return NumericLimits<u8>::max();
    if (*pseudo_element == PseudoElement::UnknownWebKit)
        return to_underlying(PseudoElement::KnownPseudoElementCount);
    VERIFY(*pseudo_element < PseudoElement::KnownPseudoElementCount);
    return to_underlying(*pseudo_element);
}

Optional<PseudoElement> pseudo_element_from_ffi(u8 pseudo_element)
{
    if (pseudo_element == NumericLimits<u8>::max())
        return {};
    if (pseudo_element == to_underlying(PseudoElement::KnownPseudoElementCount))
        return PseudoElement::UnknownWebKit;
    VERIFY(pseudo_element < to_underlying(PseudoElement::KnownPseudoElementCount));
    return static_cast<PseudoElement>(pseudo_element);
}

Utf16String serialize_pseudo_element(PseudoElement pseudo_element)
{
    if (pseudo_element == PseudoElement::UnknownWebKit)
        return {};
    return Utf16String::formatted("::{}", pseudo_element_name(pseudo_element));
}

}
