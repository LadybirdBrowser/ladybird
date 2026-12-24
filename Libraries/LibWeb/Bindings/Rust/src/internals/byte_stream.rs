/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The readable byte streams that tests make of bytes.

use core::cell::Cell;

use libjs_rust::api::{EmbedderClass, EmbedderValue, Gc, Realm, Trace, Vm};

use crate::bindings::MustNotThrow;
use crate::bindings::conversions::BufferSource;
use crate::bindings::interface::{Ref, allocate};
use crate::bindings::world::with_call_context;
use crate::streams::algorithms::{CancelAlgorithm, PullAlgorithm};
use crate::streams::readable_stream::ReadableStream;

/// What a stream of bytes has not pulled yet.
#[derive(Trace)]
pub(crate) struct UnpulledBytes {
    stream: Ref<ReadableStream>,
    #[gc(untraced)]
    bytes: Box<[u8]>,
    #[gc(untraced)]
    pulled_length: Cell<usize>,
    /// The most bytes that one pull takes.
    pull_size: usize,
}

static UNPULLED_BYTES_CLASS: EmbedderClass<UnpulledBytes> = EmbedderClass::new("UnpulledBytes");

impl EmbedderValue for UnpulledBytes {
    const CLASS: &'static EmbedderClass<Self> = &UNPULLED_BYTES_CLASS;
}

impl UnpulledBytes {
    /// Pulls the next bytes into the stream, and closes it after the last ones.
    pub(crate) fn pull(&self, vm: &Vm) {
        let unpulled = &self.bytes[self.pulled_length.get()..];
        let requested_length = ReadableStream::current_byob_request_view(self.stream, vm)
            .map_or(usize::MAX, |view| BufferSource::from(view).extent().byte_length);
        let length = unpulled.len().min(self.pull_size).min(requested_length);
        if length > 0 {
            ReadableStream::pull_from_bytes(self.stream, vm, &unpulled[..length]).must();
            self.pulled_length.set(self.pulled_length.get() + length);
        }
        if length == unpulled.len() {
            ReadableStream::close(self.stream, vm);
        }
    }
}

/// A new stream in the realm that pulls the bytes, at most as many at a time as the pull size.
pub(super) fn stream_of_bytes(vm: &Vm, realm: Gc<Realm>, bytes: &[u8], pull_size: u32) -> Ref<ReadableStream> {
    let stream = allocate(vm, |_| ReadableStream::new(realm));
    let unpulled = UNPULLED_BYTES_CLASS.allocate(vm, |_| UnpulledBytes {
        stream,
        bytes: bytes.into(),
        pulled_length: Cell::new(0),
        pull_size: pull_size as usize,
    });
    with_call_context(vm, realm, |cx| {
        ReadableStream::set_up_with_byte_reading_support(
            stream,
            cx,
            PullAlgorithm::UnpulledBytes(unpulled),
            CancelAlgorithm::ReturnsResolvedUndefined,
            0.0,
        );
    });
    stream
}
