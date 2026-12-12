/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Filter parameters are in target pixels. Turbulence samples through the inverse map into filter space.

use crate::surfaces::image_draws;
use crate::surfaces::image_textures::SampledImage;
use compositor_renderer::{
    AffineTransform, Color as GpuColor, ColorChannel, CropEdge, CssColorFunction, Filter as ImageFilter, FilterGraph,
    FilterInput, FilterNode, Rect, Texture, css_color_matrix,
};
use libgfx_rust::filter::{ChannelSelector, Filter, TurbulenceType};
use libgfx_rust::{ColorFilterType, FloatRect, InterpolationColorSpace};

/// Unequal scales can only be combined with axis-aligned flips or quarter turns.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FilterSpace {
    pub scale_x: f32,
    pub scale_y: f32,
    /// Where the axes go after the scales, as x' = a x + c y and y' = b x + d y in the order [a, b, c, d]: unit vectors
    /// at a right angle, which are [1, 0, 0, 1] where the space does not turn or flip.
    pub axes: [f32; 4],
    pub translate_x: f32,
    pub translate_y: f32,
}

impl FilterSpace {
    pub const PIXELS: Self = Self {
        scale_x: 1.0,
        scale_y: 1.0,
        axes: [1.0, 0.0, 0.0, 1.0],
        translate_x: 0.0,
        translate_y: 0.0,
    };

    fn turns(&self) -> bool {
        self.axes != [1.0, 0.0, 0.0, 1.0]
    }

    fn keeps_axes(&self) -> bool {
        self.axes[0] == 0.0 || self.axes[1] == 0.0
    }

    /// The map from the space of the filter to pixels of the target, as x' = a x + c y + e and y' = b x + d y + f.
    fn map(&self) -> AffineTransform {
        let [a, b, c, d] = self.axes;
        AffineTransform {
            a: a * self.scale_x,
            b: b * self.scale_x,
            c: c * self.scale_y,
            d: d * self.scale_y,
            e: self.translate_x,
            f: self.translate_y,
        }
    }

    fn map_from_pixels(&self) -> AffineTransform {
        if !self.turns() {
            return AffineTransform {
                a: 1.0 / self.scale_x,
                b: 0.0,
                c: 0.0,
                d: 1.0 / self.scale_y,
                e: -self.translate_x / self.scale_x,
                f: -self.translate_y / self.scale_y,
            };
        }
        let AffineTransform { a, b, c, d, e, f } = self.map();
        let determinant = a * d - b * c;
        AffineTransform {
            a: d / determinant,
            b: -b / determinant,
            c: -c / determinant,
            d: a / determinant,
            e: (c * f - d * e) / determinant,
            f: (b * e - a * f) / determinant,
        }
    }

    fn map_offset(&self, dx: f32, dy: f32) -> (f32, f32) {
        if !self.turns() {
            return (dx * self.scale_x, dy * self.scale_y);
        }
        let AffineTransform { a, b, c, d, .. } = self.map();
        (a * dx + c * dy, b * dx + d * dy)
    }

    /// Maps lengths along the axes of the space of the filter, as of a blur or a morphology, to lengths along the axes
    /// of the target. None where the axes leave those of the target, and the lengths differ.
    fn map_lengths(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        if !self.turns() || (self.keeps_axes() && self.axes[0] != 0.0) {
            return Some((x * self.scale_x, y * self.scale_y));
        }
        if self.keeps_axes() {
            return Some((y * self.scale_y, x * self.scale_x));
        }
        (x == y).then_some((x * self.scale_x, y * self.scale_y))
    }

    /// Maps a rect to the rect that it covers in pixels of the target, edge by edge. None where the axes leave those of
    /// the target.
    fn map_rect_in_turns(&self, rect: FloatRect) -> Option<Rect> {
        if !self.turns() {
            return Some(self.map_rect(rect));
        }
        if !self.keeps_axes() {
            return None;
        }
        let map = self.map();
        let corners = [
            (rect.x, rect.y),
            (rect.x + rect.width, rect.y),
            (rect.x, rect.y + rect.height),
            (rect.x + rect.width, rect.y + rect.height),
        ]
        .map(|(x, y)| (map.a * x + map.c * y + map.e, map.b * x + map.d * y + map.f));
        let left = corners.iter().map(|corner| corner.0).fold(f32::INFINITY, f32::min);
        let top = corners.iter().map(|corner| corner.1).fold(f32::INFINITY, f32::min);
        let right = corners.iter().map(|corner| corner.0).fold(f32::NEG_INFINITY, f32::max);
        let bottom = corners.iter().map(|corner| corner.1).fold(f32::NEG_INFINITY, f32::max);
        Some(Rect::new(left, top, right - left, bottom - top))
    }

