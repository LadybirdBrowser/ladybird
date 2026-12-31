/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Images that the platform shows on behalf of a page, such as the icon of a notification or the artwork of a media
//! session.

use libgfx_rust::image_frame::ImageFrameHandle;
use libimagedecoderclient_rust::client::share_encoded_data;
use libweb_rust::image_decoder;

use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::html::create_image_bitmap::{ScalingMode, scale_image_frame};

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
