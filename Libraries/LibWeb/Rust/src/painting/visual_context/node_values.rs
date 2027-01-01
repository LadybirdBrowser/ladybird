/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{ClipData, EffectsData, PerspectiveData, TransformData};
use crate::css::computed_value_types::{ComputedClipEdge, ComputedStyleValueHandle};
use crate::css::computed_value_views::{ComputedValuesView, LengthPercentageRef};
use crate::css::css_enums;
use crate::css::css_pixels::CssPixels;
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixelSize};
use crate::css::style_value::BorderRadiusPayload;
use crate::css::style_value::StyleValueData;
use crate::layout::fragment_overflow::physical_border_box_around;
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::layout::node_facts::{self, NodeShape};
use crate::layout::used_transform::{
    TransformGeometry, transform_about_origin, transform_reference_box_of, used_transform_box,
};
use crate::painting::border_radii::BorderRadii;
use crate::painting::display_list::device_pixels::DevicePixelConverter;
use crate::painting::host::FfiVisualContextTreeInputs;
use crate::painting::node_painting;
use crate::painting::paint_read::{PaintRead, PaintRow};
use crate::painting::paintable_geometry;
use crate::painting::paintable_rows::PaintableRowsWrite;
use crate::painting::space::{PageRect, Space};
use crate::painting::style_queries;
use libgfx_rust::{
    AffineTransform, CompositingAndBlendingOperator, CornerRadii, FloatPoint, affine_to_matrix, perspective_matrix,
    scale_matrix_for_device_pixels, translation_matrix,
};

pub(crate) fn visual_viewport_transform_data(inputs: &FfiVisualContextTreeInputs) -> TransformData {
    let scaled_offset_x = inputs.visual_viewport_offset_x * inputs.visual_viewport_scale;
    let scaled_offset_y = inputs.visual_viewport_offset_y * inputs.visual_viewport_scale;
    let scale = inputs.visual_viewport_scale as f32;
    let translation_x = (-scaled_offset_x) as f32 + 0.0;
    let translation_y = (-scaled_offset_y) as f32 + 0.0;
    let visual_viewport_affine = AffineTransform {
        values: [scale, 0.0, 0.0, scale, translation_x, translation_y],
    };
    TransformData {
        matrix: scale_matrix_for_device_pixels(
            affine_to_matrix(visual_viewport_affine),
            inputs.device_pixels_per_css_pixel as f32,
        ),
        ..Default::default()
    }
}

pub(crate) struct CommittedTransformGeometry<'arena, Arena> {
    pub(crate) arena: &'arena Arena,
    pub(crate) node: NodeSlotId,
    pub(crate) space: Space,
}

impl<Arena: PaintRead> TransformGeometry for CommittedTransformGeometry<'_, Arena> {
    fn content_box(&self) -> CssPixelRect {
        paintable_geometry::page_rect(self.arena, self.node).in_space(self.space)
    }

    fn border_box(&self) -> CssPixelRect {
        paintable_geometry::page_border_box_rect(self.arena, self.node).in_space(self.space)
    }

    fn scrollable_overflow_rect(&self) -> Option<CssPixelRect> {
        paintable_geometry::page_scrollable_overflow_rect(self.arena, self.node).map(|rect| rect.in_space(self.space))
    }

    fn svg_geometry(&self) -> Option<crate::layout::svg_formatting_context::SvgGeometry> {
        paintable_geometry::committed_svg_geometry(self.arena, self.node)
    }

    fn containing_block_box(&self, coord_box: u16) -> CssPixelRect {
        use crate::css::css_enums::keyword;
        let Some(containing_block) = self.arena.node_containing_block_if_live(self.node) else {
            return CssPixelRect::default();
        };
        match coord_box {
            keyword::CONTENT_BOX | keyword::FILL_BOX => paintable_geometry::page_rect(self.arena, containing_block),
            keyword::PADDING_BOX => paintable_geometry::page_padding_box_rect(self.arena, containing_block),
            _ => paintable_geometry::page_border_box_rect(self.arena, containing_block),
        }
        .in_space(self.space)
    }

    fn svg_additional_element_transform(&self) -> Option<AffineTransform> {
        let kind = self.arena.node_kind_if_live(self.node)?;
        if !style_queries::kind_is_svg_element_box(kind) {
            return None;
        }
        paintable_geometry::committed_svg_additional_element_transform(self.arena, self.node).map(Into::into)
    }
}

pub(crate) fn transform_reference_box(
    style: ComputedValuesView<'_>,
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    space: Space,
) -> CssPixelRect {
    let is_svg = layout_arena.node_kind_if_live(slot).is_some_and(node_painting::is_svg);
    transform_reference_box_of(
        style,
        is_svg,
        &CommittedTransformGeometry {
            arena: layout_arena,
            node: slot,
            space,
        },
    )
}

/// The size of the box that [`transform_reference_box`] gives.
pub(crate) fn transform_reference_box_size(
    style: ComputedValuesView<'_>,
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
) -> CssPixelSize {
    use crate::css::css_enums::transform_box::{CONTENT_BOX, FILL_BOX};
    // NB: The union of the fragments of a box and the boxes of an SVG element are found where they are.
    if layout_arena.node_kind_if_live(slot).is_some_and(node_painting::is_svg)
        || node_painting::is_fragmented_inline(layout_arena, slot)
        || paintable_geometry::fragment_count(layout_arena, slot) != 1
    {
        return transform_reference_box(style, layout_arena, slot, Space::PAGE).size();
    }
    // OPTIMIZATION: The size of a box in one fragment needs no walk up the containing blocks for its position.
    layout_arena.with_committed_fragment_link(slot, |link| {
        let Some(fragment) = link.map(|link| &link.fragment) else {
            return CssPixelSize::default();
        };
        let content_box =
            CssPixelRect::from_location_and_size(CssPixelPoint::default(), fragment.sides.content_size.into());
        match used_transform_box(style, false) {
            CONTENT_BOX | FILL_BOX => content_box,
            _ => physical_border_box_around(content_box, fragment),
        }
        .size()
    })
}

/// Whether the box in `node` has a transform node.
pub(crate) fn has_transform_node(layout_arena: &impl PaintRead, node: NodeSlotId) -> bool {
    has_transform_node_against(
        layout_arena,
        node,
        &CommittedTransformGeometry {
            arena: layout_arena,
            node,
            space: Space::PAGE,
        },
    )
}

fn has_transform_node_against(
    layout_arena: &impl PaintRead,
    node: NodeSlotId,
    geometry: &impl TransformGeometry,
) -> bool {
    let Some(style) = layout_arena.node_style_if_live(node) else {
        return false;
    };
    let transform_values = style.transform();
    (transform_values.resolved_transforms.length != 0
        || transform_values.has_offset_path
        || geometry.svg_additional_element_transform().is_some()
        || style_queries::will_change_promotes_transform_node(style))
        && style_queries::is_transformable(layout_arena, node)
}

/// The transform of the box in `node`, with its origin and bounds in `space`.
// https://drafts.csswg.org/css-transforms-2/#ctm
pub(crate) fn compute_transform(
    layout_arena: &impl PaintRead,
    node: NodeSlotId,
    space: Space,
    pixel_ratio: f64,
) -> Option<(TransformData, bool)> {
    compute_transform_against(
        layout_arena,
        node,
        &CommittedTransformGeometry {
            arena: layout_arena,
            node,
            space,
        },
        pixel_ratio,
    )
}

pub(crate) fn compute_transform_against(
    layout_arena: &impl PaintRead,
    node: NodeSlotId,
    geometry: &impl TransformGeometry,
    pixel_ratio: f64,
) -> Option<(TransformData, bool)> {
    let row = layout_arena.node(node)?;
    let (style, node_kind) = (row.style()?, row.kind());

    if !has_transform_node_against(layout_arena, node, geometry) {
        return None;
    }

    let reference_box = transform_reference_box_of(style, node_painting::is_svg(node_kind), geometry);
    let used = transform_about_origin(
        style,
        reference_box,
        |origin| {
            super::offset_transform::compute_offset_transform(
                style,
                layout_arena,
                node,
                geometry,
                reference_box,
                origin,
            )
        },
        geometry.svg_additional_element_transform(),
    );

    let scale = pixel_ratio as f32;
    let device_origin = FloatPoint {
        x: used.origin.x * scale,
        y: used.origin.y * scale,
    };
    let matrix = scale_matrix_for_device_pixels(used.matrix, scale);
    let is_invertible = matrix.is_invertible();
    let mut bounds = geometry.border_box();
    bounds.unite(reference_box);
    if let Some(scrollable_overflow_rect) = geometry.scrollable_overflow_rect() {
        bounds.unite(scrollable_overflow_rect);
    }
    Some((
        TransformData {
            matrix,
            origin: device_origin,
            bounds: libgfx_rust::FloatRect {
                x: bounds.x.to_float() * scale,
                y: bounds.y.to_float() * scale,
                width: bounds.width.to_float() * scale,
                height: bounds.height.to_float() * scale,
            },
            ..Default::default()
        },
        is_invertible,
    ))
}

