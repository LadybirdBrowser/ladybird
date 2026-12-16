/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub mod byte_stream_formats;
pub mod source_buffer_processor;

// Renderers refuse to create more, so MediaServer treats creating more as misbehavior.
pub const MAXIMUM_SOURCE_BUFFERS_PER_PLAYBACK_SESSION: usize = 64;
