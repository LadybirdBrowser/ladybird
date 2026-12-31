/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

/// Web::PermissionsPolicy::PolicyControlledFeature.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum PolicyControlledFeature {
    Autoplay = 0,
    Camera = 1,
    CrossOriginIsolated = 2,
    DisplayCapture = 3,
    EncryptedMedia = 4,
    Fullscreen = 6,
    Gamepad = 7,
    Geolocation = 8,
    Microphone = 9,
    PictureInPicture = 10,
    PublickeyCredentialsCreate = 11,
    PublickeyCredentialsGet = 12,
}
