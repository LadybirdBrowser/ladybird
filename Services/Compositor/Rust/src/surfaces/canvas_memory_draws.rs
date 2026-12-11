/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Draws into the copy in memory of the pixels of a canvas that scripts read often.

use compositor_renderer::Coverage;
use libgfx_rust::{Color, IntRect};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryBlend {
    SourceOver,
    Copy,
}

pub enum MemorySource {
    /// One premultiplied color, as BGRA.
    Color([u8; 4]),
    /// Rows of premultiplied BGRA pixels, as many as the rect has, and the global alpha in 8 bits.
    Pixels { bytes: Vec<u8>, opacity: u8 },
    /// The coverage of a path in pixels of the canvas, in one premultiplied color, as BGRA.
    Coverage { coverage: Rc<Coverage>, color: [u8; 4] },
}

pub struct MemoryDraw {
    pub rect: IntRect,
    pub source: MemorySource,
    pub blend: MemoryBlend,
    /// The operator copy changes every pixel of the clip. This rect is empty for other draws.
    pub cleared: IntRect,
}

impl MemoryDraw {
    pub fn touched(&self) -> IntRect {
        if self.cleared.is_empty() {
            self.rect
        } else {
            self.cleared.united(self.rect)
        }
    }

    /// Draws into the pixels of a surface, whose rows are `stride` bytes apart. The rects must lie inside them.
    pub fn draw(&self, pixels: &mut [u8], stride: usize) {
        if !self.cleared.is_empty() {
            for_each_row(pixels, stride, self.cleared, |row, _| row.fill(0));
        }
        let width = self.rect.width.max(0) as usize;
        match (&self.source, self.blend) {
            (MemorySource::Color(color), MemoryBlend::Copy) => {
                for_each_row(pixels, stride, self.rect, |row, _| {
                    for pixel in row.as_chunks_mut::<4>().0 {
                        *pixel = *color;
                    }
                });
            }
            (MemorySource::Color(color), MemoryBlend::SourceOver) => {
                if color[3] == 0 && color.iter().all(|channel| *channel == 0) {
                    return;
                }
                let inverse = 255 - u32::from(color[3]);
                for_each_row(pixels, stride, self.rect, |row, _| {
                    for pixel in row.as_chunks_mut::<4>().0 {
                        *pixel = source_over(*color, *pixel, inverse);
                    }
                });
            }
            (MemorySource::Coverage { coverage, color }, _) => {
                let region = coverage.clip();
                let alphas = coverage.alphas();
                for quad in coverage.quads() {
                    let quad_rect = IntRect::new(
                        region.x + i32::from(quad.x),
                        region.y + i32::from(quad.y),
                        i32::from(quad.width),
                        i32::from(quad.height),
                    );
                    let visible = quad_rect.intersected(self.rect);
                    for_each_row(pixels, stride, visible, |row, y| {
                        let j = (visible.y - quad_rect.y) as usize + y;
                        for (index, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                            let i = (visible.x - quad_rect.x) as usize + index;
                            let coverage = quad
                                .alpha_column
                                .map_or(255, |column| u32::from(alphas[(column as usize + i) * 4 + j]));
                            if coverage == 0 {
                                continue;
                            }
                            let source = if coverage == 255 {
                                *color
                            } else {
                                color.map(|channel| div255(u32::from(channel) * coverage) as u8)
                            };
                            *pixel = source_over(source, *pixel, 255 - u32::from(source[3]));
                        }
                    });
                }
            }
            (MemorySource::Pixels { bytes, opacity }, blend) => {
                let opacity = u32::from(*opacity);
                for_each_row(pixels, stride, self.rect, |row, y| {
                    let source = &bytes[y * width * 4..(y + 1) * width * 4];
                    for (pixel, texel) in row.as_chunks_mut::<4>().0.iter_mut().zip(source.as_chunks::<4>().0) {
                        let texel = if opacity == 255 {
                            *texel
                        } else {
                            texel.map(|channel| div255(u32::from(channel) * opacity) as u8)
                        };
                        *pixel = match blend {
                            MemoryBlend::Copy => texel,
                            MemoryBlend::SourceOver => source_over(texel, *pixel, 255 - u32::from(texel[3])),
                        };
                    }
                });
            }
        }
    }
}

pub fn premultiplied_color(color: Color, global_alpha: f32) -> [u8; 4] {
    let alpha = f32::from(color.alpha()) / 255.0 * global_alpha.clamp(0.0, 1.0);
    let channel = |value: u8| ((f32::from(value) / 255.0 * alpha) * 255.0 + 0.5).floor() as u8;
    [
        channel(color.blue()),
        channel(color.green()),
        channel(color.red()),
        channel(255),
    ]
}

/// The color premultiplied as BGRA, as clearing the whole canvas writes it: (c * a + 127) / 255.
pub fn color_of_clear(color: Color) -> [u8; 4] {
    let alpha = u32::from(color.alpha());
    let channel = |value: u8| ((u32::from(value) * alpha + 127) / 255) as u8;
    [
        channel(color.blue()),
        channel(color.green()),
        channel(color.red()),
        color.alpha(),
    ]
}

/// x / 255, rounded to the nearest integer, for x up to 255 * 255.
fn div255(x: u32) -> u32 {
    ((x + 128) * 257) >> 16
}

fn source_over(source: [u8; 4], destination: [u8; 4], inverse_alpha: u32) -> [u8; 4] {
    std::array::from_fn(|channel| {
        (u32::from(source[channel]) + div255(u32::from(destination[channel]) * inverse_alpha)).min(255) as u8
    })
}

fn for_each_row(pixels: &mut [u8], stride: usize, rect: IntRect, mut visit: impl FnMut(&mut [u8], usize)) {
    if rect.is_empty() {
        return;
    }
    let (x, width) = (rect.x as usize * 4, rect.width as usize * 4);
    for y in 0..rect.height as usize {
        let start = (rect.y as usize + y) * stride + x;
        visit(&mut pixels[start..start + width], y);
    }
}
