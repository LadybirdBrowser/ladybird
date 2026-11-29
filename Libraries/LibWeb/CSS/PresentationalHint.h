/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/CSS/StyleValues/RustStyleValueHandle.h>
#include <LibWeb/Forward.h>

namespace Web::CSS {

// A presentational hint: the value of a property that an attribute of an element maps to, which the style engine
// cascades as a declaration of the element's own.
// https://html.spec.whatwg.org/multipage/rendering.html#presentational-hints
struct PresentationalHint {
    PropertyID property_id;
    RustStyleValueHandle value;

    bool operator==(PresentationalHint const&) const = default;
};

}