// https://drafts.csswg.org/css-transforms-2/#perspective-matrix
pub(crate) fn compute_perspective_data(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    space: Space,
    pixel_ratio: f64,
) -> Option<PerspectiveData> {
    let node = slot;
    let style = layout_arena.node_style_if_live(node)?;
    let transform_values = style.transform();
    if !transform_values.has_perspective || !style_queries::is_transformable(layout_arena, node) {
        return None;
    }

    // The perspective matrix is computed as follows:

    // 1. Start with the identity matrix.
    // 2. Translate by the computed X and Y values of 'perspective-origin'
    // https://drafts.csswg.org/css-transforms-2/#perspective-origin-property
    // Percentages: refer to the size of the reference box
    let reference_box = transform_reference_box(style, layout_arena, slot, space);
    let origin_x = transform_values
        .perspective_origin_x
        .length_percentage()
        .expect("computed perspective-origin lost its style value")
        .to_px(reference_box.width);
    let origin_y = transform_values
        .perspective_origin_y
        .length_percentage()
        .expect("computed perspective-origin lost its style value")
        .to_px(reference_box.height);
    let computed_x = (reference_box.x + origin_x).to_float();
    let computed_y = (reference_box.y + origin_y).to_float();
    let mut matrix = translation_matrix(computed_x, computed_y, 0.0);

    // 3. Multiply by the matrix that would be obtained from the 'perspective()' transform function, where the
    //    length is provided by the value of the perspective property
    // https://drafts.csswg.org/css-transforms-2/#funcdef-perspective
    // If the depth value is less than '1px', it must be treated as '1px' for the purpose of rendering, [..]
    let distance = CssPixels::from_raw(transform_values.perspective_px).to_float().max(1.0);
    matrix = matrix.multiplied(perspective_matrix(distance));

    // 4. Translate by the negated computed X and Y values of 'perspective-origin'
    matrix = matrix.multiplied(translation_matrix(-computed_x, -computed_y, 0.0));
    Some(PerspectiveData {
        matrix: scale_matrix_for_device_pixels(matrix, pixel_ratio as f32),
        flattens_inherited_transform: false,
    })
}

pub(crate) fn compute_css_clip_data(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    space: Space,
    pixel_ratio: f64,
) -> Option<ClipData> {
    let node = slot;
    let style = layout_arena.node_style_if_live(node)?;
    if !style.effects().clip_is_rect || !style.is_absolutely_positioned() {
        return None;
    }
    let border_box = paintable_geometry::page_border_box_rect(layout_arena, slot).in_space(space);
    let [top_edge, right_edge, bottom_edge, left_edge] = &style.effects().clip_edges;
    let left = border_box.x + resolved_clip_edge_px(left_edge, CssPixels::from_raw(0));
    let top = border_box.y + resolved_clip_edge_px(top_edge, CssPixels::from_raw(0));
    let right = border_box.x + resolved_clip_edge_px(right_edge, border_box.width);
    let bottom = border_box.y + resolved_clip_edge_px(bottom_edge, border_box.height);
    let resolved = CssPixelRect::new(left, top, right - left, bottom - top);
    let effective = if resolved.width < CssPixels::from_raw(0) || resolved.height < CssPixels::from_raw(0) {
        CssPixelRect::new(
            CssPixels::from_raw(0),
            CssPixels::from_raw(0),
            CssPixels::from_raw(0),
            CssPixels::from_raw(0),
        )
    } else {
        resolved
    };
    let converter = DevicePixelConverter::new(pixel_ratio);
    Some(ClipData {
        rect: converter.rounded_device_rect(effective).to_float(),
        corner_radii: CornerRadii::default(),
        mode: super::ClipMode::Intersect,
    })
}

fn resolved_clip_edge_px(edge: &ComputedClipEdge, auto_value: CssPixels) -> CssPixels {
    if edge.is_auto {
        return auto_value;
    }
    let ratio = crate::css::style_compute::LENGTH_UNIT_CANONICAL_PX_RATIOS[edge.unit as usize];
    assert!(ratio.is_finite(), "computed clip edge is not an absolute length");
    CssPixels::nearest_value_for(edge.value * ratio)
}

pub(crate) fn border_radius_pair(
    handle: &ComputedStyleValueHandle,
) -> (LengthPercentageRef<'_>, LengthPercentageRef<'_>) {
    let Some(value) = style_queries::handle_value(handle) else {
        unreachable!("computed border-radius lost its style value");
    };
    border_radius_pair_of_value(value)
}

pub(crate) fn border_radius_pair_of_value(
    value: &StyleValueData,
) -> (LengthPercentageRef<'_>, LengthPercentageRef<'_>) {
    let StyleValueData::BorderRadius(border_radius_payload) = value else {
        unreachable!("computed border-radius is a border-radius value");
    };
    let BorderRadiusPayload {
        horizontal_radius,
        vertical_radius,
        ..
    } = &**border_radius_payload;
    (
        LengthPercentageRef::over(horizontal_radius.data()),
        LengthPercentageRef::over(vertical_radius.data()),
    )
}

fn border_radius_is_initial(handle: &ComputedStyleValueHandle) -> bool {
    let Some(StyleValueData::BorderRadius(border_radius_payload)) = style_queries::handle_value(handle) else {
        unreachable!("computed border-radius lost its style value");
    };
    let BorderRadiusPayload {
        horizontal_radius,
        vertical_radius,
        ..
    } = &**border_radius_payload;
    let is_zero_px = |value: &StyleValueData| {
        matches!(value, StyleValueData::Length { value, unit }
            if *value == 0.0 && *unit == crate::css::style_compute::px_length_unit())
    };
    is_zero_px(horizontal_radius.data()) && is_zero_px(vertical_radius.data())
}

const NATIVE_APPEARANCE_CORNER_RADIUS_PX: i64 = 4;

/// Whether the node is a devolvable widget rendered with its native appearance: its appearance is not none, and no
/// author declaration disables native appearance for it.
/// https://drafts.csswg.org/css-ui/#appearance-disabling-properties
pub(crate) fn has_native_appearance(
    style: ComputedValuesView<'_>,
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
) -> bool {
    layout_arena.node_has_dom_paint_fact(slot, crate::layout::node_data::DomPaintFact::DevolvableWidget)
        && style.appearance() != css_enums::appearance::NONE
        && !style.native_appearance_disabled()
}

pub(crate) fn border_radii_data(
    style: ComputedValuesView<'_>,
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
) -> BorderRadii {
    let border = style.border();
    // https://drafts.csswg.org/css-borders-4/#border-shape-radius-interaction
    // When an element's computed value of 'border-shape' is not none, its 'border-radius' is ignored, as if it was set
    // to 0.
    if crate::painting::border_shape::has_border_shape(style) {
        return BorderRadii::default();
    }
    let has_noninitial_radii = !border_radius_is_initial(&border.border_bottom_left_radius)
        || !border_radius_is_initial(&border.border_bottom_right_radius)
        || !border_radius_is_initial(&border.border_top_left_radius)
        || !border_radius_is_initial(&border.border_top_right_radius);
    let has_native_appearance = has_native_appearance(style, layout_arena, slot);
    if !has_noninitial_radii && !has_native_appearance {
        return BorderRadii::default();
    }
    let border_box = paintable_geometry::page_border_box_rect(layout_arena, slot);
    let border_rect = CssPixelRect::new(
        CssPixels::from_raw(0),
        CssPixels::from_raw(0),
        border_box.width(),
        border_box.height(),
    );
    if !has_noninitial_radii {
        // NB: The native appearance of a devolvable widget has slightly rounded corners. Its computed border-radius
        //     stays zero, and an author border-radius devolves the widget.
        return crate::painting::border_radii::scale_radii_to_fit(
            border_rect,
            BorderRadii {
                values: [CssPixels::from_integer(NATIVE_APPEARANCE_CORNER_RADIUS_PX); 8],
            },
        );
    }
    crate::painting::border_radii::normalize_border_radii_data(
        border_rect,
        border_rect,
        [
            border_radius_pair(&border.border_top_left_radius),
            border_radius_pair(&border.border_top_right_radius),
            border_radius_pair(&border.border_bottom_right_radius),
            border_radius_pair(&border.border_bottom_left_radius),
        ],
    )
}

