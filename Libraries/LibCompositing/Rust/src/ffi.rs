/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the compositor process shares with WebContent: the force-dark classification of images, smooth scroll
//! animations, and the scroll queries of recorded display lists.

use crate::force_dark::ImageVerdict;
use crate::scrolling::smooth_scroll_animation::SmoothScrollAnimation;
use crate::scrolling::{DisplayList, FirstWheelStepRouteForTesting, ScrollAnimationKind};
use ak::time::Duration;
use libgfx_rust::FloatPoint;
use libgfx_rust::image_frame::ImageFrameHandle;
use std::ffi::c_void;
use std::sync::Arc;

/// Whether force-dark inverts the image.
///
/// # Safety
/// `frame` must point to a live `Gfx::DecodedImageFrame`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_web_force_dark_should_filter_image(frame: *const c_void) -> bool {
    // SAFETY: Guaranteed by the caller.
    ImageVerdict::of(&unsafe { ImageFrameHandle::retain(frame) }).as_image
}

/// Whether force-dark inverts the image drawn as a fill.
///
/// # Safety
/// `frame` must point to a live `Gfx::DecodedImageFrame`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_web_force_dark_should_filter_fill_image(frame: *const c_void) -> bool {
    // SAFETY: Guaranteed by the caller.
    ImageVerdict::of(&unsafe { ImageFrameHandle::retain(frame) }).as_fill
}

#[unsafe(no_mangle)]
pub extern "C" fn ladybird_web_force_dark_canvas_is_already_dark(red: u8, green: u8, blue: u8) -> bool {
    crate::force_dark::canvas_is_already_dark(libgfx_rust::Color::from_rgb(red, green, blue))
}

#[unsafe(no_mangle)]
pub extern "C" fn smooth_scroll_animation_create(
    start_offset: FloatPoint,
    destination_offset: FloatPoint,
    pixels_per_css_pixel: f64,
    kind: ScrollAnimationKind,
) -> *mut SmoothScrollAnimation {
    Box::into_raw(Box::new(SmoothScrollAnimation::new(
        start_offset,
        destination_offset,
        pixels_per_css_pixel,
        kind,
    )))
}

/// # Safety
///
/// `animation` must be null or a handle from `smooth_scroll_animation_create` that nothing uses afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smooth_scroll_animation_destroy(animation: *mut SmoothScrollAnimation) {
    if animation.is_null() {
        return;
    }
    // SAFETY: The caller hands over the animation the create call returned.
    drop(unsafe { Box::from_raw(animation) });
}

#[unsafe(no_mangle)]
pub extern "C" fn smooth_scroll_animation_kind(animation: &SmoothScrollAnimation) -> ScrollAnimationKind {
    animation.kind()
}

#[unsafe(no_mangle)]
pub extern "C" fn smooth_scroll_animation_sample(
    animation: &SmoothScrollAnimation,
    elapsed_nanoseconds: i64,
    offset: &mut FloatPoint,
) -> bool {
    let sample = animation.sample(Duration::from_nanoseconds(elapsed_nanoseconds));
    *offset = sample.offset;
    sample.complete
}

#[unsafe(no_mangle)]
pub extern "C" fn smooth_scroll_animation_retarget(
    animation: &mut SmoothScrollAnimation,
    destination_offset: FloatPoint,
    elapsed_nanoseconds: i64,
) {
    animation.retarget(destination_offset, Duration::from_nanoseconds(elapsed_nanoseconds));
}

/// The scrolling state of `display_list`, a list this process recorded, and the tree it was recorded against, as JSON,
/// or of no list, which is the empty one.
pub fn recorded_display_list_async_scrolling_state_json(
    display_list: Option<(&DisplayList, &Arc<crate::visual_context::VisualContextTree>)>,
) -> String {
    let state = match display_list {
        None => crate::scrolling::AsyncScrollingState::default(),
        Some((display_list, visual_context_tree)) => {
            crate::scrolling::async_scrolling_state_from(display_list, visual_context_tree)
        }
    };
    crate::scrolling::async_scrolling_state_to_json(&state)
}

/// The scroll tree of `display_list`, the list the document last recorded, with the tree it was recorded against, as
/// the compositor builds it once the list reaches it.
fn recorded_scroll_tree_of(
    display_list: &DisplayList,
    visual_context_tree: &Arc<crate::visual_context::VisualContextTree>,
    mut snapshot: crate::scrolling::ScrollStateSnapshot,
    newest_wheel_event_listener_state_generation: u64,
) -> (
    crate::scrolling::AsyncScrollTree,
    Arc<crate::visual_context::VisualContextTree>,
    crate::scrolling::ScrollStateSnapshot,
    Option<crate::scrolling::InputRoutingDecision>,
) {
    let visual_context_tree = visual_context_tree.clone();
    snapshot.set_node_count(visual_context_tree.spatial_nodes.len());
    let async_scrolling_state = crate::scrolling::async_scrolling_state_from(display_list, &visual_context_tree);
    let routing_refusal = crate::scrolling::wheel_routing_refusal_for_with_generation(
        &async_scrolling_state,
        newest_wheel_event_listener_state_generation,
    );
    let mut scroll_tree = crate::scrolling::AsyncScrollTree::default();
    scroll_tree.set_state(async_scrolling_state);
    scroll_tree.rebuild_wheel_hit_test_targets(Some(display_list), Some(&visual_context_tree), &snapshot);
    (scroll_tree, visual_context_tree, snapshot, routing_refusal)
}

/// Where the first step of a wheel gesture at `position` by `delta_in_css_pixels` goes through `display_list`, a list this
/// process recorded, and the tree it was recorded against, with the document scrolled as `snapshot` says.
pub fn recorded_display_list_route_first_wheel_step(
    display_list: &DisplayList,
    visual_context_tree: &Arc<crate::visual_context::VisualContextTree>,
    snapshot: crate::scrolling::ScrollStateSnapshot,
    newest_wheel_event_listener_state_generation: u64,
    position: FloatPoint,
    delta_in_css_pixels: FloatPoint,
) -> FirstWheelStepRouteForTesting {
    let (scroll_tree, visual_context_tree, snapshot, routing_refusal) = recorded_scroll_tree_of(
        display_list,
        visual_context_tree,
        snapshot,
        newest_wheel_event_listener_state_generation,
    );
    let delta = delta_in_css_pixels.scaled(scroll_tree.device_pixels_per_css_pixel() as f32);
    let route = scroll_tree.route_first_wheel_step(
        routing_refusal,
        &visual_context_tree,
        &snapshot,
        position,
        delta,
        crate::scrolling::NestedContextRegions::LeaveToMainThread,
    );
    FirstWheelStepRouteForTesting {
        route,
        document_id: scroll_tree.document_id(),
    }
}

/// Whether a box of `display_list`, a list this process recorded, blocks a wheel event at `position`, with the document
/// scrolled as `snapshot` says.
pub fn recorded_display_list_blocks_wheel_event_at(
    display_list: &DisplayList,
    visual_context_tree: &Arc<crate::visual_context::VisualContextTree>,
    snapshot: crate::scrolling::ScrollStateSnapshot,
    position: FloatPoint,
) -> bool {
    let (scroll_tree, visual_context_tree, snapshot, _) =
        recorded_scroll_tree_of(display_list, visual_context_tree, snapshot, 0);
    scroll_tree.blocks_wheel_event_at_position(&visual_context_tree, &snapshot, position)
}
