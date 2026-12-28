/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::style_value::{BackgroundSizePayload, ImageSetPayload, PositionPayload};
use crate::painting::record::trace::Observer;

use crate::css::computed_value_views::{ComputedValuesView, LengthPercentageRef};
use crate::css::css_enums;
use crate::css::css_pixels::CssPixels;
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixelSize};
use crate::css::style_value::StyleValueData;
use crate::fast_hash::FastMap;
use crate::layout::RowsVersion;
use crate::layout::node_data::{NodeFlag, NodeSlotId};
use crate::layout::replaced_sizing::{SizeWithAspectRatio, run_default_sizing_algorithm};
use crate::painting::border_radii::BorderRadii;
use crate::painting::host::{FfiLayerImageList, RootBackgroundSource};
use crate::painting::paint_read::{GeometryRead, PaintRead};
use crate::painting::paintable_data::FfiPixelBox;
use crate::painting::paintable_geometry::{
    absolute_border_box_rect, absolute_padding_box_rect, committed_border_box_edges, committed_padding,
    committed_uses_collapsing_borders_model,
};
use crate::painting::record::PaintRecorder;
use crate::painting::record::paint::background::{BackgroundBox, background_box_for};
use crate::painting::style_queries;
use crate::painting::visual_context::node_values::{
    border_radii_data, mix_blend_mode_to_compositing_and_blending_operator,
};
use libcompositing_rust::force_dark::canvas_is_already_dark;
use libgfx_rust::{Color, CompositingAndBlendingOperator, FloatPoint};
use smallvec::SmallVec;
use std::rc::Rc;

#[derive(Clone, Copy)]
pub(crate) struct LayerImageSource<'a> {
    pub value: &'a StyleValueData,
    pub facts_owner: NodeSlotId,
    pub list: FfiLayerImageList,
    pub computed_index: u32,
    pub selected_image_value: Option<&'a StyleValueData>,
}

enum ComputedLayerSize<'a> {
    Contain,
    Cover,
    LengthPercentage {
        x: Option<LengthPercentageRef<'a>>,
        y: Option<LengthPercentageRef<'a>>,
    },
}

struct ComputedLayer<'a> {
    image: Option<LayerImageSource<'a>>,
    attachment: u8,
    clip: u8,
    // False for a mask layer with mask-clip: no-clip, which isn't clipped to its box's curve.
    clip_follows_corners: bool,
    origin: u8,
    position_x: LengthPercentageRef<'a>,
    position_y: LengthPercentageRef<'a>,
    repeat_x: u8,
    repeat_y: u8,
    size: ComputedLayerSize<'a>,
    blend_mode: u8,
    mask_composite: u8,
    // Whether a mask layer's image masks by its luminance rather than its alpha.
    mask_luminance: bool,
    // Whether a mask layer has mask-mode: match-source, which masks by the mask-type of an SVG mask it names.
    mask_mode_matches_source: bool,
    // Whether a mask layer names an SVG mask by URL, in a box with more than one mask layer.
    names_svg_mask: bool,
}

pub(crate) struct ResolvedBackgroundLayer<'a> {
    pub image: Option<LayerImageSource<'a>>,
    pub attachment: u8,
    pub clip: u8,
    pub clip_follows_corners: bool,
    pub position_x: CssPixels,
    pub position_y: CssPixels,
    pub background_positioning_area: CssPixelRect,
    pub image_rect: CssPixelRect,
    pub repeat_x: u8,
    pub repeat_y: u8,
    pub compositing_and_blending_operator: CompositingAndBlendingOperator,
    pub mask_composite: Option<CompositingAndBlendingOperator>,
    pub mask_luminance: bool,
    /// The box of the SVG mask that the layer paints, rather than an image.
    pub svg_mask: Option<NodeSlotId>,
}

pub(crate) struct ResolvedBackground<'a> {
    pub color_box: BackgroundBox,
    pub padding: FfiPixelBox,
    pub border: FfiPixelBox,
    pub layers: Vec<ResolvedBackgroundLayer<'a>>,
    pub color_clips_to_text: bool,
    pub background_rect: CssPixelRect,
    pub color: libgfx_rust::Color,
}

// https://drafts.csswg.org/css-backgrounds-4/#valdef-background-clip-text
impl ResolvedBackground<'_> {
    pub fn clips_any_part_to_text(&self) -> bool {
        self.color_clips_to_text
            || self
                .layers
                .iter()
                .any(|layer| layer.clip == css_enums::background_box::TEXT)
    }

    pub fn clips_every_part_to_text(&self) -> bool {
        self.color_clips_to_text
            && self
                .layers
                .iter()
                .all(|layer| layer.clip == css_enums::background_box::TEXT)
    }
}

pub(crate) struct BackgroundPaintInputs<'a> {
    pub part: crate::painting::visual_context::BackgroundPart,
    pub resolved: ResolvedBackground<'a>,
    pub border_radii: crate::painting::border_radii::BorderRadii,
    pub image_rendering: u8,
    pub is_root_element: bool,
    pub visible_device_rect: Option<libgfx_rust::IntRect>,
}

fn mask_composite_to_compositing_and_blending_operator(compositing_operator: u8) -> CompositingAndBlendingOperator {
    use css_enums::compositing_operator;
    match compositing_operator {
        compositing_operator::ADD => CompositingAndBlendingOperator::Normal,
        compositing_operator::SUBTRACT => CompositingAndBlendingOperator::SourceOut,
        compositing_operator::INTERSECT => CompositingAndBlendingOperator::SourceIn,
        compositing_operator::EXCLUDE => CompositingAndBlendingOperator::Xor,
        _ => unreachable!("computed mask-composite holds an unknown keyword"),
    }
}

pub(crate) fn operator_erases_destination_outside_the_drawn_geometry(operator: CompositingAndBlendingOperator) -> bool {
    matches!(
        operator,
        CompositingAndBlendingOperator::Clear
            | CompositingAndBlendingOperator::Copy
            | CompositingAndBlendingOperator::SourceIn
            | CompositingAndBlendingOperator::SourceOut
            | CompositingAndBlendingOperator::DestinationIn
            | CompositingAndBlendingOperator::DestinationATop
    )
}

pub(crate) fn body_background_is_propagated_to_root(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    root_background_source: RootBackgroundSource,
) -> bool {
    root_background_source.use_body_background_properties
        && layout_arena.node_flags_if_live(slot) & NodeFlag::IsBody as u32 != 0
}

pub(super) fn background_layers_style(
    layout_arena: &impl PaintRead,
    root_background_source: RootBackgroundSource,
    node: NodeSlotId,
) -> Option<ComputedValuesView<'_>> {
    if body_background_is_propagated_to_root(layout_arena, node, root_background_source) {
        return None;
    }
    let source = if style_queries::node_is_root_element(layout_arena, node)
        && root_background_source.use_body_background_properties
    {
        root_background_source.body_layout_node
    } else {
        node
    };
    layout_arena.node_style_if_live(source)
}