pub(crate) fn padding_edge_border_radii(
    style: ComputedValuesView<'_>,
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
) -> BorderRadii {
    border_radii_data(style, layout_arena, slot).shrunken(
        style.border_top_width(),
        style.border_right_width(),
        style.border_bottom_width(),
        style.border_left_width(),
    )
}

pub(crate) fn piece_border_radii_data(
    style: ComputedValuesView<'_>,
    piece_width: CssPixels,
    piece_height: CssPixels,
    present_edges: u8,
) -> BorderRadii {
    let border = style.border();
    // https://drafts.csswg.org/css-borders-4/#border-shape-radius-interaction
    // When an element's computed value of 'border-shape' is not none, its 'border-radius' is ignored, as if it was set
    // to 0.
    if crate::painting::border_shape::has_border_shape(style) {
        return BorderRadii::default();
    }
    let has_noninitial_radii = !border_radius_is_initial(&border.border_bottom_left_radius)
        || !border_radius_is_initial(&border.border_bottom_right_radius)
        || !border_radius_is_initial(&border.border_top_left_radius)
        || !border_radius_is_initial(&border.border_top_right_radius);
    if !has_noninitial_radii {
        return BorderRadii::default();
    }
    let border_rect = CssPixelRect::new(
        CssPixels::from_raw(0),
        CssPixels::from_raw(0),
        piece_width,
        piece_height,
    );
    let mut radii = crate::painting::border_radii::resolve_corner_radii(
        border_rect,
        [
            border_radius_pair(&border.border_top_left_radius),
            border_radius_pair(&border.border_top_right_radius),
            border_radius_pair(&border.border_bottom_right_radius),
            border_radius_pair(&border.border_bottom_left_radius),
        ],
    );
    // A corner only keeps its radius when the fragment piece retains both of the box's edges
    // meeting there; corners cut by fragmentation are square.
    const TOP_EDGE: u8 = 1 << 0;
    const RIGHT_EDGE: u8 = 1 << 1;
    const BOTTOM_EDGE: u8 = 1 << 2;
    const LEFT_EDGE: u8 = 1 << 3;
    let zero = CssPixels::from_raw(0);
    let corner_edges = [
        TOP_EDGE | LEFT_EDGE,
        TOP_EDGE | RIGHT_EDGE,
        BOTTOM_EDGE | RIGHT_EDGE,
        BOTTOM_EDGE | LEFT_EDGE,
    ];
    for (corner, edges) in corner_edges.into_iter().enumerate() {
        if present_edges & edges != edges {
            radii.values[corner * 2] = zero;
            radii.values[corner * 2 + 1] = zero;
        }
    }
    crate::painting::border_radii::scale_radii_to_fit(border_rect, radii)
}

fn overflow_property_applies(layout_arena: &impl PaintRead, slot: NodeSlotId) -> bool {
    // https://drafts.csswg.org/css-overflow-3/#overflow-control
    // Overflow properties apply to block containers, flex containers and grid containers.
    // FIXME: Ideally we would check whether overflow applies positively rather than listing exceptions. However,
    // not all elements that should support overflow are currently identifiable that way.
    if let Some(kind) = layout_arena.node_kind_if_live(slot)
        && node_painting::is_svg(kind)
    {
        // https://svgwg.org/svg2-draft/painting.html#RenderingMarkers
        // If the 'overflow' property on the 'marker' element indicates that the marker needs to be clipped to its SVG
        // viewport, then an implicit clipping path is established at the bounds of the SVG viewport.
        // NB: The instance of a <symbol> is the graphics box that establishes a viewport.
        return kind == NodeKind::SVGMarkerBox
            || (kind == NodeKind::SVGGraphicsBox
                && super::build::svg_viewport_transform_of(layout_arena, slot).is_some());
    }
    let display = crate::painting::style_queries::display(layout_arena, slot);
    if node_painting::is_fragmented_inline(layout_arena, slot) {
        return false;
    }
    if display.is_ruby_inside() {
        return false;
    }
    if display.is_internal() && !display.is_table_cell() && !display.is_table_caption() {
        return false;
    }
    true
}

// https://drafts.csswg.org/css-overflow-4/#overflow-clip-edge
fn overflow_clip_edge_rect(style: ComputedValuesView<'_>, layout_arena: &impl PaintRead, slot: NodeSlotId) -> PageRect {
    use crate::css::css_enums::background_box::{BORDER_BOX, CONTENT_BOX};
    let overflow_clip_margin = &style.misc_layout().overflow_clip_margin;
    // https://drafts.csswg.org/css-overflow-4/#overflow-clip-margin
    // Values are defined as follows:
    // '<visual-box>'
    // Specifies the box edge to use as the overflow clip edge origin, i.e. when the specified offset is zero.
    // If omitted, defaults to 'padding-box' on non-replaced elements, or 'content-box' on replaced elements.
    let top_side = &overflow_clip_margin.top;
    let visual_box = if top_side.has_visual_box {
        top_side.visual_box
    } else {
        let node_kind = layout_arena.node_kind_if_live(slot);
        if node_kind.is_some_and(node_facts::kind_is_replaced_box) {
            CONTENT_BOX
        } else {
            crate::css::css_enums::background_box::PADDING_BOX
        }
    };
    let overflow_clip_edge = match visual_box {
        CONTENT_BOX => paintable_geometry::page_rect(layout_arena, slot),
        BORDER_BOX => paintable_geometry::page_border_box_rect(layout_arena, slot),
        _ => paintable_geometry::page_padding_box_rect(layout_arena, slot),
    };
    // '<length [0,∞]>'
    // The specified offset dictates how much the overflow clip edge is expanded from the specified box edge
    // Negative values are invalid. Defaults to zero if omitted.
    overflow_clip_edge.inflated(
        overflow_clip_margin.top.offset,
        overflow_clip_margin.right.offset,
        overflow_clip_margin.bottom.offset,
        overflow_clip_margin.left.offset,
    )
}

pub(crate) fn mix_blend_mode_to_compositing_and_blending_operator(
    mix_blend_mode: u8,
) -> CompositingAndBlendingOperator {
    use crate::css::css_enums::mix_blend_mode as css;
    match mix_blend_mode {
        css::NORMAL => CompositingAndBlendingOperator::Normal,
        css::MULTIPLY => CompositingAndBlendingOperator::Multiply,
        css::SCREEN => CompositingAndBlendingOperator::Screen,
        css::OVERLAY => CompositingAndBlendingOperator::Overlay,
        css::DARKEN => CompositingAndBlendingOperator::Darken,
        css::LIGHTEN => CompositingAndBlendingOperator::Lighten,
        css::COLOR_DODGE => CompositingAndBlendingOperator::ColorDodge,
        css::COLOR_BURN => CompositingAndBlendingOperator::ColorBurn,
        css::HARD_LIGHT => CompositingAndBlendingOperator::HardLight,
        css::SOFT_LIGHT => CompositingAndBlendingOperator::SoftLight,
        css::DIFFERENCE => CompositingAndBlendingOperator::Difference,
        css::EXCLUSION => CompositingAndBlendingOperator::Exclusion,
        css::HUE => CompositingAndBlendingOperator::Hue,
        css::SATURATION => CompositingAndBlendingOperator::Saturation,
        css::COLOR => CompositingAndBlendingOperator::Color,
        css::LUMINOSITY => CompositingAndBlendingOperator::Luminosity,
        css::PLUS_DARKER => CompositingAndBlendingOperator::PlusDarker,
        css::PLUS_LIGHTER => CompositingAndBlendingOperator::PlusLighter,
        _ => unreachable!("computed mix-blend-mode holds an unknown keyword"),
    }
}

