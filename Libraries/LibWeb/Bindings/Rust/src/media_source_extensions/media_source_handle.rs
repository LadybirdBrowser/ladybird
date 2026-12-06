/*
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MediaSourceHandle, https://w3c.github.io/media-source/#dom-mediasourcehandle

use libjs_rust::api::Trace;

use crate::bindings::interface::Wrappable;

// https://w3c.github.io/media-source/#dom-mediasourcehandle
// NB: Nothing makes one yet.
#[derive(Trace)]
pub(crate) struct MediaSourceHandle;

impl Wrappable for MediaSourceHandle {}