    pub fn map_rect(&self, rect: FloatRect) -> Rect {
        let left = rect.x * self.scale_x + self.translate_x;
        let top = rect.y * self.scale_y + self.translate_y;
        let right = (rect.x + rect.width) * self.scale_x + self.translate_x;
        let bottom = (rect.y + rect.height) * self.scale_y + self.translate_y;
        Rect::new(left, top, right - left, bottom - top)
    }
}

#[derive(Clone, Debug)]
enum OwnedNode {
    Plain(FilterNode<'static>),
    ColorTable {
        input: FilterInput,
        red: Option<Box<[u8; 256]>>,
        green: Option<Box<[u8; 256]>>,
        blue: Option<Box<[u8; 256]>>,
        alpha: Option<Box<[u8; 256]>>,
    },
    Merge(Vec<FilterInput>),
    Image {
        texture: Texture,
        source: Rect,
        destination: Rect,
        filter: ImageFilter,
    },
}

#[derive(Clone, Debug, Default)]
pub struct OwnedGraph {
    nodes: Vec<OwnedNode>,
}

impl OwnedGraph {
    pub(super) fn set_blur_origin(&mut self, origin: [i32; 2]) {
        for node in &mut self.nodes {
            if let OwnedNode::Plain(FilterNode::Blur {
                level_origin: Some(level_origin),
                ..
            }) = node
            {
                *level_origin = origin;
            }
        }
    }

    /// The graph for the renderer, which borrows the data of this one.
    pub fn graph(&self) -> FilterGraph<'_> {
        FilterGraph {
            nodes: self
                .nodes
                .iter()
                .map(|node| match node {
                    OwnedNode::Plain(node) => *node,
                    OwnedNode::ColorTable {
                        input,
                        red,
                        green,
                        blue,
                        alpha,
                    } => FilterNode::ColorTable {
                        input: *input,
                        red: red.as_deref(),
                        green: green.as_deref(),
                        blue: blue.as_deref(),
                        alpha: alpha.as_deref(),
                    },
                    OwnedNode::Merge(inputs) => FilterNode::Merge { inputs },
                    OwnedNode::Image {
                        texture,
                        source,
                        destination,
                        filter,
                    } => FilterNode::Image {
                        texture,
                        source: *source,
                        destination: *destination,
                        filter: *filter,
                    },
                })
                .collect(),
        }
    }

    pub(super) fn of_node(node: FilterNode<'static>) -> Self {
        Self {
            nodes: vec![OwnedNode::Plain(node)],
        }
    }