/// The referenced filter's region, in the filtered element's user space: the element's border
/// box, or the whole enclosing viewport rect for an element without geometry of its own.
// The bounds size the transparent fill that triggers a content-generating SVG filter, which
// the stacking-context preamble records.
pub(crate) fn set_svg_filter_bounds(
    layout_arena: &mut impl PaintableRowsWrite,
    slot: NodeSlotId,
    bounds: Option<crate::layout::used_values::FfiCssPixelRect>,
) {
    if layout_arena
        .committed_side_data(slot)
        .svg_filter_bounds
        .as_deref()
        .copied()
        == bounds
    {
        return;
    }
    layout_arena.committed_side_data_mut(slot).svg_filter_bounds = bounds.map(Box::new);
    layout_arena.note_paint_change(slot, crate::painting::record::change_ticks::RowPaintChange::DRAWING);
}

fn svg_filter_bounds(layout_arena: &impl PaintRead, slot: NodeSlotId) -> Option<PageRect> {
    let bounds = paintable_geometry::page_border_box_rect(layout_arena, slot);
    if !bounds.is_empty() {
        return Some(bounds);
    }
    paintable_geometry::committed_svg_geometry(layout_arena, slot).map(|geometry| {
        PageRect::new(crate::layout::svg_formatting_context::css_pixel_rect_of(
            geometry.viewport_user_rect,
        ))
    })
}

/// What a `<filter>` applied to the box in `slot` resolves its region and subregions against, in `space`. An SVG element's own user
/// space is the space it paints in, and its object bounding box comes from its geometry. Any other box has its user
/// space start at its border box's top-left corner, one unit to a CSS pixel, with its border box as the viewport its
/// percentages resolve against. Its object bounding box is its border box, grown to what overflows it unclipped (a
/// transformed child, e.g.), so the filter region covers what the box paints.
// https://drafts.csswg.org/filter-effects-1/#FilterEffectsRegion
fn svg_filter_target(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    space: Space,
    region: crate::painting::host::visual_context::FfiSvgFilterRegion,
) -> crate::painting::svg_filter::SvgFilterTarget {
    // NB: An outer <svg> element is a CSS box, whose effects apply above the transform its viewBox sets up.
    let is_outer_svg_element =
        layout_arena.node_kind_if_live(slot) == Some(crate::layout::node_data::NodeKind::SVGSVGBox);
    if let Some(geometry) = paintable_geometry::committed_svg_geometry(layout_arena, slot)
        && !is_outer_svg_element
    {
        return crate::painting::svg_filter::SvgFilterTarget {
            region,
            object_bounding_box: geometry.object_bounding_box,
            user_space_origin: (0.0, 0.0),
            user_space_viewport: (geometry.viewport_user_rect.width, geometry.viewport_user_rect.height),
        };
    }
    let to_float_rect = |rect: PageRect| {
        let rect = rect.in_space(space);
        libgfx_rust::FloatRect::new(
            rect.x.to_float(),
            rect.y.to_float(),
            rect.width.to_float(),
            rect.height.to_float(),
        )
    };
    let border_box = to_float_rect(paintable_geometry::page_border_box_rect(layout_arena, slot));
    let mut object_bounding_box = border_box;
    if !is_outer_svg_element {
        for_each_paint_overflow_rect(layout_arena, slot, OverflowPurpose::SvgFilter, |rect| {
            let rect = to_float_rect(rect);
            if !rect.is_empty() {
                object_bounding_box = object_bounding_box.united(rect);
            }
        });
    }
    crate::painting::svg_filter::SvgFilterTarget {
        region,
        object_bounding_box,
        user_space_origin: (border_box.x, border_box.y),
        user_space_viewport: (border_box.width, border_box.height),
    }
}

#[derive(Clone, Copy)]
enum OverflowPurpose {
    SvgFilter,
    CssMask,
}

pub(crate) fn include_mask_overflow(layout_arena: &impl PaintRead, slot: NodeSlotId, area: &mut PageRect) {
    for_each_paint_overflow_rect(layout_arena, slot, OverflowPurpose::CssMask, |rect| area.unite(rect));
}

fn for_each_paint_overflow_rect(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    purpose: OverflowPurpose,
    mut grow: impl FnMut(PageRect),
) {
    for rect in decoration_overflow_rects(layout_arena, slot, purpose) {
        grow(rect);
    }
    // A box that clips both axes cuts everything inside it to its padding box, which its border box already
    // covers, so neither its text nor its descendants can grow the bounding box.
    let clips_both_axes = matches!(overflow_clip_extents(layout_arena, slot), (Some(_), Some(_)));
    if !clips_both_axes {
        for rect in line_text_rects(layout_arena, slot) {
            if let Some(rect) = clipped_by_overflow(layout_arena, slot, rect) {
                grow(rect);
            }
        }
        let mut filtered_ancestors = Vec::new();
        let mut ancestor = layout_arena.node_parent_if_live(slot);
        while let Some(node) = ancestor {
            filtered_ancestors.push(node);
            ancestor = layout_arena.node_parent_if_live(node);
        }
        let mut pending: Vec<NodeSlotId> = layout_arena.children(slot).collect();
        while let Some(descendant) = pending.pop() {
            pending.extend(layout_arena.children(descendant));
            if !layout_arena.paintable_row_is_populated(descendant) {
                continue;
            }
            // An inline box paints its border boxes too, around the text of each line it's on. And a block paints the
            // text of its lines, which can overflow it (a long line that can't wrap, e.g.), cut to its own clip.
            for rect in line_text_rects(layout_arena, descendant) {
                if let Some(rect) = clipped_by_overflow(layout_arena, descendant, rect).and_then(|rect| {
                    rect_in_filtered_box_space(layout_arena, slot, &filtered_ancestors, descendant, rect)
                }) {
                    grow(rect);
                }
            }
            let painted: Vec<PageRect> = match layout_arena.node_kind_if_live(descendant) {
                Some(kind)
                    if crate::layout::node_facts::kind_is_box(kind)
                        || kind == crate::layout::node_data::NodeKind::InlineNode =>
                {
                    paintable_geometry::page_border_box_rects_of_fragments(layout_arena, descendant)
                        .into_iter()
                        .chain(decoration_overflow_rects(layout_arena, descendant, purpose))
                        .collect()
                }
                _ => continue,
            };
            for rect in painted {
                if let Some(rect) =
                    rect_in_filtered_box_space(layout_arena, slot, &filtered_ancestors, descendant, rect)
                {
                    grow(rect);
                }
            }
        }
    }
}

/// Where a box clips along one axis, as start and end coordinates, or `None` where it doesn't clip along it.
type ClipExtent = Option<(CssPixels, CssPixels)>;

/// The axes along which `node` clips what overflows it, as its padding box's extent on the page along each: Only "overflow: clip"
/// can clip one axis alone.
fn overflow_clip_extents(layout_arena: &impl PaintRead, node: NodeSlotId) -> (ClipExtent, ClipExtent) {
    use crate::css::css_enums::overflow;
    let Some(style) = layout_arena.node_style_if_live(node) else {
        return (None, None);
    };
    // NB: The svg element of a standalone SVG document clips as used_overflow() tells.
    let is_svg_document_element = style_queries::is_svg_document_element(layout_arena, node);
    let clips_x = style.overflow_x() != overflow::VISIBLE || is_svg_document_element;
    let clips_y = style.overflow_y() != overflow::VISIBLE || is_svg_document_element;
    if (!clips_x && !clips_y) || !overflow_property_applies(layout_arena, node) {
        return (None, None);
    }
    let padding_box = paintable_geometry::page_padding_box_rect(layout_arena, node).on_page();
    (
        clips_x.then_some((padding_box.x, padding_box.x + padding_box.width)),
        clips_y.then_some((padding_box.y, padding_box.y + padding_box.height)),
    )
}

/// `rect`, which `node` paints, as it lands on the page where `filtered` paints it, the box it's under: moved by `node`'s own
/// transform, and then cut by each containing block's clip and moved by its transform, up to and including the clip
/// of `filtered`. `None` where a clip leaves nothing of it. A box that's positioned out of a clipping box's subtree
/// (one whose containing block is above that box) isn't cut by it, since its containing block chain skips that box.
fn rect_in_filtered_box_space(
    layout_arena: &impl PaintRead,
    filtered: NodeSlotId,
    filtered_ancestors: &[NodeSlotId],
    mut node: NodeSlotId,
    rect: PageRect,
) -> Option<PageRect> {
    let mut rect = rect.on_page();
    while node != filtered {
        rect = crate::painting::scroll_snap::map_rect_through_node_transform(layout_arena, node, rect);
        let block = layout_arena.node_containing_block_if_live(node)?;
        // An inline box isn't a containing block, so the climb from inside a filtered inline box passes it by. It
        // ends at the first containing block that's an ancestor of the filtered box instead, since an inline box has
        // no clip or transform of its own to apply.
        if block != filtered && filtered_ancestors.contains(&block) {
            return Some(PageRect::new(rect));
        }
        // An SVG viewport clips in its parent's space. Only in-flow content inherits the viewport transform.
        if let Some(transform) = super::build::svg_viewport_transform_of(layout_arena, block)
            && !layout_arena
                .node_style_if_live(node)
                .is_some_and(|style| style.is_absolutely_positioned())
        {
            let data =
                super::build::compute_svg_viewport_transform_data(layout_arena, block, Space::PAGE, transform, 1.0);
            rect = crate::painting::scroll_snap::map_rect_through_css_transform(data.matrix, data.origin, rect);
        }
        rect = clipped_by_overflow(layout_arena, block, PageRect::new(rect))?.on_page();
        node = block;
    }
    Some(PageRect::new(rect))
}