fn any_background_layer_has_an_image_with_attachment(
    style: ComputedValuesView<'_>,
    wanted_attachments: &[u16],
) -> bool {
    if !style_queries::background_layers_have_image(style) {
        return false;
    }
    let background = style.background();
    let Some(image_value) = style_queries::handle_value(&background.background_image) else {
        return false;
    };
    let Some(attachment_value) = style_queries::handle_value(&background.background_attachment) else {
        return false;
    };
    let image_items = style_queries::comma_items(image_value);
    let attachment_items = style_queries::comma_items(attachment_value);
    image_items.iter().enumerate().any(|(index, image)| {
        let attachment = attachment_items[index % attachment_items.len()];
        style_queries::is_abstract_image(image)
            && matches!(attachment, StyleValueData::Keyword { keyword } if wanted_attachments.contains(keyword))
    })
}

pub(crate) fn has_attached_background(style: ComputedValuesView<'_>) -> bool {
    any_background_layer_has_an_image_with_attachment(style, &[css_enums::keyword::FIXED, css_enums::keyword::LOCAL])
}

/// Distinct attachment and clip boxes needed by the image layers that change spatial node: those not attached to the
/// box by scrolling, and with `include_scroll`, those too.
pub(super) fn attachment_boxes(
    style: ComputedValuesView<'_>,
    owner: NodeSlotId,
    include_scroll: bool,
) -> Vec<(u8, u8)> {
    let mut boxes: Vec<_> = computed_background_layers(style, owner)
        .into_iter()
        .filter(|layer| {
            layer.image.is_some() && (include_scroll || layer.attachment != css_enums::background_attachment::SCROLL)
        })
        .map(|layer| (layer.attachment, layer.clip))
        .collect();
    boxes.sort_unstable();
    boxes.dedup();
    boxes
}

fn any_background_layer_has_a_fixed_attachment_image(style: ComputedValuesView<'_>) -> bool {
    any_background_layer_has_an_image_with_attachment(style, &[css_enums::keyword::FIXED])
}

pub(crate) fn background_depends_on_live_scroll_offset(
    layout_arena: &impl PaintRead,
    root_background_source: crate::painting::host::RootBackgroundSource,
    node: NodeSlotId,
) -> bool {
    let Some(background_style) = background_layers_style(layout_arena, root_background_source, node) else {
        return false;
    };
    any_background_layer_has_an_image_with_attachment(background_style, &[css_enums::keyword::LOCAL])
}

pub(crate) fn background_has_fixed_attachment(
    layout_arena: &impl PaintRead,
    root_background_source: crate::painting::host::RootBackgroundSource,
    node: NodeSlotId,
) -> bool {
    let is_root_element = style_queries::node_is_root_element(layout_arena, node);
    let Some(background_style) = background_layers_style(layout_arena, root_background_source, node) else {
        return false;
    };
    if !any_background_layer_has_a_fixed_attachment_image(background_style) {
        return false;
    }

    // https://drafts.csswg.org/css-transforms-1/#transform-rendering
    // For elements that are effected by a transform (i.e. have a transform applied to them, or to any of
    // their ancestor elements) and do not have their background propagated to the canvas, a value of fixed
    // for the background-attachment property is treated as if it had a value of scroll.
    if !is_root_element {
        let mut current = Some(node);
        while let Some(walk_node) = current {
            if layout_arena.node_kind_if_live(walk_node) == Some(crate::layout::node_data::NodeKind::Viewport) {
                break;
            }
            if let Some(style) = layout_arena.node_style_if_live(walk_node)
                && style_queries::has_css_transform(layout_arena, walk_node, style)
            {
                return false;
            }
            current = layout_arena.node_parent_if_live(walk_node);
        }
    }
    true
}

pub(crate) struct BackgroundPaintSource<'a> {
    pub layers_style_if_live: Option<ComputedValuesView<'a>>,
    pub layer_image_facts_owner: NodeSlotId,
    pub background_color: libgfx_rust::Color,
    pub background_color_clip: u8,
    pub background_rect: CssPixelRect,
    pub border_radii: BorderRadii,
    pub image_rendering: u8,
    pub is_root_element: bool,
}

pub(crate) fn background_paint_source_from_style_and_geometry(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    root_background_source: RootBackgroundSource,
) -> Option<BackgroundPaintSource<'_>> {
    let style = layout_arena.node_style_if_live(slot)?;
    if body_background_is_propagated_to_root(layout_arena, slot, root_background_source) {
        return None;
    }
    let border_radii = border_radii_data(style, layout_arena, slot);
    let background_color_clip = style.background().background_color_clip;
    let own_color = libgfx_rust::Color(style.background_color());

    // https://drafts.csswg.org/css-backgrounds/#root-background
    if style_queries::node_is_root_element(layout_arena, slot) {
        let background_rect = absolute_border_box_rect(layout_arena, slot);
        if !root_background_source.use_body_background_properties {
            return Some(BackgroundPaintSource {
                layers_style_if_live: Some(style),
                layer_image_facts_owner: slot,
                background_color: own_color,
                background_color_clip,
                background_rect,
                border_radii,
                image_rendering: style.image_rendering(),
                is_root_element: true,
            });
        }
        let body_style = layout_arena.node_style_if_live(root_background_source.body_layout_node);
        let background_color = if own_color.alpha() != 0 {
            own_color
        } else {
            body_style.map_or(libgfx_rust::Color(0), |body_style| {
                libgfx_rust::Color(body_style.background_color())
            })
        };
        // If the body's background was propagated to the root element, use the body's image-rendering value.
        let image_rendering = body_style.map_or(css_enums::image_rendering::AUTO, ComputedValuesView::image_rendering);
        return Some(BackgroundPaintSource {
            layers_style_if_live: body_style,
            layer_image_facts_owner: root_background_source.body_layout_node,
            background_color,
            background_color_clip,
            background_rect,
            border_radii,
            image_rendering,
            is_root_element: true,
        });
    }

    // HACK: If the Box has a border, use the bordered_rect to paint the background.
    //       This way if we have a border-radius there will be no gap between the filling and actual border.
    // In the collapsing borders model the used borders of a table or cell come from border conflict resolution, not
    // from its own style, and the border box is where its background belongs: "the border-box of the table includes
    // half of the table border", and a cell's box likewise includes its half of the collapsed borders.
    // https://www.w3.org/TR/CSS22/tables.html#collapsing-borders
    let background_rect =
        if style_queries::has_css_borders(style) || committed_uses_collapsing_borders_model(layout_arena, slot) {
            absolute_border_box_rect(layout_arena, slot)
        } else {
            absolute_padding_box_rect(layout_arena, slot)
        };
    Some(BackgroundPaintSource {
        layers_style_if_live: Some(style),
        layer_image_facts_owner: slot,
        background_color: own_color,
        background_color_clip,
        background_rect,
        border_radii,
        image_rendering: style.image_rendering(),
        is_root_element: false,
    })
}

fn cycled<'b>(list: &[&'b StyleValueData], index: usize) -> &'b StyleValueData {
    list[index % list.len()]
}

fn keyword_of(value: &StyleValueData) -> u16 {
    let StyleValueData::Keyword { keyword } = value else {
        unreachable!("computed keyword longhand holds a non-keyword value");
    };
    *keyword
}

fn edge_offset(value: &StyleValueData) -> LengthPercentageRef<'_> {
    let StyleValueData::Edge { offset, .. } = value else {
        unreachable!("computed position component is an edge value");
    };
    LengthPercentageRef::over(offset.data())
}