    pub(super) fn graph_in_part(&self, x: i32, y: i32) -> FilterGraph<'_> {
        let mut graph = self.graph();
        let place = |rect: &mut Rect| {
            rect.x -= x as f32;
            rect.y -= y as f32;
        };
        for node in &mut graph.nodes {
            match node {
                FilterNode::Crop { rect, .. } | FilterNode::Image { destination: rect, .. } => place(rect),
                FilterNode::Blur { level_origin, .. } => {
                    let [left, top] = level_origin.unwrap_or_default();
                    *level_origin = Some([left.saturating_sub(x), top.saturating_sub(y)]);
                }
                FilterNode::Turbulence {
                    to_noise_space: map, ..
                } => {
                    map.e += map.a * x as f32 + map.c * y as f32;
                    map.f += map.b * x as f32 + map.d * y as f32;
                }
                _ => {}
            }
        }
        graph
    }

    pub fn limit_blurs(self) -> Self {
        self.limit_blurs_to(compositor_renderer::MAX_FILTER_SIGMA)
    }

    pub(super) fn limit_blurs_to(mut self, sigma: f32) -> Self {
        let cap = |value: &mut f32| {
            *value = if *value > 0.0 { value.min(sigma) } else { 0.0 };
        };
        for node in &mut self.nodes {
            if let OwnedNode::Plain(
                FilterNode::Blur { sigma_x, sigma_y, .. }
                | FilterNode::DropShadow { sigma_x, sigma_y, .. }
                | FilterNode::DropShadowOnly { sigma_x, sigma_y, .. },
            ) = node
            {
                cap(sigma_x);
                cap(sigma_y);
            }
        }
        self
    }

    pub fn largest_sigma(&self) -> f32 {
        self.graph()
            .nodes
            .iter()
            .map(|node| match *node {
                FilterNode::Blur { sigma_x, sigma_y, .. }
                | FilterNode::DropShadow { sigma_x, sigma_y, .. }
                | FilterNode::DropShadowOnly { sigma_x, sigma_y, .. } => sigma_x.max(sigma_y),
                _ => 0.0,
            })
            .fold(0.0, f32::max)
    }

    /// Whether each pixel of the result depends on the same pixel of the source alone, and is transparent where it is,
    /// as for a graph of color matrices.
    pub fn is_pointwise(&self) -> bool {
        !self.draws_without_source()
            && self.graph().nodes.iter().all(|node| match *node {
                FilterNode::ColorMatrix { .. }
                | FilterNode::ColorTable { .. }
                | FilterNode::LinearLight { .. }
                | FilterNode::ForceDark { .. }
                | FilterNode::Merge { .. }
                | FilterNode::Blend { .. }
                | FilterNode::Arithmetic { .. } => true,
                FilterNode::Offset { dx, dy, .. } => dx == 0.0 && dy == 0.0,
                _ => false,
            })
    }

    pub fn draws_without_source(&self) -> bool {
        let graph = self.graph();
        let mut shows = vec![false; graph.nodes.len()];
        for (index, node) in graph.nodes.iter().enumerate() {
            let input = |input: FilterInput| match input {
                FilterInput::Source => false,
                FilterInput::Node(other) => shows[other],
            };
            shows[index] = match *node {
                FilterNode::ColorMatrix { input: from, matrix } => matrix[19] > 0.0 || input(from),
                FilterNode::ColorTable { input: from, alpha, .. } => {
                    alpha.is_some_and(|table| table[0] > 0) || input(from)
                }
                FilterNode::Arithmetic {
                    background,
                    foreground,
                    k,
                } => k[3] > 0.0 || input(background) || input(foreground),
                FilterNode::Flood { color } => color.alpha > 0,
                FilterNode::Turbulence { .. } | FilterNode::Image { .. } => true,
                FilterNode::LinearLight { input: from, .. }
                | FilterNode::ForceDark { input: from }
                | FilterNode::Offset { input: from, .. }
                | FilterNode::Crop { input: from, .. }
                | FilterNode::Blur { input: from, .. }
                | FilterNode::DropShadow { input: from, .. }
                | FilterNode::DropShadowOnly { input: from, .. }
                | FilterNode::Morphology { input: from, .. } => input(from),
                FilterNode::Merge { inputs } => inputs.iter().any(|from| input(*from)),
                FilterNode::Blend {
                    background, foreground, ..
                } => input(background) || input(foreground),
                FilterNode::DisplacementMap { color, .. } => input(color),
            };
        }
        shows.last().copied().unwrap_or(false)
    }

    /// The input bounds are in target pixels and use a three-sigma blur reach. None means the graph needs no source.
    pub fn skia_source_rect(&self, region: [i64; 4]) -> Option<[i64; 4]> {
        let graph = self.graph();
        let count = graph.nodes.len();
        if count == 0 {
            return Some(region);
        }
        let mut needed: Vec<Option<[i64; 4]>> = vec![None; count];
        needed[count - 1] = Some(region);
        let mut source = None;
        for index in (0..count).rev() {
            let Some(rect) = needed[index] else {
                continue;
            };
            let mut wants = |input: FilterInput, wanted: Option<[i64; 4]>| match input {
                FilterInput::Source => source = union(source, wanted),
                FilterInput::Node(other) if other < index => needed[other] = union(needed[other], wanted),
                FilterInput::Node(_) => {}
            };
            match graph.nodes[index] {
                FilterNode::Offset { input, dx, dy } => wants(input, Some(shifted(rect, -dx, -dy))),
                FilterNode::Crop {
                    input,
                    rect: crop,
                    edge,
                } => {
                    let crop = round_out(crop);
                    match edge {
                        CropEdge::Transparent => wants(input, crop.and_then(|crop| intersection(rect, crop))),
                        CropEdge::Mirror => wants(input, crop),
                    }
                }
                FilterNode::Blur {
                    input,
                    sigma_x,
                    sigma_y,
                    ..
                } => wants(input, Some(outset(rect, blur_reach(sigma_x), blur_reach(sigma_y)))),
                FilterNode::DropShadow {
                    input,
                    dx,
                    dy,
                    sigma_x,
                    sigma_y,
                    ..
                } => {
                    let shadow = outset(shifted(rect, -dx, -dy), shadow_reach(sigma_x), shadow_reach(sigma_y));
                    wants(input, union(Some(rect), Some(shadow)));
                }
                FilterNode::DropShadowOnly {
                    input,
                    dx,
                    dy,
                    sigma_x,
                    sigma_y,
                    ..
                } => wants(
                    input,
                    Some(outset(
                        shifted(rect, -dx, -dy),
                        shadow_reach(sigma_x),
                        shadow_reach(sigma_y),
                    )),
                ),
                FilterNode::Morphology {
                    input,
                    radius_x,
                    radius_y,
                    ..
                } => wants(input, Some(outset(rect, whole(radius_x), whole(radius_y)))),
                FilterNode::DisplacementMap {
                    color,
                    displacement,
                    scale,
                    ..
                } => {
                    let [x, y] = scale.map(|scale| (f64::from(scale).abs() / 2.0).ceil().min(1e6) as i64);
                    wants(color, Some(outset(rect, x, y)));
                    wants(displacement, Some(rect));
                }
                node => {
                    let mut inputs = Vec::new();
                    for_each_input(&node, |input| inputs.push(input));
                    for input in inputs {
                        wants(input, Some(rect));
                    }
                }
            }
        }
        source
    }

    pub fn force_dark() -> Self {
        Self {
            nodes: vec![OwnedNode::Plain(FilterNode::ForceDark {
                input: FilterInput::Source,
            })],
        }
    }

    /// The sum of what the nodes move or spread bounds the reach along each axis.
    pub fn largest_reach(&self) -> (i64, i64) {
        let moved = |offset: f32| {
            let offset = f64::from(offset).abs().ceil();
            if offset.is_finite() {
                offset.min(1e6) as i64
            } else {
                1_000_000
            }
        };
        self.graph().nodes.iter().fold((0, 0), |(x, y), node| {
            let (more_x, more_y) = match *node {
                FilterNode::Offset { dx, dy, .. } => (moved(dx), moved(dy)),
                FilterNode::Blur { sigma_x, sigma_y, .. } => (shadow_reach(sigma_x), shadow_reach(sigma_y)),
                FilterNode::DropShadow {
                    dx,
                    dy,
                    sigma_x,
                    sigma_y,
                    ..
                }
                | FilterNode::DropShadowOnly {
                    dx,
                    dy,
                    sigma_x,
                    sigma_y,
                    ..
                } => (moved(dx) + shadow_reach(sigma_x), moved(dy) + shadow_reach(sigma_y)),
                FilterNode::Morphology { radius_x, radius_y, .. } => (whole(radius_x), whole(radius_y)),
                FilterNode::DisplacementMap { scale: [x, y], .. } => (moved(x / 2.0), moved(y / 2.0)),
                _ => (0, 0),
            };
            ((x + more_x).min(1_000_000), (y + more_y).min(1_000_000))
        })
    }
}