/// `rect` cut to the overflow clip of `block` along the axes it clips, or `None` where that leaves nothing.
fn clipped_by_overflow(layout_arena: &impl PaintRead, block: NodeSlotId, rect: PageRect) -> Option<PageRect> {
    let rect = rect.on_page();
    let (horizontal, vertical) = overflow_clip_extents(layout_arena, block);
    let (mut left, mut right) = (rect.x, rect.x + rect.width);
    let (mut top, mut bottom) = (rect.y, rect.y + rect.height);
    if let Some((start, end)) = horizontal {
        left = left.max(start);
        right = right.min(end);
    }
    if let Some((start, end)) = vertical {
        top = top.max(start);
        bottom = bottom.min(end);
    }
    (right > left && bottom > top).then(|| PageRect::new(CssPixelRect::new(left, top, right - left, bottom - top)))
}

/// Where the text of the lines that `root` lays out sits, fragment by fragment, if it lays out any.
fn line_text_rects(layout_arena: &impl PaintRead, root: NodeSlotId) -> Vec<PageRect> {
    if !crate::painting::node_painting::has_lines(layout_arena, root) {
        return Vec::new();
    }
    let side = layout_arena.committed_side_data(root);
    let positions = paintable_geometry::LineRootPagePositions::new(layout_arena, root);
    side.fragments()
        .iter()
        .filter(|fragment| fragment.glyph_run.is_some())
        .map(|fragment| {
            positions
                .of_line(side.lines(), fragment.line_index as usize)
                .place(crate::painting::text_fragment::rect_in_containing_block(fragment))
        })
        .collect()
}

fn decoration_overflow_rects(
    layout_arena: &impl PaintRead,
    node: NodeSlotId,
    purpose: OverflowPurpose,
) -> Vec<PageRect> {
    let Some(style) = layout_arena.node_style_if_live(node) else {
        return Vec::new();
    };
    let shadows = style.effects().box_shadows.as_slice();
    let outline = match purpose {
        OverflowPurpose::CssMask => style_queries::outline_geometry(style),
        OverflowPurpose::SvgFilter => None,
    };
    if outline.is_none() && shadows.iter().all(|layer| layer.is_inner()) {
        return Vec::new();
    }
    let mut rects = Vec::new();
    for border_box in paintable_geometry::page_border_box_rects_of_fragments(layout_arena, node) {
        let border_box = border_box.on_page();
        if let Some(outline) = outline {
            let (rect, _) = crate::painting::record::paint::outline::outline_border_geometry(
                outline.width,
                style.misc_layout().outline_offset,
                border_box,
                BorderRadii::default(),
            );
            rects.push(PageRect::new(rect));
        }
        for layer in shadows.iter().filter(|layer| !layer.is_inner()) {
            let geometry =
                crate::painting::record::paint::shadow::box_shadow_layer_geometry(layer, border_box, border_box);
            // A blur reaches three standard deviations (half the blur radius each) out, and the spread, which can be
            // negative, moves the shadow's edge in or out before that.
            let blur_reach = CssPixels::nearest_value_for_f32((geometry.blur_radius.to_float() * 1.5).ceil());
            let reach = blur_reach + geometry.spread_distance;
            let rect = geometry
                .content_rect
                .inflated(reach, reach, reach, reach)
                .translated(geometry.offset_x, geometry.offset_y);
            if rect.width > CssPixels::default() && rect.height > CssPixels::default() {
                rects.push(PageRect::new(rect));
            }
        }
    }
    rects
}

fn published_svg_filter(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    space: Space,
    kind: crate::painting::svg_paint_resources::SvgPaintResourceKind,
    style: ComputedValuesView<'_>,
    device_pixels_per_css_pixel: f64,
) -> crate::painting::host::visual_context::ResolvedSvgFilter {
    let Some(published) = layout_arena.published_svg_filter(slot, kind) else {
        return crate::painting::host::visual_context::ResolvedSvgFilter {
            failed: true,
            ..Default::default()
        };
    };
    if published.failed {
        return crate::painting::host::visual_context::ResolvedSvgFilter {
            failed: true,
            ..Default::default()
        };
    }
    let mut builder = crate::painting::svg_filter::SvgFilterGraphBuilder::new(device_pixels_per_css_pixel);
    if layout_arena.paintable_row_is_populated(slot) {
        if kind == crate::painting::svg_paint_resources::SvgPaintResourceKind::Filter {
            builder.set_target(
                svg_filter_target(layout_arena, slot, space, published.region),
                style.image_rendering(),
            );
        } else {
            // FIXME: Resolve the filter region and subregions of a backdrop filter too, once it's settled what they're
            //        relative to there. Until then, an feImage draws over the box.
            let content_box = paintable_geometry::page_rect(layout_arena, slot).in_space(space);
            let scale = device_pixels_per_css_pixel as f32;
            let image_rect = libgfx_rust::enclosing_int_rect(libgfx_rust::FloatRect::new(
                content_box.x.to_float() * scale,
                content_box.y.to_float() * scale,
                content_box.width.to_float() * scale,
                content_box.height.to_float() * scale,
            ));
            builder.set_image_rect_without_target(image_rect.to_float(), style.image_rendering());
        }
    }
    for primitive in published.primitives.iter().cloned() {
        builder.push(primitive);
    }
    crate::painting::host::visual_context::ResolvedSvgFilter {
        failed: false,
        filter: builder.finish(),
        svg_filter_bounds: svg_filter_bounds(layout_arena, slot)
            .map(|bounds| crate::layout::used_values::FfiCssPixelRect::from(bounds.in_space(space)))
            .into(),
    }
}

/// A box's effects, and the bounds of the SVG filter it references. A filter can be referenced and still have no
/// bounds (on a box with an empty border box, e.g.). Both are in the space the box paints in.
pub(crate) struct ResolvedEffects {
    pub(crate) effects: Option<EffectsData>,
    pub(crate) svg_filter_bounds: Option<crate::layout::used_values::FfiCssPixelRect>,
}

// https://www.w3.org/TR/compositing-1/#csscompositingrules
// Everything in CSS that creates a stacking context must be considered an ‘isolated’ group.
/// `paints_own_filter_layer` tells whether the box's own filter or backdrop-filter resolved to something it paints.
fn stacking_context_needs_isolation(
    arena: &impl PaintRead,
    slot: NodeSlotId,
    establishes_stacking_context: bool,
    paints_own_filter_layer: bool,
) -> bool {
    // NB: The document root already paints inside the viewport's isolated group. A top layer element is a child of
    //     the viewport too, but it is not the root.
    if !establishes_stacking_context
        || !arena.may_need_isolation_for_descendants()
        || style_queries::node_is_root_element(arena, slot)
    {
        return false;
    }
    // https://drafts.fxtf.org/filter-effects-2/#BackdropRoot
    // A Backdrop Root bounds the backdrop its backdrop-filter descendants read, so it paints them into a group of its
    // own. One with opacity, a blend mode, or a filter or backdrop-filter that it paints already paints into a layer,
    // which does that. An invisible box paints no backdrop-filter of its own, though its visible descendants paint
    // theirs.
    if !paints_own_filter_layer
        && arena.node_style_if_live(slot).is_some_and(|style| {
            let effects = style.effects();
            style_queries::is_backdrop_root(arena, slot, style)
                && effects.opacity == 1.0
                && effects.mix_blend_mode == crate::css::css_enums::mix_blend_mode::NORMAL
        })
        && has_backdrop_filter_below_backdrop_root(arena, slot)
    {
        return true;
    }
    // NB: A group without blending descendants can paint directly into its backdrop.
    has_blending_descendants(arena, slot)
}

