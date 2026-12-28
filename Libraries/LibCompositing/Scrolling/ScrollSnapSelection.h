/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Vector.h>
#include <LibCompositing/Forward.h>
#include <LibWebCommon/PixelUnits.h>

// What scroll snap position selection is asked and answers, on the main thread and in the compositor process alike.
// The selection is libcompositing_rust's scrolling::scroll_snap_selection. Everything here is in CSS pixels.

namespace Compositing {

// The box a snap area belongs to, which identifies the area across relayouts and across processes. A node's unique ID
// is never reused, so an area removed from the document keeps an identity no live area ever takes again and is no
// longer a snap area the container can be returned to.
struct SnapAreaIdentity {
    Web::UniqueNodeID node_id {};
    // 0 for the element's own box; otherwise the pseudo-element the box is generated for, plus one.
    u8 pseudo_element_type { 0 };

    bool operator==(SnapAreaIdentity const&) const = default;

    bool is_valid() const { return node_id.value() != 0; }
    bool is_pseudo_element() const { return pseudo_element_type != 0; }
};

// The snap areas a scroll container is snapped to in each axis, so that it can be re-snapped to those same snap areas
// after a content change.
struct SnappedAreas {
    Vector<SnapAreaIdentity> x;
    Vector<SnapAreaIdentity> y;

    bool is_empty() const { return x.is_empty() && y.is_empty(); }
};

struct SnapDestination {
    Web::CSSPixelPoint position;
    // Whether a snap position was selected in each axis; an axis whose snap positions are all ineligible for the
    // scroll keeps the destination it was given.
    bool snapped_x { false };
    bool snapped_y { false };
    // Whether snap position selection ran in each axis. An axis the scroll did not travel in is not evaluated, and
    // whatever snap area the container is snapped to there remains snapped.
    bool evaluated_x { false };
    bool evaluated_y { false };
    SnappedAreas snapped_areas {};
};

}