type FilterImageProvider<'a> = dyn Fn(u64, Rect, Rect, ImageFilter) -> Option<(Texture, Rect)> + 'a;

pub(super) fn graph_of_sampled(
    filter: &Filter,
    space: FilterSpace,
    blur_edge: Option<Rect>,
    image: &dyn Fn(u64) -> Option<SampledImage>,
) -> Option<OwnedGraph> {
    graph(filter, space, blur_edge, false, &|id, source, _, _| {
        let image = image(id)?;
        let [x, y] = image.texels_per_pixel;
        let source = Rect::new(source.x * x, source.y * y, source.width * x, source.height * y);
        Some((image.texture, source))
    })
}

pub(super) fn page_graph(
    filter: &Filter,
    space: FilterSpace,
    blur_edge: Option<Rect>,
    image: &FilterImageProvider<'_>,
) -> Option<OwnedGraph> {
    graph(filter, space, blur_edge, true, image)
}

fn graph(
    filter: &Filter,
    space: FilterSpace,
    blur_edge: Option<Rect>,
    page: bool,
    image: &FilterImageProvider<'_>,
) -> Option<OwnedGraph> {
    if !(space.scale_x > 0.0 && space.scale_y > 0.0) {
        return None;
    }
    let mut builder = Builder {
        graph: OwnedGraph::default(),
        space,
        blur_edge,
        page,
        image,
    };
    let result = builder.node(filter, FilterInput::Source)?;
    let last = builder.graph.nodes.len().checked_sub(1);
    match result {
        FilterInput::Source => return Some(OwnedGraph::default()),
        FilterInput::Node(index) if Some(index) != last => {
            // The last node is the result, so even an offset by nothing needs to give the result of an earlier node.
            builder.plain(FilterNode::Offset {
                input: result,
                dx: 0.0,
                dy: 0.0,
            });
        }
        FilterInput::Node(_) => {}
    }
    Some(builder.graph)
}

