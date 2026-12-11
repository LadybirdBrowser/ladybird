/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::is_color_format;

pub(super) fn image_sampleable(texture: &wgpu::Texture) -> bool {
    is_color_format(texture.format())
        && texture.dimension() == wgpu::TextureDimension::D2
        && texture.size().depth_or_array_layers == 1
        && texture.sample_count() == 1
        && texture.usage().contains(wgpu::TextureUsages::TEXTURE_BINDING)
}
