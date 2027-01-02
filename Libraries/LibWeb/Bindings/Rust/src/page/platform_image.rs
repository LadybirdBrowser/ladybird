/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Images that the platform shows on behalf of a page, such as the icon of a notification or the artwork of a media
//! session.

use libcompositing_rust::ipc_types::{Gfx_ShareableBitmap, SharedBitmap};
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libgfx_rust::image_frame::ImageFrameHandle;
use libimagedecoderclient_rust::client::share_encoded_data;
use libweb_rust::image_decoder;

use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::html::create_image_bitmap::{ScalingMode, scale_image_frame};
use crate::html::image_bitmap::tightly_packed_frame_bytes;

/// Decodes the image, and calls back on a later turn with its first frame, or with none if it cannot be decoded.
pub(crate) fn decode_first_frame(encoded_data: &[u8], on_decoded: impl FnOnce(Option<ImageFrameHandle>) + 'static) {
    image_decoder::decode_image(share_encoded_data(encoded_data), None, None, true, |image| {
        on_decoded(
            image
                .ok()
                .and_then(|image| ImageFrameHandle::receive(image.first_frame?)),
        );
    });
}

/// A copy of the pixels of the frame, as a message carries a bitmap, or None where there is no memory to share. Its color
/// space and gain map are left out.
pub(crate) fn shareable_copy(frame: &ImageFrameHandle) -> Gfx_ShareableBitmap {
    let pixels = AnonymousBuffer::create_with_bytes(&tightly_packed_frame_bytes(frame)).ok()?;
    Some(SharedBitmap {
        pixels: pixels.shared_memory?.1.into(),
        size: frame.size(),
        format: frame.bitmap_format_value().cast_unsigned(),
        alpha_type: frame.alpha_type_value().cast_unsigned(),
    })
}

/// The frame, scaled down where its longest side is longer than `maximum_side`, by the Compositor of the page of the
/// settings object. None if it cannot be scaled, such as without a Compositor.
pub(crate) fn scale_down_to_fit(
    settings: &CppEnvironmentSettingsObject,
    frame: &ImageFrameHandle,
    maximum_side: i32,
) -> Option<ImageFrameHandle> {
    let longest_side = frame.width().max(frame.height());
    if longest_side <= maximum_side {
        return Some(frame.clone());
    }
    let scale = f64::from(maximum_side) / f64::from(longest_side);
    let scaled = |side: i32| ((f64::from(side) * scale).round() as i32).max(1);
    let (width, height) = (scaled(frame.width()), scaled(frame.height()));
    scale_image_frame(settings, frame, width, height, ScalingMode::BilinearMipmap, false)
}
