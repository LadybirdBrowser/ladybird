/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub mod animated_transform_spaces;
pub mod builder;
pub mod canvas_2d;
pub mod canvas_2d_recorder;
pub mod canvas_2d_replay;
pub mod chunks;
pub mod commands;
pub mod depth_sorted_plan;
pub mod device_pixels;
pub mod effect_geometry;
pub mod ids;
pub mod image_draw_scales;
pub mod layers;
pub mod live_content_in_area;
pub mod nested_records;
pub mod placement;
pub mod plane_spaces;
pub mod raster_caches;
pub mod raster_inside_context;
pub mod reach;
pub mod record_fields;
pub mod replay;
pub mod storage;
pub mod summary;
pub mod tape;
#[cfg(test)]
pub(crate) mod test_fixtures;
pub mod tile_keys;
pub mod tiles;
pub mod validate;
pub mod window;
pub mod window_server_placement;

pub use zerocopy::{Immutable, IntoBytes};