struct Builder<'a> {
    graph: OwnedGraph,
    space: FilterSpace,
    blur_edge: Option<Rect>,
    page: bool,
    image: &'a FilterImageProvider<'a>,
}

impl Builder<'_> {
    fn push(&mut self, node: OwnedNode) -> FilterInput {
        self.graph.nodes.push(node);
        FilterInput::Node(self.graph.nodes.len() - 1)
    }

    fn plain(&mut self, node: FilterNode<'static>) -> FilterInput {
        self.push(OwnedNode::Plain(node))
    }

    fn node(&mut self, filter: &Filter, source: FilterInput) -> Option<FilterInput> {
        let space = self.space;
        let finite = |values: &[f32]| values.iter().all(|value| value.is_finite());
        let input = match filter {
            Filter::Compose { outer, inner } => {
                let inner = self.node(inner, source)?;
                return self.node(outer, inner);
            }
            Filter::Arithmetic {
                background,
                foreground,
                k1,
                k2,
                k3,
                k4,
            } => {
                if self.page && !finite(&[*k1, *k2, *k3, *k4]) {
                    return None;
                }
                let background = self.input(background.as_deref(), source)?;
                let foreground = self.input(foreground.as_deref(), source)?;
                self.plain(FilterNode::Arithmetic {
                    background,
                    foreground,
                    k: [*k1, *k2, *k3, *k4],
                })
            }
            Filter::Blend {
                background,
                foreground,
                mode,
            } => {
                let background = self.input(background.as_deref(), source)?;
                let foreground = self.input(foreground.as_deref(), source)?;
                self.plain(FilterNode::Blend {
                    background,
                    foreground,
                    mode: crate::surfaces::shape_draws::blend_mode_of_operator(*mode),
                })
            }
            Filter::Flood { color, opacity } => {
                if self.page && !opacity.is_finite() {
                    return None;
                }
                // The opacity multiplies the alpha of the color.
                let mut color = GpuColor::from_argb(color.0);
                color.alpha = (f32::from(color.alpha) * opacity.clamp(0.0, 1.0)).round() as u8;
                self.plain(FilterNode::Flood { color })
            }
            Filter::DisplacementMap {
                color,
                displacement,
                scale,
                x_channel_selector,
                y_channel_selector,
            } => {
                if space.turns() || !scale.is_finite() {
                    return None;
                }
                let mut scale = [scale * space.scale_x, scale * space.scale_y];
                if self.page {
                    scale = scale.map(|value| value.clamp(-f32::MAX, f32::MAX));
                }
                if !finite(&scale) {
                    return None;
                }
                let color = self.input(color.as_deref(), source)?;
                let displacement = self.input(displacement.as_deref(), source)?;
                self.plain(FilterNode::DisplacementMap {
                    color,
                    displacement,
                    scale,
                    x_channel: channel_of(*x_channel_selector),
                    y_channel: channel_of(*y_channel_selector),
                })
            }
            Filter::DropShadow {
                offset_x,
                offset_y,
                radius,
                color,
                input,
            } => {
                if !finite(&[*offset_x, *offset_y]) || (self.page && !radius.is_finite()) {
                    return None;
                }
                let input = self.input(input.as_deref(), source)?;
                let (dx, dy) = space.map_offset(*offset_x, *offset_y);
                let (sigma_x, sigma_y) = space.map_lengths(*radius, *radius)?;
                self.plain(FilterNode::DropShadow {
                    input,
                    dx,
                    dy,
                    sigma_x,
                    sigma_y,
                    color: GpuColor::from_argb(color.0),
                })
            }
            Filter::Blur {
                radius_x,
                radius_y,
                mirrors_at_backdrop_edge,
                input,
            } => {
                if self.page && !finite(&[*radius_x, *radius_y]) {
                    return None;
                }
                let mut input = self.input(input.as_deref(), source)?;
                if *mirrors_at_backdrop_edge && let Some(edge) = self.blur_edge {
                    input = self.plain(FilterNode::Crop {
                        input,
                        rect: edge,
                        edge: CropEdge::Mirror,
                    });
                }
                let (sigma_x, sigma_y) = space.map_lengths(*radius_x, *radius_y)?;
                self.plain(FilterNode::Blur {
                    input,
                    sigma_x,
                    sigma_y,
                    level_origin: (!*mirrors_at_backdrop_edge).then_some([0, 0]),
                })
            }
            Filter::ColorFilter { kind, amount, input } => {
                if self.page && !amount.is_finite() {
                    return None;
                }
                let input = self.input(input.as_deref(), source)?;
                self.plain(FilterNode::ColorMatrix {
                    input,
                    matrix: css_color_matrix(css_function(*kind), *amount),
                })
            }
            Filter::ColorMatrix { matrix, input } => {
                if self.page && !finite(matrix) {
                    return None;
                }
                let input = self.input(input.as_deref(), source)?;
                self.plain(FilterNode::ColorMatrix { input, matrix: *matrix })
            }
            Filter::ColorTable { a, r, g, b, input } => {
                let input = self.input(input.as_deref(), source)?;
                // A table filter without tables is no filter, so it does not round the channels.
                if a.is_none() && r.is_none() && g.is_none() && b.is_none() {
                    return Some(input);
                }
                self.push(OwnedNode::ColorTable {
                    input,
                    red: r.clone(),
                    green: g.clone(),
                    blue: b.clone(),
                    alpha: a.clone(),
                })
            }
            Filter::Saturate { value, input } => {
                if self.page && !value.is_finite() {
                    return None;
                }
                let input = self.input(input.as_deref(), source)?;
                self.plain(FilterNode::ColorMatrix {
                    input,
                    matrix: css_color_matrix(CssColorFunction::Saturate, *value),
                })
            }
            Filter::HueRotate { angle_degrees, input } => {
                if self.page && !angle_degrees.is_finite() {
                    return None;
                }
                let input = self.input(input.as_deref(), source)?;
                self.plain(FilterNode::ColorMatrix {
                    input,
                    matrix: hue_rotate_matrix(*angle_degrees),
                })
            }
            Filter::Merge { inputs } => {
                let mut merged = Vec::with_capacity(inputs.len());
                for input in inputs {
                    merged.push(self.input(input.as_ref(), source)?);
                }
                self.push(OwnedNode::Merge(merged))
            }
            Filter::Offset { dx, dy, input } => {
                if !finite(&[*dx, *dy]) {
                    return None;
                }
                let input = self.input(input.as_deref(), source)?;
                let (dx, dy) = space.map_offset(*dx, *dy);
                self.plain(FilterNode::Offset { input, dx, dy })
            }
            Filter::Erode {
                radius_x,
                radius_y,
                input,
            }
            | Filter::Dilate {
                radius_x,
                radius_y,
                input,
            } => {
                // The square of the kernel would turn with the space.
                if !finite(&[*radius_x, *radius_y]) || !space.keeps_axes() {
                    return None;
                }
                let input = self.input(input.as_deref(), source)?;
                let (radius_x, radius_y) = space.map_lengths(*radius_x, *radius_y)?;
                self.plain(FilterNode::Morphology {
                    input,
                    radius_x,
                    radius_y,
                    dilate: matches!(filter, Filter::Dilate { .. }),
                })
            }
            Filter::ColorSpaceConversion {
                source_color_space,
                destination_color_space,
                input,
            } => {
                let input = self.input(input.as_deref(), source)?;
                if source_color_space == destination_color_space {
                    return Some(input);
                }
                self.plain(FilterNode::LinearLight {
                    input,
                    to_linear: *destination_color_space == InterpolationColorSpace::LinearRGB,
                })
            }
            Filter::Crop { rect, input } => {
                if !finite(&[rect.x, rect.y, rect.width, rect.height]) {
                    return None;
                }
                let input = self.input(input.as_deref(), source)?;
                self.plain(FilterNode::Crop {
                    input,
                    rect: space.map_rect_in_turns(*rect)?,
                    edge: CropEdge::Transparent,
                })
            }
            Filter::Image {
                frame_id,
                src_rect,
                dest_rect,
                scaling_mode,
            } => {
                // The image would turn with the space.
                if space.turns() || !finite(&[dest_rect.x, dest_rect.y, dest_rect.width, dest_rect.height]) {
                    return None;
                }
                let source = Rect::new(
                    src_rect.x as f32,
                    src_rect.y as f32,
                    src_rect.width as f32,
                    src_rect.height as f32,
                );
                let destination = space.map_rect(*dest_rect);
                let filter = image_draws::filter_of(*scaling_mode);
                let Some((texture, source)) = (self.image)(*frame_id, source, destination, filter) else {
                    return Some(self.plain(FilterNode::Flood {
                        color: GpuColor::default(),
                    }));
                };
                self.push(OwnedNode::Image {
                    texture,
                    source,
                    destination,
                    filter,
                })
            }
            Filter::Turbulence {
                kind,
                base_frequency_x,
                base_frequency_y,
                num_octaves,
                seed,
                tile_stitch_size,
            } => {
                if !finite(&[*base_frequency_x, *base_frequency_y, *seed]) {
                    return None;
                }
                // The stitch tile starts at the origin and is empty where the noise does not stitch.
                let stitch_tile = (tile_stitch_size.width > 0 && tile_stitch_size.height > 0)
                    .then(|| Rect::new(0.0, 0.0, tile_stitch_size.width as f32, tile_stitch_size.height as f32));
                self.plain(FilterNode::Turbulence {
                    fractal_noise: *kind == TurbulenceType::FractalNoise,
                    base_frequency_x: *base_frequency_x,
                    base_frequency_y: *base_frequency_y,
                    octaves: *num_octaves,
                    seed: *seed,
                    stitch_tile,
                    to_noise_space: space.map_from_pixels(),
                })
            }
        };
        Some(input)
    }

    fn input(&mut self, input: Option<&Filter>, source: FilterInput) -> Option<FilterInput> {
        match input {
            Some(filter) => self.node(filter, source),
            None => Some(source),
        }
    }
}