fn length_percentage_or_auto(value: &StyleValueData) -> Option<LengthPercentageRef<'_>> {
    match value {
        StyleValueData::Keyword { .. } => None,
        other => Some(LengthPercentageRef::over(other)),
    }
}

fn computed_layer_size(size_item: &StyleValueData) -> ComputedLayerSize<'_> {
    use css_enums::keyword::{CONTAIN, COVER};
    match size_item {
        StyleValueData::Keyword { keyword } if *keyword == CONTAIN => ComputedLayerSize::Contain,
        StyleValueData::Keyword { keyword } if *keyword == COVER => ComputedLayerSize::Cover,
        StyleValueData::BackgroundSize(background_size_payload) => {
            let BackgroundSizePayload { size_x, size_y } = &**background_size_payload;
            ComputedLayerSize::LengthPercentage {
                x: length_percentage_or_auto(size_x.data()),
                y: length_percentage_or_auto(size_y.data()),
            }
        }
        _ => unreachable!("computed background-size holds an unknown value"),
    }
}

fn layer_image_source(
    image_item: &StyleValueData,
    facts_owner: NodeSlotId,
    list: FfiLayerImageList,
    computed_index: u32,
) -> Option<LayerImageSource<'_>> {
    style_queries::is_abstract_image(image_item).then_some(LayerImageSource {
        value: image_item,
        facts_owner,
        list,
        computed_index,
        selected_image_value: None,
    })
}

fn maximum_image_alpha(style: ComputedValuesView<'_>, image: &StyleValueData) -> u8 {
    let stops = match image {
        StyleValueData::LinearGradient(gradient) => &gradient.color_stop_list,
        StyleValueData::RadialGradient(gradient) => &gradient.color_stop_list,
        StyleValueData::ConicGradient(gradient) => &gradient.color_stop_list,
        StyleValueData::ImageSet(set) => {
            return set
                .options
                .as_slice()
                .iter()
                .map(|option| maximum_image_alpha(style, option.values()[0].data()))
                .max()
                .unwrap_or(0);
        }
        _ => return 255,
    };
    let input = crate::css::color_resolution::ColorResolutionInput::for_style(style);
    stops
        .as_slice()
        .iter()
        .map(|stop| crate::css::color_resolution::to_color(stop.color_value(), &input).map_or(255, |color| color.a))
        .max()
        .unwrap_or(0)
}

fn light_over_black(color: Color) -> bool {
    !canvas_is_already_dark(Color::from_rgb(0, 0, 0).blend(color))
}

pub(crate) fn sampled_image_clip(style: ComputedValuesView<'_>, opacity: f32) -> Option<u8> {
    use css_enums::background_box;
    let white = Color::from_rgb(255, 255, 255);
    if !style_queries::background_layers_have_image(style) || !light_over_black(white.with_opacity(opacity)) {
        return None;
    }
    let background = style.background();
    let images = style_queries::comma_items(style_queries::handle_value(&background.background_image)?);
    let clips = style_queries::comma_items(style_queries::handle_value(&background.background_clip)?);
    let boxes = [
        background_box::BORDER_BOX,
        background_box::PADDING_BOX,
        background_box::CONTENT_BOX,
    ];
    let mut alpha = [0.0; 3];
    for (index, image) in images.iter().enumerate() {
        if !style_queries::is_abstract_image(image) {
            continue;
        }
        let clip = css_enums::keyword_to_background_box(keyword_of(cycled(&clips, index)))?;
        let Some(first) = boxes.iter().position(|&area| area == clip) else {
            continue;
        };
        let layer = f32::from(maximum_image_alpha(style, image)) / 255.0;
        for coverage in &mut alpha[first..] {
            *coverage += (1.0 - *coverage) * layer;
        }
    }
    boxes
        .into_iter()
        .zip(alpha)
        .find_map(|(clip, alpha)| light_over_black(white.with_opacity(alpha * opacity)).then_some(clip))
}

type OverflowClips = FastMap<(NodeSlotId, NodeSlotId), u64>;

// Sample the initial containing block so scrolling can't change the decision. Stagger the points in the 8x8 grid
// so a horizontal or vertical edge crosses one sample at a time, instead of a whole row or column.
#[derive(Clone)]
struct BackgroundSamples {
    points: Rc<[CssPixelPoint; 64]>,
    viewport: CssPixelRect,
    clip: u64,
    opacity: f32,
    transform_root: NodeSlotId,
}

impl BackgroundSamples {
    fn new(viewport: CssPixelRect) -> Self {
        let points = std::array::from_fn(|index| {
            let (row, column) = (index / 8, index % 8);
            let x = viewport.x + viewport.width.scaled(((column * 8 + row) as f64 + 0.5) / 64.0);
            let y = viewport.y + viewport.height.scaled(((row * 8 + 7 - column) as f64 + 0.5) / 64.0);
            CssPixelPoint::new(x, y)
        });
        Self {
            points: Rc::new(points),
            viewport,
            clip: u64::MAX,
            opacity: 1.0,
            transform_root: NodeSlotId::INVALID,
        }
    }

    fn matching(&self, mut remaining: u64, contains: impl Fn(CssPixelPoint) -> bool) -> u64 {
        let mut samples = 0;
        while remaining != 0 {
            let index = remaining.trailing_zeros();
            remaining &= remaining - 1;
            if contains(self.points[index as usize]) {
                samples |= 1 << index;
            }
        }
        samples
    }

    fn inside(&self, rect: CssPixelRect, radii: BorderRadii, mask: u64) -> u64 {
        if self.transform_root.is_invalid() {
            if !rect.intersects(self.viewport) {
                return 0;
            }
            if rect.contains_rect(self.viewport) && !radii.has_any_radius() {
                return mask;
            }
        }
        self.matching(mask, |point| radii.contains(point, rect))
    }

    fn overflow_clip_mask(&self, arena: &impl PaintRead, id: NodeSlotId, clips: &mut OverflowClips) -> u64 {
        if id == self.transform_root {
            return u64::MAX;
        }
        let mut pending = SmallVec::<[NodeSlotId; 8]>::new();
        let mut container = arena.node_containing_block_if_live(id);
        let mut mask = u64::MAX;
        while let Some(block) = container.filter(|slot| arena.paintable_row_is_populated(*slot)) {
            if let Some(&cached) = clips.get(&(self.transform_root, block)) {
                mask = cached;
                break;
            }
            pending.push(block);
            if block == self.transform_root {
                break;
            }
            container = arena.node_containing_block_if_live(block);
        }
        for block in pending.into_iter().rev() {
            if mask != 0
                && let Some((rect, radii)) = crate::painting::visual_context::node_values::overflow_clip(arena, block)
            {
                mask = self.inside(rect, radii, mask);
            }
            clips.insert((self.transform_root, block), mask);
        }
        mask
    }

