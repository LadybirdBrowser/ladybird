/*
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ManagedSourceBuffer, https://w3c.github.io/media-source/#managedsourcebuffer-interface
//!
//! NB: addSourceBuffer() makes a SourceBuffer for a ManagedMediaSource too, so nothing makes one of these yet.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Gc, Realm, Trace};

use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{Inherits, Ref, Wrappable};
use crate::media_source_extensions::source_buffer::SourceBuffer;

// https://w3c.github.io/media-source/#managedsourcebuffer-interface
#[derive(Trace)]
pub(crate) struct ManagedSourceBuffer {
    source_buffer: SourceBuffer,
}

impl Wrappable for ManagedSourceBuffer {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        self.source_buffer.relevant_realm()
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.source_buffer.cpp_parent()
    }

    const FINALIZES: bool = true;

    fn finalize(source_buffer: Ref<Self>) {
        source_buffer.source_buffer.finalize_engine();
    }
}

impl GetTheParent for ManagedSourceBuffer {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

impl Inherits<SourceBuffer> for ManagedSourceBuffer {
    fn parent(&self) -> &SourceBuffer {
        &self.source_buffer
    }
}
