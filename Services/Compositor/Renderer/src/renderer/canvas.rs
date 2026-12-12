/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Batches, RareInstance, RareSource};
use crate::blend::{Output, Program};
use crate::draw::{AlphaType, BlendMode, Filter, Pattern};
use crate::geometry::{Edges, invert_affine};
use crate::instance::{self, Fitted, Instance, LocalOrigin};

/// The flags of a pattern in the data texture. pattern.wgsl has the same values.
const PATTERN_BILINEAR: u32 = 1;
const PATTERN_REPEAT_X: u32 = 2;
const PATTERN_REPEAT_Y: u32 = 4;
const PATTERN_ALPHA_SHIFT: u32 = 3;

impl<'a> Batches<'a> {
    /// The data of a pattern is added once for each list and origin. The paint gives its first texel plus 1. Returns None if nothing is drawn.
    #[inline(never)]
    pub(super) fn pattern_paint(
        &mut self,
        pattern: &'a Pattern<'a>,
        opacity: f32,
        origin: LocalOrigin,
    ) -> Option<([f32; 4], u32)> {
        let source = self.plain_source(pattern.texture)?;
        let key = (std::ptr::from_ref(pattern).addr(), origin.key());
        let header = match self.gradient_headers.get(&key) {
            Some(header) => *header,
            None => {
                let [row_x, row_y] = to_texels(pattern, origin)?;
                let alpha = match source.alpha {
                    AlphaType::Premultiplied => 0,
                    AlphaType::Unpremultiplied => 1,
                    AlphaType::Opaque => 2,
                };
                let flags = if pattern.filter == Filter::Nearest {
                    0
                } else {
                    PATTERN_BILINEAR
                } | if pattern.repeat_x { PATTERN_REPEAT_X } else { 0 }
                    | if pattern.repeat_y { PATTERN_REPEAT_Y } else { 0 }
                    | alpha << PATTERN_ALPHA_SHIFT;
                let texels = [
                    [row_x[0], row_x[1], row_x[2], flags as f32],
                    [row_y[0], row_y[1], row_y[2], pattern.texture.tiled_length() as f32],
                ];
                let header = self.push_texels(&texels)?;
                self.gradient_headers.insert(key, header);
                header
            }
        };
        self.pattern = Some(pattern.texture);
        Some((
            [super::clamped_opacity(opacity); 4],
            (header + 1) | instance::PATTERN_PAINT,
        ))
    }

    pub(super) fn push_pattern_fill(
        &mut self,
        fitted: &Fitted<Instance>,
        blend_mode: BlendMode,
        bounds: impl FnOnce() -> Option<Edges>,
    ) {
        let Some(texture) = self.pattern else {
            return;
        };
        let route = if blend_mode == BlendMode::SourceOver {
            Some((Output::SourceOver, None))
        } else {
            self.rare_output(blend_mode, bounds)
        };
        if let Some((output, header)) = route {
            let instance = RareInstance::Shape(&fitted.instance);
            let source = RareSource::Pattern(texture);
            self.push_rare(
                Program::PatternFill,
                output,
                source,
                header,
                instance,
                fitted.needs_scissor,
            );
        }
    }
}

/// The two rows of the map from the space where a draw fills, moved to `origin`, to the texels of its pattern: the
/// inverse of the transform of the pattern. None if the transform cannot be inverted.
fn to_texels(pattern: &Pattern<'_>, origin: LocalOrigin) -> Option<[[f32; 3]; 2]> {
    invert_affine(&pattern.transform).map(|rows| origin.rows(rows).map(|row| row.map(|value| value as f32)))
}