    fn enter(
        &mut self,
        arena: &impl PaintRead,
        id: NodeSlotId,
        style: ComputedValuesView<'_>,
        clips: &mut OverflowClips,
    ) -> Option<()> {
        use crate::css::style::style_value_is_none;
        use crate::painting::visual_context::{basic_shapes, node_values};
        let effects = style.effects();
        if effects.mix_blend_mode != css_enums::mix_blend_mode::NORMAL
            || !style_value_is_none(style.mask().mask_image.data())
            || !style_value_is_none(style.mask().mask_border_source.data())
        {
            return None;
        }
        self.opacity *= effects.opacity * crate::painting::css_filter::background_opacity(&effects.filter)?;
        if self.opacity == 0.0 {
            return None;
        }
        if style_queries::has_css_transform(arena, id, style) {
            let (transform, _) = node_values::compute_transform(arena, id, 1.0)?;
            let matrix = transform.matrix_including_origin();
            if !matrix.is_2d_affine() {
                return None;
            }
            let inverse = matrix.extract_2d_affine().inverse()?;
            self.clip &= self.overflow_clip_mask(arena, id, clips);
            self.transform_root = id;
            if !inverse.is_identity() {
                for point in Rc::make_mut(&mut self.points) {
                    let mapped = inverse.map_point(FloatPoint {
                        x: point.x.to_float(),
                        y: point.y.to_float(),
                    });
                    *point = CssPixelPoint::new(
                        CssPixels::nearest_value_for_f32(mapped.x),
                        CssPixels::nearest_value_for_f32(mapped.y),
                    );
                }
            }
        }
        if let Some(clip) = node_values::compute_css_clip_data(arena, id, 1.0) {
            self.clip = self.matching(self.clip, |point| {
                clip.rect.contains_point(FloatPoint {
                    x: point.x.to_float(),
                    y: point.y.to_float(),
                })
            });
        }
        if style_queries::clip_path_has_value(style.mask()) {
            let (path, _, rule) = basic_shapes::compute_basic_shape_clip_path_data(arena, id, 1.0)?;
            self.clip = self.matching(self.clip, |point| {
                path.contains(point.x.to_float(), point.y.to_float(), rule)
            });
        }
        (self.clip != 0).then_some(())
    }

    fn background(
        &self,
        arena: &impl PaintRead,
        id: NodeSlotId,
        style: ComputedValuesView<'_>,
        clips: &mut OverflowClips,
    ) -> (u64, u64) {
        use crate::painting::paintable_geometry::first_fragment_border_box_rect;
        let color = Color(style.background_color()).with_opacity(self.opacity);
        let image_clip = sampled_image_clip(style, self.opacity);
        if color.alpha() == 0 && image_clip.is_none() {
            return (0, 0);
        }
        let dark = canvas_is_already_dark(Color::from_rgb(255, 255, 255).blend(color));
        let light = light_over_black(color);
        if !dark && !light && image_clip.is_none() {
            return (0, 0);
        }
        let border_box = BackgroundBox {
            rect: first_fragment_border_box_rect(arena, id),
            radii: border_radii_data(style, arena, id),
        };
        let padding = committed_padding(arena, id);
        let border = committed_border_box_edges(arena, id);
        let samples = |clip| {
            let area = background_box_for(clip, border_box, padding, border);
            self.inside(area.rect, area.radii, self.clip)
        };
        let color_clip = style.background().background_color_clip;
        let color = if (!dark && !light) || color_clip == css_enums::background_box::TEXT {
            0
        } else {
            samples(color_clip)
        };
        let images = match image_clip {
            Some(clip) if clip == color_clip && (dark || light) => color,
            Some(clip) => samples(clip),
            None => 0,
        };
        let visible = color | images;
        if visible == 0 {
            return (0, 0);
        }
        let visible = visible & self.overflow_clip_mask(arena, id, clips);
        (visible, if dark { visible & !images } else { 0 })
    }
}

pub(crate) struct BackgroundSampleTree {
    root: NodeSlotId,
    viewport: CssPixelRect,
    geometry_epoch: u64,
    version: RowsVersion,
    canvas: u64,
    dark_samples: u64,
    rows: Vec<(NodeSlotId, usize)>,
}

impl BackgroundSampleTree {
    fn covers_sample(arena: &impl PaintRead, id: NodeSlotId, samples: &BackgroundSamples) -> bool {
        use crate::painting::paintable_geometry::first_fragment_border_box_rect;
        let rect = first_fragment_border_box_rect(arena, id);
        rect.intersects(samples.viewport) && samples.points.iter().any(|point| rect.contains_point(*point))
    }

    fn collect(arena: &impl PaintRead, root: NodeSlotId, samples: &BackgroundSamples) -> Vec<(NodeSlotId, usize)> {
        use crate::layout::node_data::NodeKind;
        use crate::layout::node_facts::{NodeShape, kind_is_box};
        use crate::painting::paint_read::PaintRow;

        let mut rows = Vec::new();
        let Some(first) = arena.node_first_child_if_live(root) else {
            return rows;
        };
        let mut pending = vec![(first, 0, false)];
        let mut path = Vec::new();
        let mut kept = 0;
        while let Some((id, depth, transformed)) = pending.pop() {
            let Some(row) = arena.node(id) else { continue };
            if !row.next_sibling().is_invalid() {
                pending.push((row.next_sibling(), depth, transformed));
            }
            let is_box = kind_is_box(row.kind());
            if !is_box && row.kind() != NodeKind::InlineNode {
                continue;
            }
            path.truncate(depth);
            kept = kept.min(depth);
            path.push((id, depth));
            let transformed = transformed
                || row
                    .style()
                    .is_some_and(|style| style_queries::has_css_transform(arena, id, style));
            if is_box
                && arena.paintable_row_is_populated(id)
                && (transformed || Self::covers_sample(arena, id, samples))
            {
                rows.extend_from_slice(&path[kept..]);
                kept = path.len();
            }
            if !row.first_child().is_invalid() {
                pending.push((row.first_child(), depth + 1, transformed));
            }
        }
        rows
    }
}

#[derive(Default)]
struct SampledBackground {
    visible: u64,
    dark: u64,
    order: i32,
    stack_level: (i32, bool),
    paint_parent: usize,
    children: SmallVec<[usize; 1]>,
}

impl SampledBackground {
    fn group_in_order_modified_document_order(backgrounds: &mut [Self]) {
        let mut pending = vec![0];
        while let Some(index) = pending.pop() {
            let mut children = std::mem::take(&mut backgrounds[index].children);
            children.sort_by_key(|&child| backgrounds[child].order);
            pending.extend(children.into_iter().rev());
            if index != 0 {
                let parent = backgrounds[index].paint_parent;
                backgrounds[parent].children.push(index);
            }
        }
    }

    fn resolve(backgrounds: &mut [Self]) -> u64 {
        Self::group_in_order_modified_document_order(backgrounds);
        for index in (0..backgrounds.len()).rev() {
            let mut children = std::mem::take(&mut backgrounds[index].children);
            children.sort_by_key(|&child| backgrounds[child].stack_level);
            for child in children {
                let visible = backgrounds[child].visible;
                backgrounds[index].visible |= visible;
                backgrounds[index].dark = (backgrounds[index].dark & !visible) | backgrounds[child].dark;
            }
        }
        backgrounds[0].dark
    }
}