/// The largest sigma on an axis that is no blur on that axis, where the blur is a node of its own: it then reads no
/// pixels around.
const LARGEST_SIGMA_WITHOUT_BLUR: f32 = 0.03;

/// A layer can use different blur bounds from the renderer kernel's actual reach.
fn blur_reach(sigma: f32) -> i64 {
    if sigma > LARGEST_SIGMA_WITHOUT_BLUR {
        shadow_reach(sigma)
    } else {
        0
    }
}

/// What the blur of a drop shadow reads around each axis: 3 sigmas, rounded up.
pub(super) fn shadow_reach(sigma: f32) -> i64 {
    let sigma = f64::from(sigma);
    if sigma > 0.0 {
        (3.0 * sigma).ceil().min(1e6) as i64
    } else {
        0
    }
}

fn whole(value: f32) -> i64 {
    let value = (f64::from(value) + 0.5).floor();
    if value.is_finite() {
        value.clamp(0.0, 1e6) as i64
    } else {
        0
    }
}

fn shifted(rect: [i64; 4], dx: f32, dy: f32) -> [i64; 4] {
    let (dx, dy) = (f64::from(dx), f64::from(dy));
    let edge = |value: i64, by: f64, round: fn(f64) -> f64| {
        let value = round(value as f64 + by);
        if value.is_finite() {
            value.clamp(-1e9, 1e9) as i64
        } else {
            0
        }
    };
    [
        edge(rect[0], dx, f64::floor),
        edge(rect[1], dy, f64::floor),
        edge(rect[2], dx, f64::ceil),
        edge(rect[3], dy, f64::ceil),
    ]
}

