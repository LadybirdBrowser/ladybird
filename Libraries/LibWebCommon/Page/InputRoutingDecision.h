/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>

namespace Web {

// What decided where an input event went, and why, at one step of its way from the UI to the page.
enum class InputRoutingDecision : u8 {
    ContextNotPresenting,
    NoAsyncScrollingState,
    BlockingWheelEventListeners,
    NoScrollNode,
    StaleWheelEventListeners,
    StepOvertaken,
    GestureEndWithNothingToSnap,
    SnappedAtGestureEnd,
    HitTestTargetsOfAnotherVisualContextTree,
    BlockedByMainThreadRegion,
    BlockedByWheelEventRegion,
    NoScrollTarget,
    ScrollerInOtherDocument,
    StepWithoutDelta,
    PannedVisualViewport,
    Latched,
    LatchedOutermostScrollerToStretch,
    ContinuedLatch,
    HandedToNestedContext,
    NestedContextPassedStepOn,
    NestedContextUnavailable,
    NotOverAScrollbar,
    NotPrimaryButton,
    HoveringViewportScrollbar,
    HoveringElementScrollbar,
    BeganScrollbarDrag,
    ContinuedScrollbarDrag,
    EndedScrollbarDrag,
    NoScrollbarDrag,
    LeftDuringScrollbarDrag,
    GestureEndAbsorbedByFling,
    FlingStarted,
    MomentumInterrupted,
    NotDispatchedByCompositor,
    ConsumedByCompositor,
    ForwardedToPage,
    NoAnswerFromCompositor,
    CoalescedIntoLaterEvent,
    DroppedWithoutLocalRoot,
    DroppedOutdatedPointerMove,
    ForwardedToRemoteFrame,
    CompositorDisplayListOutdated,
    StepExceedsInputLeftToThePage,
    DefaultActionPerformedByCompositor,
    NoWheelTarget,
    HandedToNestedNavigable,
    DispatchedWheelEvent,
    PageCanceledWheelEvent,
    ScrollKeptByOverscrollBehavior,
    ScrollbarDragDrivenByCompositor,
    WheelStepZoomsTheBrowser,
    FinishedAccepted,
    FinishedHandled,
    FinishedCancelled,
    FinishedDropped,
    FinishedNothingToScroll,
};

}

#include <LibWebCommon/Page/InputRoutingDecisionCodecs.h>