pub(crate) fn dark_background_samples(
    arena: &crate::painting::paint_read::PaintSource<'_>,
    version: RowsVersion,
    cache: &mut Option<BackgroundSampleTree>,
    root: NodeSlotId,
    viewport: CssPixelRect,
    canvas: u64,
    canvas_sources: [NodeSlotId; 2],
) -> u64 {
    use crate::layout::node_facts::kind_is_box;
    let (geometry_epoch, changed_leaf) = arena.background_geometry();
    let initial = BackgroundSamples::new(viewport);
    let still_outside = |tree: &BackgroundSampleTree| {
        geometry_epoch == tree.geometry_epoch + 1
            && changed_leaf.is_some_and(|leaf| {
                !BackgroundSampleTree::covers_sample(arena, leaf, &initial)
                    && !tree.rows.iter().any(|&(id, _)| id == leaf)
            })
    };
    let tree = match cache {
        Some(tree)
            if tree.root == root
                && tree.viewport == viewport
                && tree.version.has_population_of(version)
                && (tree.geometry_epoch == geometry_epoch || still_outside(tree)) =>
        {
            tree.geometry_epoch = geometry_epoch;
            if tree.canvas == canvas && tree.version.has_styles_of(version) {
                return tree.dark_samples;
            }
            tree.version = version;
            tree.canvas = canvas;
            tree
        }
        _ => cache.insert(BackgroundSampleTree {
            root,
            viewport,
            geometry_epoch,
            version,
            canvas,
            dark_samples: canvas,
            rows: BackgroundSampleTree::collect(arena, root, &initial),
        }),
    };
    let mut backgrounds = Vec::with_capacity(tree.rows.len() + 1);
    backgrounds.push(SampledBackground {
        dark: canvas,
        ..Default::default()
    });
    let mut clips = OverflowClips::default();
    let mut stack = vec![(initial, 0, 0, 0)];
    for &(id, depth) in &tree.rows {
        stack.truncate(depth + 1);
        let Some((mut samples, parent, mut group, mut context)) = stack.get(depth).cloned() else {
            continue;
        };
        let mut background = SampledBackground::default();
        if let Some(style) = arena.node_style_if_live(id)
            && arena.paintable_row_is_populated(id)
        {
            if samples.enter(arena, id, style, &mut clips).is_none() {
                continue;
            }
            if !canvas_sources.contains(&id)
                && arena.node_kind_if_live(id).is_some_and(kind_is_box)
                && style.visibility() == css_enums::visibility::VISIBLE
            {
                (background.visible, background.dark) = samples.background(arena, id, style, &mut clips);
            }
        }
        let index = backgrounds.len();
        let establishes_context = style_queries::establishes_stacking_context(arena, id);
        let starts_group = establishes_context || style_queries::is_positioned(arena, id);
        background.order = crate::painting::paint_order::order_for_painting(arena, id);
        background.stack_level = (style_queries::effective_z_index(arena, id).unwrap_or(0), starts_group);
        background.paint_parent = if starts_group { context } else { group };
        if starts_group {
            group = index;
        }
        if establishes_context {
            context = index;
        }
        backgrounds[parent].children.push(index);
        backgrounds.push(background);
        stack.push((samples, index, group, context));
    }
    let dark_samples = SampledBackground::resolve(&mut backgrounds);
    tree.dark_samples = dark_samples;
    dark_samples
}

