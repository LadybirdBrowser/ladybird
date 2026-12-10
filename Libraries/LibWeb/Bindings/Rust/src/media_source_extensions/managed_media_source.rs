/*
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ManagedMediaSource, https://w3c.github.io/media-source/#managedmediasource-interface

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Gc, Realm, Trace};

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::media_source_extensions::media_source::{AnyMediaSource, MediaSource};

// https://w3c.github.io/media-source/#managedmediasource-interface
#[derive(Trace)]
pub(crate) struct ManagedMediaSource {
    media_source: MediaSource,
}

impl Wrappable for ManagedMediaSource {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        self.media_source.relevant_realm()
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.media_source.cpp_parent()
    }
}

impl GetTheParent for ManagedMediaSource {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

impl Inherits<MediaSource> for ManagedMediaSource {
    fn parent(&self) -> &MediaSource {
        &self.media_source
    }
}

impl ManagedMediaSource {
    // https://w3c.github.io/media-source/#dom-managedmediasource-constructor
    pub(crate) fn construct(cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Self>> {
        let media_source = allocate(cx.vm(), |_| Self {
            media_source: MediaSource::new(cx.vm(), cx.realm()),
        });
        media_source.media_source.event_target().set_owner(media_source);
        media_source
            .media_source
            .set_this(AnyMediaSource::ManagedMediaSource(media_source));
        Ok(media_source)
    }
}
