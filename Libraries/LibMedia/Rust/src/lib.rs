/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg_attr(not(test), deny(clippy::arithmetic_side_effects))]

pub mod audio_block;
pub mod audio_block_timing;
pub mod audio_block_timing_ring;
pub mod audio_decoder;
pub mod audio_decoder_registry;
pub mod codec_id;
pub mod codec_parameters;
pub mod codecs;
pub mod coded_frame;
pub mod color;
pub mod container_id;
pub mod containers;
#[cfg(target_os = "macos")]
pub mod core_foundation;
pub mod decoder_capabilities;
pub mod decoder_error;
pub mod decoder_selection;
pub mod demuxer;
pub mod demuxer_registry;
pub mod demuxer_scan_state;
pub mod demuxer_scan_thread;
pub mod frame_flags;
pub mod gfx;
pub mod incrementally_populated_stream;
pub mod insertion_ordered_map;
pub mod invalidate_held_data;
pub mod ipc_types;
pub mod limits;
pub mod media_clock;
pub mod media_pipeline_node;
pub mod media_source_extensions;
pub mod media_stream;
pub mod media_support;
pub mod media_time;
pub mod media_timeline;
pub mod monotonic_media_clock;
pub mod pipeline_status;
pub mod playback_debug_info;
pub mod playback_manager;
pub mod playback_mode;
pub mod playback_states;
pub mod processors;
pub mod producers;
pub mod readonly_bytes_cursor;
pub mod same_object;
pub mod seek_mode;
pub mod sinks;
pub mod subsampling;
pub mod synchronized_wake_handler;
#[cfg(all(any(test, feature = "test-support"), not(cpp_media_codecs)))]
mod test_stubs;
#[cfg(any(test, feature = "test-support"))]
#[allow(clippy::arithmetic_side_effects)]
pub mod test_support;
pub mod thread_safe_weakable;
pub mod time_ranges;
pub mod track;
pub mod track_type;
pub mod video_bitstream_metadata;
pub mod video_decoder;
pub mod video_decoder_registry;
pub mod video_frame;
pub mod video_frame_metadata;
pub mod video_frame_pool;
pub mod video_presentation;
pub mod video_sink_handle;
pub mod video_surface;
