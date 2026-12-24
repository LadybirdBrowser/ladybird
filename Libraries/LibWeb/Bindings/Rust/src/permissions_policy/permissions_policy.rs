/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

/// Web::PermissionsPolicy::PolicyControlledFeature.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum PolicyControlledFeature {
    EncryptedMedia = 4,
    Gamepad = 7,
    Geolocation = 8,
    PublickeyCredentialsCreate = 11,
    PublickeyCredentialsGet = 12,
}