fn outset(rect: [i64; 4], x: i64, y: i64) -> [i64; 4] {
    [rect[0] - x, rect[1] - y, rect[2] + x, rect[3] + y]
}

fn union(a: Option<[i64; 4]>, b: Option<[i64; 4]>) -> Option<[i64; 4]> {
    match (a, b) {
        (Some(a), Some(b)) => Some([a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]),
        (a, None) => a,
        (None, b) => b,
    }
}

fn intersection(a: [i64; 4], b: [i64; 4]) -> Option<[i64; 4]> {
    let rect = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
    (rect[0] < rect[2] && rect[1] < rect[3]).then_some(rect)
}

fn round_out(rect: Rect) -> Option<[i64; 4]> {
    let edges = [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height].map(f64::from);
    if !edges.iter().all(|edge| edge.is_finite()) {
        return None;
    }
    let rect =
        [edges[0].floor(), edges[1].floor(), edges[2].ceil(), edges[3].ceil()].map(|edge| edge.clamp(-1e9, 1e9) as i64);
    (rect[0] < rect[2] && rect[1] < rect[3]).then_some(rect)
}

fn for_each_input(node: &FilterNode<'_>, mut visit: impl FnMut(FilterInput)) {
    match *node {
        FilterNode::ColorMatrix { input, .. }
        | FilterNode::ColorTable { input, .. }
        | FilterNode::LinearLight { input, .. }
        | FilterNode::ForceDark { input }
        | FilterNode::Offset { input, .. }
        | FilterNode::Crop { input, .. }
        | FilterNode::Blur { input, .. }
        | FilterNode::DropShadow { input, .. }
        | FilterNode::DropShadowOnly { input, .. }
        | FilterNode::Morphology { input, .. } => visit(input),
        FilterNode::Blend {
            background, foreground, ..
        }
        | FilterNode::Arithmetic {
            background, foreground, ..
        } => {
            visit(background);
            visit(foreground);
        }
        FilterNode::DisplacementMap {
            color, displacement, ..
        } => {
            visit(color);
            visit(displacement);
        }
        FilterNode::Merge { inputs } => inputs.iter().for_each(|input| visit(*input)),
        FilterNode::Flood { .. } | FilterNode::Turbulence { .. } | FilterNode::Image { .. } => {}
    }
}