/// Whether the box in `slot` is an SVG shape without any segments, or an SVG image without an area.
fn svg_geometry_disables_rendering(arena: &impl PaintRead, slot: NodeSlotId) -> bool {
    match arena.node_kind_if_live(slot) {
        Some(NodeKind::SVGGeometryBox) => {
            paintable_geometry::committed_svg_path(arena, slot).is_none_or(|path| path.path.is_empty())
        }
        Some(NodeKind::SVGImageBox) => {
            paintable_geometry::committed_svg_geometry(arena, slot).is_some_and(|geometry| {
                geometry.object_bounding_box.width <= 0.0 || geometry.object_bounding_box.height <= 0.0
            })
        }
        _ => false,
    }
}

fn has_blending_descendants(arena: &impl PaintRead, slot: NodeSlotId) -> bool {
    let mut found = false;
    arena.for_each_node_in_layout_subtree_in_pre_order_with_pruning(slot, |descendant| {
        if descendant == slot {
            return true;
        }
        if arena
            .node_style_if_live(descendant)
            .is_some_and(|style| style.effects().mix_blend_mode != crate::css::css_enums::mix_blend_mode::NORMAL)
        {
            found = true;
        }
        !found && !style_queries::establishes_stacking_context(arena, descendant)
    });
    found
}

/// Whether a box below `root` has a backdrop-filter whose backdrop reaches up to `root`, past no Backdrop Root nearer to
/// it.
fn has_backdrop_filter_below_backdrop_root(arena: &impl PaintRead, root: NodeSlotId) -> bool {
    let mut found = false;
    arena.for_each_node_in_layout_subtree_in_pre_order_with_pruning(root, |descendant| {
        if found {
            return false;
        }
        if descendant == root {
            return true;
        }
        let Some(style) = arena.node_style_if_live(descendant) else {
            return true;
        };
        if style.effects().backdrop_filter.operations.length != 0 {
            found = true;
            return false;
        }
        !style_queries::is_backdrop_root(arena, descendant, style)
    });
    found
}

/// Resolves a box's effects, which apply in `space`, or `None` for a box without style.
pub(crate) fn resolve_effects_data(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    space: Space,
    device_pixels_per_css_pixel: f64,
    force_dark: bool,
    establishes_stacking_context: bool,
) -> Option<ResolvedEffects> {
    use crate::css::css_enums::mix_blend_mode;
    let style = layout_arena.node_style_if_live(slot)?;
    let effects_values = style.effects();
    // AD-HOC: Force-dark darkens a light backdrop but leaves photos as authored, so a darkening blend of a box with no
    //         background color of its own (a photo multiplied onto a white tile, e.g.) would come out near black.
    //         While force-dark applies, such a box composites normally, though still as a group of its own for the
    //         blending inside it. A box with its own color is a tint, and keeps its blend mode.
    let blend_darkens = matches!(
        effects_values.mix_blend_mode,
        mix_blend_mode::MULTIPLY | mix_blend_mode::DARKEN | mix_blend_mode::COLOR_BURN | mix_blend_mode::PLUS_DARKER
    );
    let mix_blend_mode = if force_dark && blend_darkens && libgfx_rust::Color(style.background_color()).alpha() == 0 {
        mix_blend_mode::NORMAL
    } else {
        effects_values.mix_blend_mode
    };
    let mut svg_filter_bounds = None;
    let filter = if crate::painting::css_filter::contains_url(&effects_values.filter) {
        // NB: A filter can draw without any source graphic, but not for an element whose geometry disables rendering.
        if svg_geometry_disables_rendering(layout_arena, slot) {
            return Some(ResolvedEffects {
                effects: None,
                svg_filter_bounds: None,
            });
        }
        let resolved_svg_filter = published_svg_filter(
            layout_arena,
            slot,
            space,
            crate::painting::svg_paint_resources::SvgPaintResourceKind::Filter,
            style,
            device_pixels_per_css_pixel,
        );
        svg_filter_bounds = resolved_svg_filter
            .svg_filter_bounds
            .has_value
            .then_some(resolved_svg_filter.svg_filter_bounds.value);
        crate::painting::css_filter::serialize_filter_with_resolved_svg(
            &effects_values.filter,
            resolved_svg_filter,
            device_pixels_per_css_pixel,
        )
        .map(std::sync::Arc::new)
    } else {
        crate::painting::css_filter::serialize_non_url_filter(&effects_values.filter, device_pixels_per_css_pixel)
            .map(std::sync::Arc::new)
    };
    let backdrop_filter = compute_backdrop_filter_data(layout_arena, slot, space, style, device_pixels_per_css_pixel);
    let isolation = stacking_context_needs_isolation(
        layout_arena,
        slot,
        establishes_stacking_context,
        filter.is_some() || backdrop_filter.is_some(),
    ) || (mix_blend_mode != effects_values.mix_blend_mode
        && has_blending_descendants(layout_arena, slot))
        // NB: SVG boxes don't establish stacking contexts, but isolation still makes groups of them.
        || (effects_values.isolation == crate::css::css_enums::isolation::ISOLATE
            && layout_arena.may_need_isolation_for_descendants()
            && layout_arena
                .node_kind_if_live(slot)
                .is_some_and(crate::painting::node_painting::is_svg)
            && has_blending_descendants(layout_arena, slot));
    let keeps_effects_node_for_later_values = layout_arena
        .node_has_compositor_animation_frame(slot, crate::layout::node_data::CompositorAnimationFrameKind::Opacity)
        || style_queries::will_change_promotes_effects_node(style);
    if !isolation
        && filter.is_none()
        && backdrop_filter.is_none()
        && effects_values.opacity == 1.0
        && mix_blend_mode == mix_blend_mode::NORMAL
        && !keeps_effects_node_for_later_values
    {
        return Some(ResolvedEffects {
            effects: None,
            svg_filter_bounds,
        });
    }
    let effects = EffectsData {
        isolation,
        opacity: effects_values.opacity,
        blend_mode: mix_blend_mode_to_compositing_and_blending_operator(mix_blend_mode),
        filter,
        backdrop_filter,
    };
    let needs_effects_node = effects.needs_layer() || keeps_effects_node_for_later_values;
    Some(ResolvedEffects {
        effects: needs_effects_node.then_some(effects),
        svg_filter_bounds,
    })
}

// https://drafts.fxtf.org/filter-effects-2/#BackdropFilterProperty
fn compute_backdrop_filter_data(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    space: Space,
    style: ComputedValuesView<'_>,
    device_pixels_per_css_pixel: f64,
) -> Option<super::BackdropFilterData> {
    let backdrop_filter = &style.effects().backdrop_filter;
    if backdrop_filter.operations.length == 0 {
        return None;
    }
    // NB: The filtered backdrop is part of the box's own painting, so an invisible box shows none of it, even when
    //     its visible descendants still paint.
    if style.visibility() != css_enums::visibility::VISIBLE {
        return None;
    }
    let converter = DevicePixelConverter::new(device_pixels_per_css_pixel);
    let region =
        converter.rounded_device_rect(paintable_geometry::page_border_box_rect(layout_arena, slot).in_space(space));
    if region.is_empty() {
        return None;
    }
    let filter = if crate::painting::css_filter::contains_url(backdrop_filter) {
        let resolved_svg_filter = published_svg_filter(
            layout_arena,
            slot,
            space,
            crate::painting::svg_paint_resources::SvgPaintResourceKind::BackdropFilter,
            style,
            device_pixels_per_css_pixel,
        );
        crate::painting::css_filter::serialize_filter_with_resolved_svg(
            backdrop_filter,
            resolved_svg_filter,
            device_pixels_per_css_pixel,
        )
    } else {
        crate::painting::css_filter::serialize_non_url_filter(backdrop_filter, device_pixels_per_css_pixel)
    }?;
    Some(super::BackdropFilterData {
        filter: std::sync::Arc::new(filter),
        region,
        corner_radii: border_radii_data(style, layout_arena, slot).as_corners(&converter),
    })
}

/// Whether the mask layers or mask border of the box at `slot` mask it. Only a CSS box or an outermost svg element knows
/// which mask box each of its layers that name a mask element paints, so no other box masks by such layers alone.
fn css_mask_layers_paint(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    mask: &crate::css::computed_value_types::MaskValues,
) -> bool {
    style_queries::mask_layers_have_image(mask)
        || style_queries::mask_border_has_image(mask)
        || (style_queries::is_multi_layer_mask_with_url(mask)
            && style_queries::is_clipped_as_css_box(layout_arena, slot))
}

