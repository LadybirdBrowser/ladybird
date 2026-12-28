/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub mod async_scroll_tree;
pub mod async_scrolling_state;
pub mod display_list;
pub mod elastic_overscroll;
pub mod overlay_fade;
pub mod scroll_fling;
pub mod scroll_snap_selection;
pub mod scroll_state_snapshot;
pub mod smooth_scroll_animation;
pub mod visual_context_tree;
pub mod wheel_gesture_identity;

pub use crate::display_list::commands::{ContextRef, EffectNodeIndex, SpatialNodeIndex};
pub use crate::ipc_types::Compositing_AppliedScrollRequest as AppliedScrollRequest;
pub use crate::ipc_types::Compositing_AsyncScrollOffset as AsyncScrollOffset;
pub use crate::ipc_types::Compositing_KeyboardScrollState as KeyboardScrollState;
pub use crate::ipc_types::Compositing_PendingAsyncScrollUpdates as PendingAsyncScrollUpdates;
pub use crate::ipc_types::Compositing_ScrollAnimationKind as ScrollAnimationKind;
pub use crate::ipc_types::Compositing_ScrollRequest as ScrollRequest;
pub use crate::ipc_types::Compositing_SnapAreaIdentity as SnapAreaIdentity;
pub use crate::ipc_types::Compositing_SnapDestination as SnapDestination;
pub use crate::ipc_types::Compositing_SnappedAreas as SnappedAreas;
pub use crate::ipc_types::Compositing_StartedUserScroll as StartedUserScroll;
pub use crate::ipc_types::Compositing_WheelStepDispatch as WheelStepDispatch;
pub use crate::ipc_types::Web_AsyncScrollNodeKind as AsyncScrollNodeKind;
pub use crate::ipc_types::Web_AsyncScrollNodeStableID as AsyncScrollNodeStableID;
pub use crate::ipc_types::Web_CompositorContextId as CompositorContextId;
pub use crate::ipc_types::Web_DevicePixelPoint as DevicePixelPoint;
pub use crate::ipc_types::Web_InputRoutingDecision as InputRoutingDecision;
pub use crate::ipc_types::Web_KeyEvent as KeyEvent;
pub use crate::ipc_types::Web_KeyEvent_Type as KeyEventType;
pub use crate::ipc_types::Web_MouseEvent as MouseEvent;
pub use crate::ipc_types::Web_MouseEvent_Type as MouseEventType;
pub use crate::ipc_types::Web_OverlayScrollbarVisibility as OverlayScrollbarVisibility;
pub use crate::ipc_types::Web_PinchEvent as PinchEvent;
pub use crate::ipc_types::Web_PointerInputData as PointerInputData;
pub use crate::ipc_types::Web_ScrollGesturePhase as ScrollGesturePhase;
pub use crate::ipc_types::Web_ScrollbarDraggedByCompositor as ScrollbarDraggedByCompositor;
pub use crate::ipc_types::Web_UIEvents_KeyCode as KeyCode;
pub use crate::ipc_types::Web_UIEvents_KeyModifier as KeyModifier;
pub use crate::ipc_types::Web_UIEvents_MouseButton as MouseButton;
pub use crate::ipc_types::Web_UniqueNodeID as UniqueNodeId;
pub use crate::ipc_types::Web_WheelDeltaPrecision as WheelDeltaPrecision;
pub use crate::ipc_types::Web_WheelGestureMark as WheelGestureMark;
pub use crate::visual_context::CompositorScrollNodeKind;
pub use async_scroll_tree::*;
pub use async_scrolling_state::*;
pub use display_list::{AsyncScrollingMetadata, DisplayList};
pub use libgfx_rust::Orientation;
pub use scroll_state_snapshot::{ScrollStateSnapshot, WorldTransformsCache};
pub use visual_context_tree::{ClipBehavior, IncludeVisualViewportTransform, TransformWithOrigin};

use crate::animation_timing::time_value::{max, min};

/// AD-HOC: Wheel events carry no gesture phase information, so a wheel gesture is considered finished once no input of
///         it has moved a scrolling box for this long. The side that scrolled the gesture's steps decides when its
///         input ran out: the compositor reports the end of a gesture whose steps it chained, and the main thread
///         settles the gesture on that report, or after this delay for the steps it scrolled itself.
pub const USER_SCROLL_SETTLE_DELAY: ak::time::Duration = ak::time::Duration::from_milliseconds(500);

/// Besides its pixel delta, wheel input counts how far the wheel turned in 120ths of a tick, the unit of the legacy
/// wheelDelta. A tick is a wheel notch, or one line on platforms that accelerate the wheel by whole lines. Input that
/// reports only a pixel delta counts its ticks from that: a notch scrolls three 40-pixel lines, and precise input has
/// no notches, so it counts one tick per 40-pixel line step.
/// INTEROP: For macOS touchpad scrolling, Blink, WebKit, and Gecko all report 3 units per pixel; Blink and WebKit
///          truncate, Gecko rounds. For the ctrl-wheel events of a pinch, WebKit and Gecko also report 3 units per
///          pixel, while Blink reports 120 units per event.
pub fn wheel_tick_120ths_from_pixel_delta(pixel_delta: f64, precision: WheelDeltaPrecision) -> f64 {
    const TICK_120THS_PER_TICK: f64 = 120.0;
    const PIXELS_PER_NOTCH: f64 = 3.0 * 40.0;
    const PIXELS_PER_PRECISE_TICK: f64 = 40.0;
    if precision == WheelDeltaPrecision::Precise {
        return pixel_delta * (TICK_120THS_PER_TICK / PIXELS_PER_PRECISE_TICK);
    }
    pixel_delta * (TICK_120THS_PER_TICK / PIXELS_PER_NOTCH)
}
