/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::renderer::LiveTexture;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};

/// What the clones of a texture share beyond the texture itself.
#[derive(Debug)]
pub(crate) struct TextureState {
    /// Grows each time the texels change.
    version: AtomicU64,
    /// The bind group that fills and quads use to read a page of an atlas.
    pub(crate) texel_bind_group: OnceLock<wgpu::BindGroup>,
    live: Arc<LiveTexture>,
}

impl TextureState {
    pub(crate) fn allocation_info(&self) -> Option<(u64, &'static str)> {
        self.live.allocation
    }

    pub(crate) fn allocation(&self) -> Weak<LiveTexture> {
        Arc::downgrade(&self.live)
    }

    pub(crate) fn new(live: Arc<LiveTexture>) -> Self {
        Self {
            version: AtomicU64::new(0),
            texel_bind_group: OnceLock::new(),
            live,
        }
    }

    pub(crate) fn texels_change(&self) {
        self.version.fetch_add(1, Ordering::Relaxed);
    }
}

pub(crate) fn texture_bytes(texture: &wgpu::Texture) -> u64 {
    let texel = u64::from(texture.format().block_copy_size(None).unwrap_or(4));
    (0..texture.mip_level_count())
        .map(|level| {
            let width = u64::from((texture.width() >> level).max(1));
            let height = u64::from((texture.height() >> level).max(1));
            width * height * texel
        })
        .sum()
}
