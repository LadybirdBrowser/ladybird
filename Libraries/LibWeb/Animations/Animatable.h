/*
 * Copyright (c) 2024, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2024, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Animations/RecordHandles.h>
#include <LibWeb/Animations/RustFFI.h>
#include <LibWeb/Export.h>

namespace Web::Animations {

// https://drafts.csswg.org/web-animations-1/#animatable
// OPTIMIZATION: DOM::Element is the only subclass, which this reaches with a static cast, so that this has no virtual
//               functions, and adds no vtable pointer to every element.
class WEB_API Animatable {
public:
    // The element's lists of its animations, created where it holds none yet, which also follow what the element
    // published of the effects that target it to the style engine.
    RustFFI::ElementAnimations& ensure_animations();

protected:
    ~Animatable();

    void visit_edges(GC::Cell::Visitor&);
    // Lets go of the animations as the GC finalizes the element, so that an animation that only the lists held is no
    // longer alive to the host before anything else runs.
    void finalize_animations();

private:
    // The lists, created as the element first holds an animation, which the element owns.
    RustFFI::ElementAnimations* m_animations { nullptr };
};

}
