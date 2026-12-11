/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Renderer, Texture, is_color_format};
use crate::draw::{
    BackdropFilter, BackdropTexture, BlendMode, Color, Draw, Filter, FilteredTexture, Paint, Pattern, Rect,
    RoundedRectRing, SourceConstraint, Transform,
};
use crate::filter::{FilterGraph, FilterNode};

pub(super) fn image_sampleable(texture: &wgpu::Texture) -> bool {
    is_color_format(texture.format())
        && texture.dimension() == wgpu::TextureDimension::D2
        && texture.size().depth_or_array_layers == 1
        && texture.sample_count() == 1
        && texture.usage().contains(wgpu::TextureUsages::TEXTURE_BINDING)
}

fn requires_plain_copy(texture: &Texture, target: &Texture) -> bool {
    texture.ptr_eq(target) || texture.is_converted()
}

fn graph_needs_preparation(graph: &FilterGraph<'_>, target: &Texture) -> bool {
    graph.nodes.iter().any(|node| {
        matches!(node, FilterNode::Image { texture, .. } if texture.ptr_eq(target) || !image_sampleable(texture.wgpu_texture()))
    })
}

pub(super) fn needs_preparation(draw: Draw<'_>, target: &Texture) -> bool {
    let plain = |texture| requires_plain_copy(texture, target);
    let paint = |paint| matches!(paint, Paint::Pattern(pattern) if plain(pattern.texture));
    match draw {
        Draw::DrawTexture { texture, .. } => plain(texture),
        Draw::DrawImage { texture, .. } | Draw::DrawImageRepeated { texture, .. } => texture.ptr_eq(target),
        Draw::DrawMaskedTexture { texture, mask, .. } => plain(texture) || plain(mask),
        Draw::FillRect { paint: source, .. }
        | Draw::FillRoundedRect { paint: source, .. }
        | Draw::FillCoverage { paint: source, .. } => paint(source),
        Draw::FillRoundedRectRing(ring) => paint(ring.paint),
        Draw::DrawFiltered(draw) => plain(draw.texture) || graph_needs_preparation(draw.graph, target),
        Draw::BackdropFilter(draw) => {
            draw.source.is_some_and(|source| plain(source.texture)) || graph_needs_preparation(draw.graph, target)
        }
        _ => false,
    }
}

impl Renderer {
    fn sampling_source(&mut self, source: &Texture, target: &Texture, plain: bool) -> Option<Texture> {
        if !image_sampleable(source.wgpu_texture()) {
            self.last_stats.render_sources_unavailable += 1;
            return None;
        }
        let source = if source.ptr_eq(target) {
            let Some(copy) = self.snapshot_render_target(source) else {
                self.last_stats.render_regions_omitted_under_pressure += 1;
                return None;
            };
            copy
        } else {
            source.clone()
        };
        if !plain || !source.is_converted() {
            return Some(source);
        }
        let Some(copy) =
            self.allocate_sampling_texture(source.width(), source.height(), target.wgpu_texture().format())
        else {
            self.last_stats.render_regions_omitted_under_pressure += 1;
            return None;
        };
        let whole = Rect::new(0.0, 0.0, source.width() as f32, source.height() as f32);
        let physical = source.clone().with_tiled_length(0);
        let mut stats = self.last_stats;
        self.render(
            &copy,
            &[Draw::DrawImage {
                texture: &physical,
                source: whole,
                destination: whole,
                transform: Transform::IDENTITY,
                filter: Filter::Nearest,
                constraint: SourceConstraint::Strict,
                antialias: false,
                clip: None,
                opacity: 1.0,
                blend_mode: BlendMode::Source,
            }],
        );
        let converted = self.last_stats.render_regions_omitted_under_pressure == 0
            && self.last_stats.render_sources_unavailable == 0;
        stats.add_segment(self.last_stats);
        self.last_stats = stats;
        converted.then(|| copy.with_sampling_layout_of(&source))
    }

