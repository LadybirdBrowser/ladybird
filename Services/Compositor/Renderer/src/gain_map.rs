/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::{BlendMode, Color, Texture};
use std::sync::Arc;

pub(crate) const GAIN_DATA_TEXELS: usize = 9;

#[derive(Debug)]
pub struct ImageGainMap {
    pub texture: Texture,
    pub log_min: [f32; 3],
    pub log_max: [f32; 3],
    pub inverse_gamma: [f32; 3],
    pub base_offset: [f32; 3],
    pub alternate_offset: [f32; 3],
    pub weight: f32,
    pub in_base_color_space: bool,
    pub isolated_backdrop: Option<(Color, BlendMode)>,
}

#[derive(Debug)]
pub(crate) struct SampledGainMap {
    pub(crate) map: Arc<ImageGainMap>,
    pub(crate) uv_scale: [f32; 2],
    pub(crate) uv_origin: [f32; 2],
    pub(crate) uv_crop: [f32; 4],
}

impl SampledGainMap {
    pub(crate) fn texels(&self, conversion: Option<u32>) -> [[f32; 4]; GAIN_DATA_TEXELS] {
        let map = &self.map;
        let rgb = |[r, g, b]: [f32; 3]| [r, g, b, 0.0];
        let blend = map.isolated_backdrop.map_or(0.0, |(_, mode)| (mode as u32 + 1) as f32);
        [
            [
                conversion.map_or(0.0, |index| (index + 1) as f32),
                map.weight,
                f32::from(u8::from(map.in_base_color_space)),
                blend,
            ],
            rgb(map.log_min),
            rgb(map.log_max),
            rgb(map.inverse_gamma),
            rgb(map.base_offset),
            rgb(map.alternate_offset),
            [self.uv_scale[0], self.uv_scale[1], self.uv_origin[0], self.uv_origin[1]],
            self.uv_crop,
            map.isolated_backdrop
                .map_or([0.0; 4], |(color, _)| color.premultiplied()),
        ]
    }
}