fn computed_background_layers(style: ComputedValuesView<'_>, facts_owner: NodeSlotId) -> Vec<ComputedLayer<'_>> {
    // Without images only the background color is painted. Its clip is resolved
    // separately, so none of the image-layer properties need to be expanded.
    if !style_queries::background_layers_have_image(style) {
        return Vec::new();
    }
    let background = style.background();
    let items = |handle| {
        style_queries::handle_value(handle)
            .map(style_queries::comma_items)
            .unwrap_or_default()
    };
    let image_items = items(&background.background_image);
    let attachment_items = items(&background.background_attachment);
    let blend_mode_items = items(&background.background_blend_mode);
    let clip_items = items(&background.background_clip);
    let origin_items = items(&background.background_origin);
    let position_x_items = items(&background.background_position_x);
    let position_y_items = items(&background.background_position_y);
    let repeat_items = items(&background.background_repeat);
    let size_items = items(&background.background_size);

    let mut layers = Vec::with_capacity(image_items.len());
    for (index, image_item) in image_items.iter().enumerate() {
        let StyleValueData::RepeatStyle { repeat_x, repeat_y } = cycled(&repeat_items, index) else {
            unreachable!("computed background-repeat holds a repeat-style value");
        };
        layers.push(ComputedLayer {
            image: layer_image_source(image_item, facts_owner, FfiLayerImageList::Background, index as u32),
            attachment: css_enums::keyword_to_background_attachment(keyword_of(cycled(&attachment_items, index)))
                .expect("computed background-attachment holds an attachment keyword"),
            blend_mode: css_enums::keyword_to_mix_blend_mode(keyword_of(cycled(&blend_mode_items, index)))
                .expect("computed background-blend-mode holds a blend keyword"),
            clip: css_enums::keyword_to_background_box(keyword_of(cycled(&clip_items, index)))
                .expect("computed background-clip holds a box keyword"),
            clip_follows_corners: true,
            origin: css_enums::keyword_to_background_box(keyword_of(cycled(&origin_items, index)))
                .expect("computed background-origin holds a box keyword"),
            position_x: edge_offset(cycled(&position_x_items, index)),
            position_y: edge_offset(cycled(&position_y_items, index)),
            repeat_x: *repeat_x,
            repeat_y: *repeat_y,
            size: computed_layer_size(cycled(&size_items, index)),
            mask_composite: css_enums::compositing_operator::ADD,
            mask_luminance: false,
            mask_mode_matches_source: false,
            names_svg_mask: false,
        });
    }
    layers
}

pub(crate) fn background_color_can_be_compositor_animated(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    root_background_source: RootBackgroundSource,
) -> bool {
    if style_queries::node_is_root_element(layout_arena, slot)
        || body_background_is_propagated_to_root(layout_arena, slot, root_background_source)
    {
        return false;
    }
    let Some(source) = background_paint_source_from_style_and_geometry(layout_arena, slot, root_background_source)
    else {
        return false;
    };
    if source.background_color_clip == css_enums::background_box::TEXT {
        return false;
    }
    !source.layers_style_if_live.is_some_and(|style| {
        computed_background_layers(style, source.layer_image_facts_owner)
            .iter()
            .any(|layer| layer.image.is_some() && layer.blend_mode != css_enums::mix_blend_mode::NORMAL)
    })
}

fn computed_mask_layers(style: ComputedValuesView<'_>, facts_owner: NodeSlotId) -> Vec<ComputedLayer<'_>> {
    use css_enums::mix_blend_mode;
    let mask = style.mask();
    let items = |handle| {
        style_queries::handle_value(handle)
            .map(style_queries::comma_items)
            .unwrap_or_default()
    };
    let image_items = items(&mask.mask_image);
    let clip_items = items(&mask.mask_clip);
    let composite_items = items(&mask.mask_composite);
    let origin_items = items(&mask.mask_origin);
    let position_items = items(&mask.mask_position);
    let repeat_items = items(&mask.mask_repeat);
    let size_items = items(&mask.mask_size);
    let mode_items = items(&mask.mask_mode);
    let names_svg_masks = style_queries::is_multi_layer_mask_with_url(mask);

    let mut layers = Vec::with_capacity(image_items.len());
    for (index, image_item) in image_items.iter().enumerate() {
        let StyleValueData::RepeatStyle { repeat_x, repeat_y } = cycled(&repeat_items, index) else {
            unreachable!("computed mask-repeat holds a repeat-style value");
        };
        let StyleValueData::Position(position_payload) = cycled(&position_items, index) else {
            unreachable!("computed mask-position holds a position value");
        };
        let PositionPayload { edge_x, edge_y } = &**position_payload;
        let clip_keyword = keyword_of(cycled(&clip_items, index));
        let clip = css_enums::keyword_to_background_box(clip_keyword).unwrap_or(css_enums::background_box::BORDER_BOX);
        let origin = css_enums::keyword_to_background_box(keyword_of(cycled(&origin_items, index)))
            .unwrap_or(css_enums::background_box::BORDER_BOX);
        layers.push(ComputedLayer {
            image: layer_image_source(image_item, facts_owner, FfiLayerImageList::Mask, index as u32),
            attachment: css_enums::background_attachment::SCROLL,
            blend_mode: mix_blend_mode::NORMAL,
            clip,
            clip_follows_corners: clip_keyword != css_enums::keyword::NO_CLIP,
            origin,
            position_x: edge_offset(edge_x.data()),
            position_y: edge_offset(edge_y.data()),
            repeat_x: *repeat_x,
            repeat_y: *repeat_y,
            size: computed_layer_size(cycled(&size_items, index)),
            mask_composite: css_enums::keyword_to_compositing_operator(keyword_of(cycled(&composite_items, index)))
                .expect("computed mask-composite holds a compositing keyword"),
            // https://drafts.fxtf.org/css-masking-1/#the-mask-mode
            // match-source: If the <mask-reference> of the mask-image property is of type <image>, the alpha values
            // of the mask layer image should be used as the mask values.
            mask_luminance: keyword_of(cycled(&mode_items, index)) == css_enums::keyword::LUMINANCE,
            mask_mode_matches_source: keyword_of(cycled(&mode_items, index)) == css_enums::keyword::MATCH_SOURCE,
            names_svg_mask: names_svg_masks && matches!(image_item, StyleValueData::Url { .. }),
        });
    }
    layers
}

#[derive(Clone, Copy)]
enum LayerType {
    Background,
    Mask,
}

/// Mirrors `resolve_layers()` in BackgroundPainting.cpp.
/// https://drafts.fxtf.org/css-masking-1/#the-mask-image
#[allow(clippy::too_many_arguments)]
fn resolve_layers<'a, O: Observer>(
    recorder: &PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    layers: Vec<ComputedLayer<'a>>,
    background_color: libgfx_rust::Color,
    background_color_clip: u8,
    border_rect: CssPixelRect,
    border_radii: crate::painting::border_radii::BorderRadii,
    edges: Option<(FfiPixelBox, FfiPixelBox)>,
    layer_type: LayerType,
    zoom: f32,
) -> ResolvedBackground<'a> {
    use css_enums::{background_attachment, repetition};
    let border_box = BackgroundBox {
        rect: border_rect,
        radii: border_radii,
    };
    // The padding box and content box are inset from the border box by the border widths that the border box
    // includes: half of each collapsed border in the collapsing borders model.
    let (padding, border) = edges.unwrap_or_else(|| {
        (
            committed_padding(recorder.source, paintable),
            committed_border_box_edges(recorder.source, paintable),
        )
    });
    let color_box = background_box_for(background_color_clip, border_box, padding, border);

    let mut resolved_layers: Vec<ResolvedBackgroundLayer<'a>> = Vec::new();
    // A value of none counts as a transparent black image layer.
    // A mask reference that is an empty image (zero width or zero height), that fails to download, is not a reference
    // to an mask element, is non-existent, or that cannot be displayed (e.g. because it is not in a supported image
    // format) still counts as an image layer of transparent black.
    for (layer_index, layer) in layers.into_iter().enumerate() {
        let is_mask = matches!(layer_type, LayerType::Mask);
        let blend_mode = mix_blend_mode_to_compositing_and_blending_operator(layer.blend_mode);
        let mask_composite = is_mask.then(|| mask_composite_to_compositing_and_blending_operator(layer.mask_composite));
        let transparent_mask_layer = |resolved_layers: &mut Vec<ResolvedBackgroundLayer<'a>>| {
            if !is_mask {
                return;
            }
            resolved_layers.push(ResolvedBackgroundLayer {
                image: None,
                attachment: 0,
                clip: layer.clip,
                clip_follows_corners: layer.clip_follows_corners,
                position_x: CssPixels::from_raw(0),
                position_y: CssPixels::from_raw(0),
                background_positioning_area: CssPixelRect::default(),
                image_rect: CssPixelRect::default(),
                repeat_x: repetition::NO_REPEAT,
                repeat_y: repetition::NO_REPEAT,
                compositing_and_blending_operator: blend_mode,
                mask_composite,
                mask_luminance: false,
                svg_mask: None,
            });
        };

        let Some(mut image) = layer.image else {
            // https://drafts.fxtf.org/css-masking-1/#the-mask-image
            // A <mask-source> is a reference to a mask element, which paints as the mask layer image.
            if let Some(index) = layer.names_svg_mask.then_some(layer_index)
                && let Some(mask_box) =
                    crate::painting::svg_masking::css_mask_layer_box(recorder.source, paintable, index)
            {
                // https://drafts.fxtf.org/css-masking-1/#the-mask-mode
                // match-source: If the <mask-reference> of the mask-image property is of type <mask-source>, the value
                // specified by the referenced mask element's mask-type property must be used.
                let mask_luminance = layer.mask_luminance
                    || (layer.mask_mode_matches_source
                        && matches!(
                            crate::painting::svg_masking::mask_type_kind(recorder.source, mask_box),
                            libgfx_rust::MaskKind::Luminance
                        ));
                resolved_layers.push(ResolvedBackgroundLayer {
                    image: None,
                    attachment: 0,
                    clip: layer.clip,
                    clip_follows_corners: layer.clip_follows_corners,
                    position_x: CssPixels::from_raw(0),
                    position_y: CssPixels::from_raw(0),
                    background_positioning_area: CssPixelRect::default(),
                    image_rect: CssPixelRect::default(),
                    repeat_x: repetition::NO_REPEAT,
                    repeat_y: repetition::NO_REPEAT,
                    compositing_and_blending_operator: blend_mode,
                    mask_composite,
                    mask_luminance,
                    svg_mask: Some(mask_box),
                });
                continue;
            }
            transparent_mask_layer(&mut resolved_layers);
            continue;
        };
        let mut intrinsics = layer_image_intrinsics(recorder, &image);
        // https://drafts.csswg.org/css-viewport/#zoom-property
        // It also multiplies the natural size of [...] background images [...] by the used value of 'zoom'.
        if zoom != 1.0 {
            let zoomed = |size: Option<CssPixels>| size.map(|size| size.scaled(f64::from(zoom)));
            intrinsics.natural.width = zoomed(intrinsics.natural.width);
            intrinsics.natural.height = zoomed(intrinsics.natural.height);
        }
        image.selected_image_value = intrinsics.selected_image_value;
        if !intrinsics.is_paintable {
            transparent_mask_layer(&mut resolved_layers);
            continue;
        }

        let mut background_positioning_area = background_box_for(layer.origin, border_box, padding, border).rect;

        // https://drafts.csswg.org/css-backgrounds-3/#valdef-background-attachment-local
        // If the element has a scrolling mechanism, the background scrolls with the element's contents, and the
        // background painting area and background positioning area are relative to the scrollable area of the element
        // rather than to the border framing them.
        // NB: The origin box keeps its insets from the padding box, which the scrollable area extends.
        if layer.attachment == background_attachment::LOCAL
            && recorder.source.node_kind_if_live(paintable) != Some(crate::layout::node_data::NodeKind::Viewport)
            && crate::painting::style_queries::is_scroll_container(recorder.source, paintable)
            && let Some(scrollable_area) =
                crate::painting::paintable_geometry::scrollable_overflow_rect(recorder.source, paintable)
        {
            let padding_box =
                background_box_for(css_enums::background_box::PADDING_BOX, border_box, padding, border).rect;
            background_positioning_area = CssPixelRect::new(
                scrollable_area.x + (background_positioning_area.x - padding_box.x),
                scrollable_area.y + (background_positioning_area.y - padding_box.y),
                scrollable_area.width + (background_positioning_area.width - padding_box.width),
                scrollable_area.height + (background_positioning_area.height - padding_box.height),
            );
        }

        // https://drafts.csswg.org/css-backgrounds-3/#background-origin
        // If the background-attachment value for this layer is fixed, then this property has no effect: in this case
        // the background positioning area is the initial containing block.
        if layer.attachment == background_attachment::FIXED
            && background_has_fixed_attachment(
                recorder.source,
                recorder.inputs.uncaptured.root_background_source,
                paintable,
            )
        {
            background_positioning_area = CssPixelRect::from_location_and_size(
                crate::css::css_pixels::CssPixelPoint::default(),
                recorder.inputs.css_viewport_rect.size(),
            );
        }

        let mut specified_width = None;
        let mut specified_height = None;
        if let ComputedLayerSize::LengthPercentage { x, y } = &layer.size {
            if let Some(x) = x {
                specified_width = Some(x.to_px(background_positioning_area.width));
            }
            if let Some(y) = y {
                specified_height = Some(y.to_px(background_positioning_area.height));
            }
        }
        let concrete_image_size = run_default_sizing_algorithm(
            specified_width,
            specified_height,
            &intrinsics.natural,
            background_positioning_area.size(),
        );

        // If the image has no size, there's nothing to paint.
        if concrete_image_size.is_empty() {
            transparent_mask_layer(&mut resolved_layers);
            continue;
        }

        // Size
        let mut image_rect_size = match &layer.size {
            ComputedLayerSize::Contain => {
                let max_width_ratio =
                    background_positioning_area.width.to_double() / concrete_image_size.width.to_double();
                let max_height_ratio =
                    background_positioning_area.height.to_double() / concrete_image_size.height.to_double();
                let ratio = max_width_ratio.min(max_height_ratio);
                CssPixelSize::new(
                    concrete_image_size.width.scaled(ratio),
                    concrete_image_size.height.scaled(ratio),
                )
            }
            ComputedLayerSize::Cover => {
                let max_width_ratio =
                    background_positioning_area.width.to_double() / concrete_image_size.width.to_double();
                let max_height_ratio =
                    background_positioning_area.height.to_double() / concrete_image_size.height.to_double();
                let ratio = max_width_ratio.max(max_height_ratio);
                CssPixelSize::new(
                    concrete_image_size.width.scaled(ratio),
                    concrete_image_size.height.scaled(ratio),
                )
            }
            ComputedLayerSize::LengthPercentage { .. } => concrete_image_size,
        };

        // If after sizing we have a 0px image, we're done. Attempting to paint this would be an infinite loop.
        if image_rect_size.is_empty() {
            transparent_mask_layer(&mut resolved_layers);
            continue;
        }

        // If background-repeat is round for one (or both) dimensions, there is a second step.
        // The UA must scale the image in that dimension (or both dimensions) so that it fits a
        // whole number of times in the background positioning area.
        if layer.repeat_x == repetition::ROUND || layer.repeat_y == repetition::ROUND {
            // If X ≠ 0 is the width of the image after step one and W is the width of the
            // background positioning area, then the rounded width X' = W / round(W / X)
            // where round() is a function that returns the nearest natural number
            // (integer greater than zero).
            let round_to_natural = |value: CssPixels| {
                let rounded = value.round();
                if rounded <= CssPixels::from_raw(0) {
                    return CssPixels::from_integer(1);
                }
                rounded
            };

            if layer.repeat_x == repetition::ROUND {
                image_rect_size.width = background_positioning_area.width.div_as_fraction(round_to_natural(
                    background_positioning_area.width.div_as_fraction(image_rect_size.width),
                ));
            }
            if layer.repeat_y == repetition::ROUND {
                image_rect_size.height = background_positioning_area.height.div_as_fraction(round_to_natural(
                    background_positioning_area
                        .height
                        .div_as_fraction(image_rect_size.height),
                ));
            }

            // If background-repeat is round for one dimension only and if background-size is auto
            // for the other dimension, then there is a third step: that other dimension is scaled
            // so that the original aspect ratio is restored.
            if layer.repeat_x != layer.repeat_y {
                let (size_x_is_auto, size_y_is_auto) = match &layer.size {
                    ComputedLayerSize::LengthPercentage { x, y } => (x.is_none(), y.is_none()),
                    _ => (false, false),
                };
                if size_x_is_auto {
                    image_rect_size.width =
                        image_rect_size
                            .height
                            .mul_by_fraction(crate::css::css_pixels::CssPixelFraction::ratio_of(
                                concrete_image_size.width,
                                concrete_image_size.height,
                            ));
                }
                if size_y_is_auto {
                    image_rect_size.height =
                        image_rect_size
                            .width
                            .mul_by_fraction(crate::css::css_pixels::CssPixelFraction::ratio_of(
                                concrete_image_size.height,
                                concrete_image_size.width,
                            ));
                }
            }
        }

        // If after round adjustments we have a 0px image, we're done.
        if image_rect_size.is_empty() {
            transparent_mask_layer(&mut resolved_layers);
            continue;
        }

        let space_x = background_positioning_area.width - image_rect_size.width;
        let space_y = background_positioning_area.height - image_rect_size.height;

        let position_x = layer.position_x.to_px(space_x);
        let position_y = layer.position_y.to_px(space_y);

        resolved_layers.push(ResolvedBackgroundLayer {
            image: Some(image),
            attachment: layer.attachment,
            clip: layer.clip,
            clip_follows_corners: layer.clip_follows_corners,
            position_x,
            position_y,
            background_positioning_area,
            image_rect: CssPixelRect::from_location_and_size(
                crate::css::css_pixels::CssPixelPoint::default(),
                image_rect_size,
            ),
            repeat_x: layer.repeat_x,
            repeat_y: layer.repeat_y,
            compositing_and_blending_operator: blend_mode,
            mask_composite,
            mask_luminance: layer.mask_luminance,
            svg_mask: None,
        });
    }

    ResolvedBackground {
        color_box,
        padding,
        border,
        layers: resolved_layers,
        color_clips_to_text: background_color_clip == css_enums::background_box::TEXT,
        background_rect: border_rect,
        color: background_color,
    }
}