    fn with_sampling_graph(
        &mut self,
        graph: &FilterGraph<'_>,
        target: &Texture,
        render: impl FnOnce(&mut Self, &FilterGraph<'_>),
    ) {
        if !graph_needs_preparation(graph, target) {
            render(self, graph);
            return;
        }
        let sources: Vec<_> = graph
            .nodes
            .iter()
            .map(|node| match node {
                FilterNode::Image { texture, .. } => self.sampling_source(texture, target, false),
                _ => None,
            })
            .collect();
        let nodes = graph
            .nodes
            .iter()
            .zip(&sources)
            .map(|(node, texture)| match *node {
                FilterNode::Image {
                    source,
                    destination,
                    filter,
                    ..
                } => texture.as_ref().map_or(
                    FilterNode::Flood {
                        color: Color::default(),
                    },
                    |texture| FilterNode::Image {
                        texture,
                        source,
                        destination,
                        filter,
                    },
                ),
                node => node,
            })
            .collect();
        render(self, &FilterGraph { nodes });
    }

    pub(super) fn with_prepared_sources(
        &mut self,
        draw: Draw<'_>,
        target: &Texture,
        render: impl FnOnce(&mut Self, Draw<'_>),
    ) {
        let plain_image = matches!(draw, Draw::DrawTexture { .. });
        let mut draw = draw;
        let first;
        let second;
        let pattern;
        let ring;
        match &mut draw {
            Draw::DrawTexture { texture, .. }
            | Draw::DrawImage { texture, .. }
            | Draw::DrawImageRepeated { texture, .. } => {
                let Some(source) = self.sampling_source(texture, target, plain_image) else {
                    return;
                };
                first = source;
                *texture = &first;
            }
            Draw::DrawMaskedTexture { texture, mask, .. } => {
                let Some(source) = self.sampling_source(texture, target, true) else {
                    return;
                };
                let Some(coverage) = self.sampling_source(mask, target, true) else {
                    return;
                };
                (first, second) = (source, coverage);
                *texture = &first;
                *mask = &second;
            }
            Draw::FillRect { paint, .. } | Draw::FillRoundedRect { paint, .. } | Draw::FillCoverage { paint, .. } => {
                if let Paint::Pattern(previous) = *paint {
                    let Some(source) = self.sampling_source(previous.texture, target, true) else {
                        return;
                    };
                    first = source;
                    pattern = Pattern {
                        texture: &first,
                        ..*previous
                    };
                    *paint = Paint::Pattern(&pattern);
                }
            }
            Draw::FillRoundedRectRing(previous) => {
                if let Paint::Pattern(previous_pattern) = previous.paint {
                    let Some(source) = self.sampling_source(previous_pattern.texture, target, true) else {
                        return;
                    };
                    first = source;
                    pattern = Pattern {
                        texture: &first,
                        ..*previous_pattern
                    };
                    ring = RoundedRectRing {
                        paint: Paint::Pattern(&pattern),
                        ..**previous
                    };
                    *previous = &ring;
                }
            }
            Draw::DrawFiltered(draw) => {
                if let Some(texture) = self.sampling_source(draw.texture, target, true) {
                    self.with_sampling_graph(draw.graph, target, |renderer, graph| {
                        render(
                            renderer,
                            Draw::DrawFiltered(&FilteredTexture {
                                texture: &texture,
                                graph,
                                ..**draw
                            }),
                        );
                    });
                }
                return;
            }
            Draw::BackdropFilter(draw) => {
                let texture;
                let source = if let Some(source) = draw.source {
                    let Some(ready) = self.sampling_source(source.texture, target, true) else {
                        return;
                    };
                    texture = ready;
                    Some(BackdropTexture {
                        texture: &texture,
                        ..source
                    })
                } else {
                    None
                };
                self.with_sampling_graph(draw.graph, target, |renderer, graph| {
                    render(
                        renderer,
                        Draw::BackdropFilter(&BackdropFilter {
                            source,
                            graph,
                            ..**draw
                        }),
                    );
                });
                return;
            }
            _ => {}
        }
        render(self, draw);
    }
}