pub(super) struct MaskLayerPresenceEntry {
    pub origin: super::MaskLayerOrigin,
    pub area: CssPixelRect,
    pub kind: libgfx_rust::MaskKind,
}

/// The masks of the box at `slot`, outermost first, with their areas in `space`. Gathering the facts of a box is the one place that asks: what
/// records the content of the masks and what hit tests the box read the answer from there.
pub(super) fn mask_layer_presence(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    space: Space,
    establishes_stacking_context: bool,
) -> Vec<MaskLayerPresenceEntry> {
    use super::MaskLayerOrigin;
    let mut layers = Vec::new();
    if establishes_stacking_context
        && let Some(style) = layout_arena.node_style_if_live(slot)
        && css_mask_layers_paint(layout_arena, slot, style.mask())
        && layout_arena
            .node_kind_if_live(slot)
            .is_some_and(node_painting::has_paintable)
    {
        let mut area = paintable_geometry::page_border_box_rect(layout_arena, slot);
        // NB: mask-clip does not clip a mask layer that names a mask element, whose masking area can extend beyond
        //     the border box.
        if style_queries::is_multi_layer_mask_with_url(style.mask()) {
            for child in layout_arena.children(slot) {
                if layout_arena.node_kind_if_live(child) == Some(NodeKind::SVGMaskBox)
                    && let Some(mask_area) = crate::painting::svg_masking::css_box_mask_area(layout_arena, slot, child)
                {
                    area.unite(mask_area);
                }
            }
        }
        // NB: mask-border-outset can extend the mask border image area beyond the border box.
        //     https://drafts.csswg.org/css-masking-1/#the-mask-border-outset
        if style_queries::mask_border_has_image(style.mask()) {
            use crate::painting::record::paint::{border, border_image};
            let border_widths = border::present_css_border_widths(
                style,
                paintable_geometry::committed_border(layout_arena, slot),
                border::ALL_PIECE_EDGES,
            );
            area.unite(area.map(|area| {
                border_image::nine_piece_image_area(
                    border_image::mask_border_values(style),
                    area,
                    border_widths,
                    border::ALL_PIECE_EDGES,
                )
            }));
        }
        if node_painting::is_fragmented_inline(layout_arena, slot) {
            crate::painting::client_rects::for_each_interrupting_block_rect(layout_arena, slot, |rect| {
                area.unite(rect);
            });
        }
        if style_queries::handle_value(&style.mask().mask_clip).is_some_and(|clips| {
            style_queries::comma_items(clips).iter().any(|clip| {
                matches!(
                    clip,
                    StyleValueData::Keyword {
                        keyword: css_enums::keyword::NO_CLIP
                    }
                )
            })
        }) {
            include_mask_overflow(layout_arena, slot, &mut area);
        }
        layers.push(MaskLayerPresenceEntry {
            origin: MaskLayerOrigin::CssMaskLayers,
            area: area.in_space(space),
            kind: libgfx_rust::MaskKind::Alpha,
        });
    }
    let svg_target = layout_arena
        .node_kind_if_live(slot)
        .is_some_and(node_painting::supports_svg_masking);
    let mask_area = if svg_target {
        crate::painting::svg_masking::mask_area(layout_arena, slot).map(PageRect::new)
    } else if let Some(style) = layout_arena.node_style_if_live(slot)
        && style_queries::mask_source_is_url(style.mask())
        && layout_arena.node_generated_for(slot) == 0
        && !style_queries::is_anonymous(layout_arena, slot)
        && layout_arena.node_kind_if_live(slot).is_some_and(|kind| match kind {
            NodeKind::SVGSVGBox => style_queries::is_clipped_as_css_box(layout_arena, slot),
            _ => !node_facts::kind_is_replaced_box(kind),
        })
        && !style.display().is_table_inside()
        && !style.display().is_internal_table()
    {
        let area = crate::painting::svg_masking::mask_area(layout_arena, slot).unwrap_or_default();
        Some(
            paintable_geometry::page_border_box_rect(layout_arena, slot)
                .location()
                .place(area),
        )
    } else {
        None
    };
    if let Some(area) = mask_area {
        layers.push(MaskLayerPresenceEntry {
            origin: MaskLayerOrigin::SvgMask,
            area: area.in_space(space),
            kind: crate::painting::svg_masking::mask_kind(layout_arena, slot),
        });
    }
    if svg_target {
        if let Some(clip_area) = crate::painting::svg_masking::clip_area(layout_arena, slot) {
            layers.push(MaskLayerPresenceEntry {
                origin: MaskLayerOrigin::SvgClip,
                area: PageRect::new(clip_area).in_space(space),
                kind: libgfx_rust::MaskKind::Alpha,
            });
        }
    } else if layout_arena
        .node_style_if_live(slot)
        .is_some_and(|style| style_queries::clip_path_is_url(style.mask()))
        && let Some(clip_area) = crate::painting::svg_masking::css_box_clip_path_mask_area(layout_arena, slot)
    {
        let border_box = paintable_geometry::page_border_box_rect(layout_arena, slot);
        layers.push(MaskLayerPresenceEntry {
            origin: MaskLayerOrigin::SvgClip,
            area: border_box.location().place(clip_area).in_space(space),
            kind: libgfx_rust::MaskKind::Alpha,
        });
    }
    layers
}

pub(crate) fn backface_hidden(layout_arena: &impl PaintRead, node: NodeSlotId) -> bool {
    use crate::css::css_enums::backface_visibility;
    let Some(style) = layout_arena.node_style_if_live(node) else {
        return false;
    };
    style.transform().backface_visibility == backface_visibility::HIDDEN
        && style_queries::is_transformable(layout_arena, node)
}

pub(crate) fn may_have_clip(layout_arena: &impl PaintRead, node: NodeSlotId) -> bool {
    use crate::css::css_enums::{content_visibility, overflow};
    let Some(style) = layout_arena.node_style_if_live(node) else {
        return false;
    };
    let box_values = style.box_values();
    style.overflow_x() != overflow::VISIBLE
        || style.overflow_y() != overflow::VISIBLE
        || box_values.paint_containment
        || style.content_visibility() == content_visibility::AUTO
        || style_queries::is_svg_document_element(layout_arena, node)
}

/// Whether a box's overflow clips in both axes, which is when its clipping region follows its corners.
pub(crate) fn overflow_clips_both_axes(layout_arena: &impl PaintRead, slot: NodeSlotId) -> bool {
    use crate::css::css_enums::overflow;
    layout_arena.node_style_if_live(slot).is_some_and(|style| {
        let (overflow_x, overflow_y) = used_overflow(layout_arena, slot, style);
        overflow_x != overflow::VISIBLE && overflow_y != overflow::VISIBLE
    })
}

/// The overflow-x and overflow-y values a box clips its content with, after paint containment.
pub(crate) fn used_overflow(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    style: crate::css::computed_value_views::ComputedValuesView<'_>,
) -> (u8, u8) {
    use crate::css::css_enums::{content_visibility, overflow};
    let node = slot;
    let box_values = style.box_values();
    let mut overflow_x = style.overflow_x();
    let mut overflow_y = style.overflow_y();

    // INTEROP: The overflow of the root element propagates to the viewport, which leaves the svg element of a
    //          standalone SVG document unclipped, but other engines clip it to its viewport all the same.
    if style_queries::is_svg_document_element(layout_arena, node) {
        if overflow_x == overflow::VISIBLE {
            overflow_x = overflow::HIDDEN;
        }
        if overflow_y == overflow::VISIBLE {
            overflow_y = overflow::HIDDEN;
        }
    }

    let style_has_paint_containment =
        box_values.paint_containment || style.content_visibility() == content_visibility::AUTO;
    // https://drafts.csswg.org/css-contain-2/#paint-containment
    // 1. The contents of the element including any ink or scrollable overflow must be clipped to the overflow clip
    // edge of the paint containment box, taking corner clipping into account. This does not include the creation of
    // any mechanism to access or indicate the presence of the clipped content; nor does it inhibit the creation of
    // any such mechanism through other properties, such as overflow, resize, or text-overflow.
    // NOTE: This clipping shape respects overflow-clip-margin, allowing an element with paint containment
    // to still slightly overflow its normal bounds.
    if style_has_paint_containment && style_queries::has_paint_containment(layout_arena, node, style) {
        // NOTE: The behavior described in this paragraph is equivalent to changing 'overflow-x: visible' into
        // 'overflow-x: clip' and 'overflow-y: visible' into 'overflow-y: clip' at used value time, while leaving
        // other values of 'overflow-x' and 'overflow-y' unchanged.
        if overflow_x == overflow::VISIBLE {
            overflow_x = overflow::CLIP;
        }
        if overflow_y == overflow::VISIBLE {
            overflow_y = overflow::CLIP;
        }
    }
    (overflow_x, overflow_y)
}

