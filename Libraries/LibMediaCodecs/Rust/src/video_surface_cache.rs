/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libmedia_rust::decoder_error::DecoderErrorOr;
use libmedia_rust::video_surface::VideoSurface;
use std::collections::HashMap;
use std::sync::Arc;

// Keeps the surface exported for each buffer of a pool that a decoder recycles, so that each buffer is exported once and
// its surface is handed out again whenever a frame is decoded into it. A key names a buffer, so the cache is cleared
// before any buffer it names can be freed and another take its key.
#[derive(Default)]
pub struct VideoSurfaceCache {
    surfaces: HashMap<u64, Arc<VideoSurface>>,
}

impl VideoSurfaceCache {
    pub fn surface_for(
        &mut self,
        key: u64,
        export_surface: impl FnOnce() -> DecoderErrorOr<Arc<VideoSurface>>,
    ) -> DecoderErrorOr<Arc<VideoSurface>> {
        if let Some(surface) = self.surfaces.get(&key) {
            return Ok(surface.clone());
        }
        let surface = export_surface()?;
        self.surfaces.insert(key, surface.clone());
        Ok(surface)
    }

    pub fn clear(&mut self) {
        self.surfaces.clear();
    }
}