struct LayerImageIntrinsics<'a> {
    is_paintable: bool,
    natural: SizeWithAspectRatio,
    selected_image_value: Option<&'a StyleValueData>,
}

pub(crate) fn committed_layer_image_paint_facts<O: Observer>(
    recorder: &PaintRecorder<'_, O>,
    image: &LayerImageSource<'_>,
) -> crate::painting::layer_image_paint_facts::LayerImagePaintFacts {
    recorder
        .source
        .layer_image_paint_facts(image.facts_owner, image.list, image.computed_index)
        .unwrap_or_default()
}

fn layer_image_intrinsics<'a, O: Observer>(
    recorder: &PaintRecorder<'_, O>,
    image: &LayerImageSource<'a>,
) -> LayerImageIntrinsics<'a> {
    match image.value {
        StyleValueData::LinearGradient { .. }
        | StyleValueData::ConicGradient { .. }
        | StyleValueData::RadialGradient { .. } => LayerImageIntrinsics {
            is_paintable: true,
            natural: SizeWithAspectRatio {
                width: None,
                height: None,
                aspect_ratio: None,
            },
            selected_image_value: None,
        },
        _ => {
            let facts = committed_layer_image_paint_facts(recorder, image);
            let selected_image_value = match (image.value, facts.image_set_selected_option_index) {
                (StyleValueData::ImageSet(image_set_payload_1), Some(option_index)) => {
                    let ImageSetPayload { options } = &**image_set_payload_1;
                    options
                        .as_slice()
                        .get(option_index as usize)
                        .map(|option| option.values()[0].data())
                }
                _ => None,
            };
            LayerImageIntrinsics {
                is_paintable: facts.is_paintable,
                natural: facts.natural,
                selected_image_value,
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_background_layers<'a, O: Observer>(
    recorder: &PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    style: ComputedValuesView<'a>,
    layer_image_facts_owner: NodeSlotId,
    background_color: libgfx_rust::Color,
    background_color_clip: u8,
    border_rect: CssPixelRect,
    border_radii: crate::painting::border_radii::BorderRadii,
    edges: Option<(FfiPixelBox, FfiPixelBox)>,
) -> ResolvedBackground<'a> {
    let layers = computed_background_layers(style, layer_image_facts_owner);
    resolve_layers(
        recorder,
        paintable,
        layers,
        background_color,
        background_color_clip,
        border_rect,
        border_radii,
        edges,
        LayerType::Background,
        style.effective_zoom(),
    )
}

pub(crate) fn resolve_mask_layers<'a, O: Observer>(
    recorder: &PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    style: ComputedValuesView<'a>,
    border_rect: CssPixelRect,
) -> ResolvedBackground<'a> {
    let layers = computed_mask_layers(style, paintable);
    resolve_layers(
        recorder,
        paintable,
        layers,
        libgfx_rust::Color(0),
        css_enums::background_box::BORDER_BOX,
        border_rect,
        crate::painting::border_radii::BorderRadii::default(),
        None,
        LayerType::Mask,
        style.effective_zoom(),
    )
}