/// The range of each axis that a box's overflow clip keeps, in CSS pixels.
pub(crate) struct OverflowClipRanges {
    pub horizontal: Option<(CssPixels, CssPixels)>,
    pub vertical: Option<(CssPixels, CssPixels)>,
}

/// The ranges in `space`, or `None` when the box clips neither axis.
pub(crate) fn overflow_clip_ranges(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    space: Space,
) -> Option<OverflowClipRanges> {
    use crate::css::css_enums::overflow;
    let style = layout_arena.node_style_if_live(slot)?;
    let (overflow_x, overflow_y) = used_overflow(layout_arena, slot, style);

    // https://drafts.csswg.org/css-overflow-3/#propdef-overflow
    // 'clip'
    // This value indicates that the box’s content is clipped to its overflow clip edge
    let has_hidden_overflow = overflow_x != overflow::VISIBLE || overflow_y != overflow::VISIBLE;
    if !has_hidden_overflow || !overflow_property_applies(layout_arena, slot) {
        return None;
    }

    let padding_box = paintable_geometry::page_padding_box_rect(layout_arena, slot).in_space(space);
    let overflow_clip_edge = overflow_clip_edge_rect(style, layout_arena, slot).in_space(space);
    Some(OverflowClipRanges {
        horizontal: match overflow_x {
            overflow::VISIBLE => None,
            overflow::CLIP => Some((overflow_clip_edge.x, overflow_clip_edge.x + overflow_clip_edge.width)),
            _ => Some((padding_box.x, padding_box.x + padding_box.width)),
        },
        vertical: match overflow_y {
            overflow::VISIBLE => None,
            overflow::CLIP => Some((overflow_clip_edge.y, overflow_clip_edge.y + overflow_clip_edge.height)),
            _ => Some((padding_box.y, padding_box.y + padding_box.height)),
        },
    })
}

const OVERFLOW_CLIP_EXTENT_LIMIT: i32 = crate::css::css_pixels::MAX_INTEGER_VALUE / 2;

/// The rect a box's overflow clips its content to, in `space`, unbounded along an axis it does not clip.
pub(crate) fn overflow_clip_rect(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    space: Space,
) -> Option<CssPixelRect> {
    let ranges = overflow_clip_ranges(layout_arena, slot, space)?;
    // NB: An axis that is not clipped must extend into negative coordinates too, since content can be laid out above or
    //     to the left of the origin (e.g. inside a scroll container with flex-direction: column-reverse). Half the
    //     range on each side keeps the rect's size from saturating.
    let extent_limit = CssPixels::from_integer(i64::from(OVERFLOW_CLIP_EXTENT_LIMIT));
    let (left, right) = ranges.horizontal.unwrap_or((-extent_limit, extent_limit));
    let (top, bottom) = ranges.vertical.unwrap_or((-extent_limit, extent_limit));
    Some(CssPixelRect::new(left, top, right - left, bottom - top))
}

fn svg_marker_clip_rect(layout_arena: &impl PaintRead, slot: NodeSlotId, scale: f32) -> Option<libgfx_rust::FloatRect> {
    fn clip_axis(range: ClipExtent, box_start: CssPixels, box_size: CssPixels, viewport_size: f32) -> (f32, f32) {
        let Some((start, end)) = range else {
            let limit = OVERFLOW_CLIP_EXTENT_LIMIT as f32;
            return (-limit, 2.0 * limit);
        };

        // NB: Scaling a marker by the stroke width magnifies any rounding error. Measure the clip relative to
        //     the rounded content box and apply the adjustment to the original viewport.
        let offset = start - box_start;
        let clip_size = end - start;
        let size_adjustment = clip_size - box_size;
        (offset.to_float(), viewport_size + size_adjustment.to_float())
    }

    let ranges = overflow_clip_ranges(layout_arena, slot, Space::PAGE)?;
    let content = paintable_geometry::page_rect(layout_arena, slot).on_page();
    let viewport = paintable_geometry::svg_marker_viewport(layout_arena, slot);
    let (x, width) = clip_axis(ranges.horizontal, content.x, content.width, viewport.width);
    let (y, height) = clip_axis(ranges.vertical, content.y, content.height, viewport.height);
    Some(libgfx_rust::FloatRect::new(
        x * scale,
        y * scale,
        width * scale,
        height * scale,
    ))
}

/// The rect a box's overflow clips its content to, in device pixels, but not rounded to whole ones. That's for a box
/// whose own space is scaled along with its content, so that rounding the rect there would move its edges on screen.
pub(crate) fn unrounded_overflow_clip_rect(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    space: Space,
    pixel_ratio: f64,
) -> Option<libgfx_rust::FloatRect> {
    let scale = pixel_ratio as f32;
    if layout_arena.node_kind_if_live(slot) == Some(NodeKind::SVGMarkerBox) {
        return svg_marker_clip_rect(layout_arena, slot, scale);
    }
    let rect = overflow_clip_rect(layout_arena, slot, space)?;
    Some(libgfx_rust::FloatRect::new(
        rect.x.to_float() * scale,
        rect.y.to_float() * scale,
        rect.width.to_float() * scale,
        rect.height.to_float() * scale,
    ))
}

pub(crate) fn overflow_clip(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    space: Space,
) -> Option<(CssPixelRect, BorderRadii)> {
    let clip_rect = overflow_clip_rect(layout_arena, slot, space)?;
    let kind = layout_arena.node_kind_if_live(slot);
    let style = layout_arena.node_style_if_live(slot)?;

    // https://drafts.csswg.org/css-overflow-3/#corner-clipping
    // As mentioned in CSS Backgrounds 3 § 4.3 Corner Clipping, the clipping region established by 'overflow' can be
    // rounded:
    // - When 'overflow-x' and 'overflow-y' compute to 'hidden', 'scroll', or 'auto', the clipping region is rounded
    //   based on the border radius, adjusted to the padding edge, as described in CSS Backgrounds 3 § 4.2 Corner
    //   Shaping.
    // - When both 'overflow-x' and 'overflow-y' compute to 'clip', the clipping region is rounded as described in § 3.2
    //   Expanding Clipping Bounds: the 'overflow-clip-margin' property.
    // - However, when one of 'overflow-x' or 'overflow-y' computes to 'clip' and the other computes to 'visible', the
    //   clipping region is not rounded.
    // FIXME: Adjust the border radii for the overflow-clip-margin case.
    //        (see https://drafts.csswg.org/css-overflow-4/#valdef-overflow-clip-margin-length-0 )
    // INTEROP: A single-line text field clips its contents to its padding box without rounding the corners, so that
    //         text selected at the edge of a short field with rounded corners keeps its square highlight.
    // NB: The overflow clip of a marker or a symbol follows its rectangular SVG viewport.
    let has_rectangular_clip = matches!(
        kind,
        Some(NodeKind::TextInputBox | NodeKind::SVGMarkerBox | NodeKind::SVGGraphicsBox)
    );
    let radii = if !has_rectangular_clip && overflow_clips_both_axes(layout_arena, slot) {
        padding_edge_border_radii(style, layout_arena, slot)
    } else {
        BorderRadii::default()
    };
    Some((clip_rect, radii))
}

pub(crate) fn compute_clip_data(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    space: Space,
    pixel_ratio: f64,
) -> Option<ClipData> {
    let converter = DevicePixelConverter::new(pixel_ratio);
    let (clip_rect, radii) = overflow_clip(layout_arena, slot, space)?;
    let is_css_box = layout_arena.node_kind_if_live(slot) == Some(NodeKind::SVGForeignObjectBox)
        || style_queries::is_clipped_as_css_box(layout_arena, slot);
    let rect = if is_css_box {
        converter.rounded_device_rect(clip_rect).to_float()
    } else {
        unrounded_overflow_clip_rect(layout_arena, slot, space, pixel_ratio)?
    };
    Some(ClipData {
        rect,
        corner_radii: radii.as_corners(&converter),
        mode: super::ClipMode::Intersect,
    })
}
