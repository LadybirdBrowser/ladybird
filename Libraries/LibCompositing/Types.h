/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Assertions.h>
#include <AK/DistinctNumeric.h>
#include <AK/EnumBits.h>
#include <AK/Optional.h>
#include <AK/Types.h>
#include <LibCompositing/Export.h>
#include <LibGfx/Rect.h>
#include <LibIPC/Forward.h>
#include <LibWebCommon/Page/AsyncScrollNodeStableID.h>
#include <LibWebCommon/Page/CompositorContextId.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/Page/InputRoutingDecision.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebCommon/PixelUnits.h>

namespace Compositing {

AK_TYPEDEF_DISTINCT_ORDERED_ID(u64, ScreenshotRequestId);

using AsyncScrollOperationID = u64;

// Where a reader of the compositor's async scroll updates takes them from: the ones the compositor pushed
// (already here, in order with the input it forwarded), or the compositor's state as of now, asked for
// synchronously, for a reader that routes input against the offsets the compositor holds this instant.
enum class AsyncScrollUpdateFreshness : u8 {
    Pushed,
    FromCompositor,
};

enum class ScrollAnimationKind : u8 {
    SmoothScroll,
    Wheel,
    Momentum,
    Keyboard,
};

// Where the first step of a wheel gesture over a position goes, as far as the admission and the hit test decide it.
struct FirstWheelStepRoute {
    Web::InputRoutingDecision decision;
    Optional<Web::AsyncScrollNodeStableID> scroller {};
};

struct FirstWheelStepRouteForTesting {
    FirstWheelStepRoute route;
    // The document whose scrolling state decided the route.
    Optional<Web::UniqueNodeID> document_id;
};

}

#include <LibCompositing/TypesCodecs.h>
