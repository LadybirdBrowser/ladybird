/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Media Session, https://w3c.github.io/mediasession/

pub(crate) mod active_media_session;
pub(crate) mod chapter_information;
pub(crate) mod media_metadata;
#[allow(
    clippy::module_inception,
    reason = "the bindings name the module of an interface after the IDL file, MediaSession.idl"
)]
pub(crate) mod media_session;
