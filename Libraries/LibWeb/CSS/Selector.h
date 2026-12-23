/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/RefCounted.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibGC/Ptr.h>
#include <LibWeb/CSS/PseudoClass.h>
#include <LibWeb/CSS/PseudoElement.h>
#include <LibWeb/Forward.h>

namespace Web::CSS {

[[nodiscard]] inline bool is_known_pseudo_element_type(PseudoElement type)
{
    return to_underlying(type) < to_underlying(PseudoElement::KnownPseudoElementCount);
}

Utf16String serialize_pseudo_element(PseudoElement);
u8 pseudo_element_to_ffi(Optional<PseudoElement>);
Optional<PseudoElement> pseudo_element_from_ffi(u8);

}
