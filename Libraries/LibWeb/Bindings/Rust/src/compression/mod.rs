/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Compression Standard, https://compression.spec.whatwg.org/

pub(crate) mod compression_stream;
pub(crate) mod decompression_stream;

use ak::Utf16String;
use libjs_rust::api::Value;

use crate::bindings::conversions::{BufferSource, BufferSourceRules, BufferSourceTypes, buffer_source_if};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};

/// The chunk as a BufferSource, or the TypeError that compressing or decompressing a chunk throws when it is not a
/// BufferSource type.
fn buffer_source_of_chunk(cx: &BrandedCallContext<'_>, chunk: Value) -> WebIdlResult<BufferSource> {
    let rules = BufferSourceRules {
        allow_shared: false,
        allow_resizable: false,
    };
    let types = BufferSourceTypes {
        array_buffer_type: Some(&rules),
        shared_array_buffer_type: None,
        array_buffer_view_type: Some(&rules),
    };
    let buffer_source = if chunk.is_object() {
        buffer_source_if(cx.vm(), chunk.as_object(), types)?
    } else {
        None
    };
    buffer_source.ok_or_else(|| Exception::TypeError(Utf16String::from_ascii(b"Chunk is not a BufferSource type")))
}