pub(crate) fn has_background_to_paint(
    arena: &impl PaintRead,
    paintable: NodeSlotId,
    root_background_source: RootBackgroundSource,
) -> bool {
    if body_background_is_propagated_to_root(arena, paintable, root_background_source) {
        return false;
    }
    if style_queries::node_is_root_element(arena, paintable) {
        return true;
    }
    arena.node_style_if_live(paintable).is_some_and(|style| {
        libgfx_rust::Color(style.background_color()).alpha() != 0
            || arena.node_has_compositor_animation_frame(
                paintable,
                crate::layout::node_data::CompositorAnimationFrameKind::BackgroundColor,
            )
            || style_queries::background_layers_have_image(style)
    })
}

/// The root element paints its background over the whole canvas itself, unless it's hidden, transformed, or sticky — in
/// which case the canvas fill paints it as well, where the root's own paint doesn't reach.
pub(crate) fn root_paint_covers_canvas(arena: &impl PaintRead, root: NodeSlotId) -> bool {
    arena.node_style_if_live(root).is_some_and(|style| {
        style.visibility() == css_enums::visibility::VISIBLE
            && !style_queries::has_css_transform(arena, root, style)
            && !style_queries::is_sticky_position(style)
    })
}

/// Whether the root element's clip path clips the root background, which it then paints alone, inside that clip.
/// https://drafts.fxtf.org/compositing/#pagebackdrop
/// The root element group includes the root background, so the clip of the root element applies to it, and the
/// canvas outside shows only the root group's backdrop.
pub(crate) fn root_clip_path_clips_root_background(arena: &impl PaintRead, root: NodeSlotId) -> bool {
    root_paint_covers_canvas(arena, root)
        && arena
            .node_style_if_live(root)
            .is_some_and(|style| style_queries::clip_path_has_value(style.mask()))
}

/// The root background covers the viewport and everything it can scroll to. Moving the viewport
/// inside that area does not change the recorded background; growing it does.
pub(crate) fn root_background_canvas_rect(
    arena: &impl PaintRead,
    root: NodeSlotId,
    viewport_rect: CssPixelRect,
) -> CssPixelRect {
    let mut rect = viewport_rect;
    // NB: The overflow of the viewport box, not of the root: a box positioned against the initial containing block
    //     is overflow of the viewport alone, and the compositor scrolls to it without a new recording.
    let viewport = arena.node_parent_if_live(root).unwrap_or(root);
    if let Some(overflow_rect) = crate::painting::paintable_geometry::scrollable_overflow_rect(arena, viewport) {
        rect.unite(overflow_rect);
    }
    rect
}

pub(crate) fn resolve_background_for_paint<'a, O: Observer>(
    recorder: &PaintRecorder<'a, O>,
    paintable: NodeSlotId,
) -> Option<BackgroundPaintInputs<'a>> {
    if !has_background_to_paint(
        recorder.source,
        paintable,
        recorder.inputs.uncaptured.root_background_source,
    ) {
        return None;
    }
    let source = background_paint_source_from_style_and_geometry(
        recorder.source,
        paintable,
        recorder.inputs.uncaptured.root_background_source,
    )?;
    let mut resolved = match source.layers_style_if_live {
        Some(layers_style) => resolve_background_layers(
            recorder,
            paintable,
            layers_style,
            source.layer_image_facts_owner,
            source.background_color,
            source.background_color_clip,
            source.background_rect,
            source.border_radii,
            None,
        ),
        None => ResolvedBackground {
            color_box: BackgroundBox {
                rect: CssPixelRect::default(),
                radii: BorderRadii::default(),
            },
            padding: FfiPixelBox::default(),
            border: FfiPixelBox::default(),
            layers: Vec::new(),
            color_clips_to_text: false,
            background_rect: CssPixelRect::default(),
            color: libgfx_rust::Color(0),
        },
    };
    if source.is_root_element {
        let canvas_rect = root_background_canvas_rect(recorder.source, paintable, recorder.inputs.css_viewport_rect);
        resolved.background_rect.unite(canvas_rect);
        resolved.color_box.rect.unite(canvas_rect);
    }
    Some(BackgroundPaintInputs {
        part: crate::painting::visual_context::BackgroundPart::Box,
        resolved,
        border_radii: source.border_radii,
        image_rendering: source.image_rendering,
        is_root_element: source.is_root_element,
        visible_device_rect: None,
    })
}
