/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What tests ask of the compositor.

use super::connection::CompositorConnection;
use super::ffi::{ReceiveBytes, hand_over};
use super::registered_resources::register_encoded_image;
use crate::painting::drawn_image::{EncodedImage, EncodedImageHandle};
use ak::Span;
use libcompositing_rust::display_list::commands::{CompositorContextId, ImageFrameResourceId};
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::*;
use libgfx_rust::{Color, FloatPoint, FloatRect, IntPoint, IntSize};
use libipc_rust::wire::Decoder;
use std::ffi::c_void;

/// How far the compositor has come in an animated image.
#[repr(C)]
#[derive(Default)]
pub struct AnimatedImageState {
    pub image_id: u64,
    pub is_animating: bool,
    pub frame_index: u32,
    pub shown_frame_index: u32,
    pub loops_completed: u32,
    pub is_open_in_decoder: bool,
    pub shown_frame_size: IntSize,
}

/// # Safety
///
/// `image` must be the encoded image of a live image.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_connection_animated_image_state_for_testing(
    connection: &CompositorConnection,
    image: *const c_void,
    state: &mut AnimatedImageState,
) {
    // SAFETY: Guaranteed by the caller.
    let image = unsafe { EncodedImageHandle::retain(image.cast::<EncodedImage>()) };
    // NB: Only an image that a display list drew is registered already.
    if !connection
        .poster()
        .is_some_and(|poster| register_encoded_image(&poster, &image))
    {
        return;
    }
    let image_id = image.resource_id();
    if let Some(response) = connection.request(AnimatedImageStateForTesting { image_id }) {
        *state = AnimatedImageState {
            image_id: image_id.0,
            is_animating: response.is_animating,
            frame_index: response.frame_index,
            shown_frame_index: response.shown_frame_index,
            loops_completed: response.loops_completed,
            is_open_in_decoder: response.is_open_in_decoder,
            shown_frame_size: response.shown_frame_size,
        };
    }
}

/// Empty for an image that has no pixels in the compositor.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_still_image_pixels_for_testing(
    connection: &CompositorConnection,
    image_id: u64,
    size: &mut IntSize,
) {
    let response = connection.request(StillImagePixelsForTesting {
        image_id: ImageFrameResourceId(image_id),
    });
    *size = response.map(|response| response.size).unwrap_or_default();
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_still_images_await_pixels_for_testing(
    connection: &CompositorConnection,
) -> bool {
    let response = connection.request(StillImagesAwaitPixelsForTesting);
    response.is_some_and(|response| response.await_pixels)
}

/// Answers how many images lost their pixels.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_discard_pixels_of_still_images_for_testing(
    connection: &CompositorConnection,
    includes_needed_pixels: bool,
) -> u64 {
    let response = connection.request(DiscardPixelsOfStillImagesForTesting { includes_needed_pixels });
    response.map_or(0, |response| response.image_count)
}

/// The compositor waits as long as it does outside of tests without a delay.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_set_delay_before_decoding_still_images_smaller_for_testing(
    connection: &CompositorConnection,
    delay_in_milliseconds: Option<&u32>,
) {
    connection.post(SetDelayBeforeDecodingStillImagesSmallerForTesting {
        delay_in_milliseconds: delay_in_milliseconds.copied(),
    });
}

/// The rect of the drag image, which is only written if there is one, and the color of a pixel of its snapshot.
#[repr(C)]
#[derive(Default)]
pub struct DragImageState {
    pub is_shown: bool,
    pub rect: FloatRect,
    pub has_pixel_color: bool,
    pub pixel_color: Color,
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_drag_image_for_testing(
    connection: &CompositorConnection,
    context_id: u64,
    pixel: IntPoint,
    state: &mut DragImageState,
) {
    let context_id = CompositorContextId(context_id);
    if let Some(response) = connection.request(DragImageForTesting { context_id, pixel }) {
        *state = DragImageState {
            is_shown: response.rect.is_some(),
            rect: response.rect.unwrap_or_default(),
            has_pixel_color: response.pixel_color.is_some(),
            pixel_color: response.pixel_color.unwrap_or_default(),
        };
    }
}

/// Hands the receiver the scroll state as JSON.
///
/// # Safety
///
/// `stretched_scroller` must be an encoded `Web::AsyncScrollNodeStableID`, and `receive` must take `receiver`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_connection_scroll_state_for_testing(
    connection: &CompositorConnection,
    context_id: u64,
    stretched_scroller: Span<'_, u8>,
    receiver: *mut c_void,
    receive: ReceiveBytes,
) {
    let mut decoder = Decoder::new(stretched_scroller.as_slice(), std::iter::empty());
    let response = connection.request(ScrollStateForTesting {
        context_id: CompositorContextId(context_id),
        stretched_scroller: decoder.decode().expect("C++ encodes the scroller"),
    });
    if let Some(response) = response {
        // SAFETY: Guaranteed by the caller.
        unsafe { receive(receiver, Span::new(response.scroll_state.as_bytes())) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_crash_for_testing(
    connection: &CompositorConnection,
    context_id: u64,
    while_painting: bool,
) {
    connection.post(CrashForTesting {
        while_painting_context: while_painting.then_some(CompositorContextId(context_id)),
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_synchronize_for_testing(connection: &CompositorConnection) {
    connection.request(SynchronizeForTesting);
}

/// Hands the receiver the decision, the scroller, and the document whose scrolling state decided the route, encoded one
/// after another as optional values.
///
/// # Safety
///
/// `receive` must take `receiver`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_connection_route_first_wheel_step_for_testing(
    connection: &CompositorConnection,
    context_id: u64,
    position: FloatPoint,
    delta_in_css_pixels: FloatPoint,
    receiver: *mut c_void,
    receive: ReceiveBytes,
) {
    let response = connection.request(RouteFirstWheelStepForTesting {
        context_id: CompositorContextId(context_id),
        position,
        delta_in_css_pixels,
    });
    if let Some(response) = response {
        // SAFETY: Guaranteed by the caller.
        unsafe { hand_over(response, receiver, receive) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_begin_input_trace_for_testing(
    connection: &CompositorConnection,
    context_id: u64,
) {
    connection.request(BeginInputTraceForTesting {
        context_id: CompositorContextId(context_id),
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_connection_clear_per_test_input_state_for_testing(
    connection: &CompositorConnection,
    context_id: u64,
) {
    connection.request(ClearPerTestInputStateForTesting {
        context_id: CompositorContextId(context_id),
    });
}

/// Hands the receiver an encoded `Vector<Web::InputTraceRecord>`.
///
/// # Safety
///
/// `receive` must take `receiver`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_connection_take_input_trace_for_testing(
    connection: &CompositorConnection,
    context_id: u64,
    receiver: *mut c_void,
    receive: ReceiveBytes,
) {
    let context_id = CompositorContextId(context_id);
    if let Some(response) = connection.request(TakeInputTraceForTesting { context_id }) {
        // SAFETY: Guaranteed by the caller.
        unsafe { hand_over(response.records, receiver, receive) };
    }
}
