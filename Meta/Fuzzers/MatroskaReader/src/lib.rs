/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The crate is empty in its cargo test binary, which links none of the C++ that libmedia_rust calls into.

#![cfg(not(test))]
#![allow(clippy::missing_safety_doc)]

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

use libmedia_rust::containers::matroska::reader::Reader;
use libmedia_rust::incrementally_populated_stream::IncrementallyPopulatedStream;
use libmedia_rust::media_stream::MediaStream;

// Reads the Matroska document in `size` readable bytes at `data`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fuzz_matroska_reader(data: *const u8, size: usize) {
    // SAFETY: The caller passes `size` readable bytes.
    let bytes = unsafe { ak::slice_from_raw_parts(data, size) };
    let stream = IncrementallyPopulatedStream::create_empty();
    if !bytes.is_empty() {
        stream.add_chunk_at(0, bytes);
    }
    stream.close();

    let Ok(matroska_reader) = Reader::from_stream(&mut *stream.create_cursor()) else {
        return;
    };
    let _ = matroska_reader.duration();
    let _ = matroska_reader.track_count();
}