fn channel_of(selector: ChannelSelector) -> ColorChannel {
    match selector {
        ChannelSelector::Red => ColorChannel::Red,
        ChannelSelector::Green => ColorChannel::Green,
        ChannelSelector::Blue => ColorChannel::Blue,
        ChannelSelector::Alpha => ColorChannel::Alpha,
    }
}

fn css_function(kind: ColorFilterType) -> CssColorFunction {
    match kind {
        ColorFilterType::Brightness => CssColorFunction::Brightness,
        ColorFilterType::Contrast => CssColorFunction::Contrast,
        ColorFilterType::Grayscale => CssColorFunction::Grayscale,
        ColorFilterType::Invert => CssColorFunction::Invert,
        ColorFilterType::Opacity => CssColorFunction::Opacity,
        ColorFilterType::Saturate => CssColorFunction::Saturate,
        ColorFilterType::Sepia => CssColorFunction::Sepia,
    }
}

/// The matrix of a rotation of the hue, with the sine and cosine in floats, on which the pixels of 2D canvases depend.
fn hue_rotate_matrix(angle_degrees: f32) -> [f32; 20] {
    let radians = angle_degrees * std::f32::consts::PI / 180.0;
    let (sin, cos) = ak::math::sincos(radians);
    [
        0.213 + cos * 0.787 - sin * 0.213,
        0.715 - cos * 0.715 - sin * 0.715,
        0.072 - cos * 0.072 + sin * 0.928,
        0.0,
        0.0,
        0.213 - cos * 0.213 + sin * 0.143,
        0.715 + cos * 0.285 + sin * 0.140,
        0.072 - cos * 0.072 - sin * 0.283,
        0.0,
        0.0,
        0.213 - cos * 0.213 - sin * 0.787,
        0.715 - cos * 0.715 + sin * 0.715,
        0.072 + cos * 0.928 + sin * 0.072,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
    ]
}
