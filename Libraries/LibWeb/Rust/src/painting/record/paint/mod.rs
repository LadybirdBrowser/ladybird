/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::painting::paint_read::{GeometryRead, PaintRead};
use crate::painting::record::trace::Observer;

pub mod background;
pub(crate) mod background_context;
pub mod background_resolution;
pub mod border;
pub mod border_image;
pub mod column_rule;
pub mod fieldset;
pub mod find_in_page_overlay;
pub mod form_controls;
pub mod frameset;
pub mod gap_decorations;
pub mod gradient_resolution;
pub mod inline_box;
pub mod inspector_overlay;
pub mod math;
pub mod outline;
pub mod overlay;
pub mod replaced;
pub mod shadow;
pub mod svg;
pub mod table_backgrounds;
pub mod table_borders;
pub mod text;
pub mod text_decoration;
pub(crate) mod text_emphasis;

use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_pixels::CssPixels;
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::painting::node_painting;
use crate::painting::paintable_geometry;
use crate::painting::record::{BasePaintFacts, PaintPhase, PaintRecorder};
use crate::painting::style_queries;

pub(crate) fn paint_phase_mask<O: Observer>(
    recorder: &PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    style: ComputedValuesView<'_>,
    facts: &BasePaintFacts,
) -> u8 {
    let kind = recorder.source.node_kind_if_live(paintable);
    // SVG painters also track dependencies on other elements, even in phases that
    // produce no commands. Keep those painters on their regular path.
    if kind.is_some_and(node_painting::is_svg) {
        return (1 << PaintPhase::COUNT) - 1;
    }

    let mut phases = PaintPhase::TableCollapsedBorder.bit();
    // Foreground painting includes visible descendants of hidden line containers.
    if may_paint_foreground(recorder, paintable, kind) {
        phases |= PaintPhase::Foreground.bit();
    }
    let has_background_to_paint = || {
        background_resolution::has_background_to_paint(
            recorder.source,
            paintable,
            recorder.inputs.uncaptured.root_background_source,
        )
    };
    if !facts.is_visible {
        if table_backgrounds::paints_background_in_cells(recorder.display(paintable)) && has_background_to_paint() {
            phases |= PaintPhase::Background.bit();
        }
        return phases;
    }
    if !facts.empty_cells_property_applies {
        if facts.has_backdrop_filter || facts.has_box_shadow || has_background_to_paint() {
            phases |= PaintPhase::Background.bit();
        }
        // A border shape fills the area between its two shapes even without border widths.
        if facts.paints_border_image
            || style_queries::has_css_borders(style)
            || crate::painting::border_shape::has_border_shape(style)
            || facts.paints_column_rules
            || facts.paints_gap_decorations
        {
            phases |= PaintPhase::Border.bit();
        }
    }
    // Images paint focused image-map area outlines independently of their own outline, and the assistive-technology
    // focus target paints its ring whether or not it has a CSS outline.
    if kind == Some(NodeKind::ImageBox)
        || Some(paintable) == recorder.inputs.accessibility_focus_target
        || style_queries::outline_geometry(style).is_some()
    {
        phases |= PaintPhase::Outline.bit();
    }
    if kind == Some(NodeKind::Viewport)
        || recorder.data(paintable).own_scroll_node_index
            != crate::painting::display_list::commands::VISUAL_VIEWPORT_NODE_INDEX
        || crate::painting::chrome_geometry::has_resizer(recorder.source, paintable)
    {
        phases |= PaintPhase::Overlay.bit();
    }
    phases
}

/// Whether [`paint_box_phase`] may record anything in the foreground phase of a box that is not an SVG one. The boxes
/// inside it paint their own foregrounds, and so does text that is a producer of its own.
fn may_paint_foreground<O: Observer>(
    recorder: &PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    kind: Option<NodeKind>,
) -> bool {
    let source = recorder.source;
    if node_painting::is_fragmented_inline(source, paintable) {
        return true;
    }
    if !node_painting::has_lines(source, paintable) {
        return !matches!(kind, Some(NodeKind::Box | NodeKind::AudioBox));
    }
    let paints_fragments = !source.committed_side_data(paintable).fragments().is_empty()
        && !crate::painting::paint_order_plan::text_fragments_are_producers(source, paintable);
    paints_fragments
        || text::caret_is_in(recorder, paintable, None)
        || paintable_geometry::committed_math_paint_data(source, paintable).is_some()
}

pub(crate) fn paint<O: Observer>(recorder: &mut PaintRecorder<'_, O>, paintable: NodeSlotId, phase: PaintPhase) {
    recorder
        .recorder
        .begin_record_origin(paintable, crate::painting::record::trace::paint_phase_name(phase));
    paint_box_phase(recorder, paintable, phase);
    recorder.recorder.end_record_origin();
}

fn paint_box_phase<O: Observer>(recorder: &mut PaintRecorder<'_, O>, paintable: NodeSlotId, phase: PaintPhase) {
    let Some(kind) = recorder.source.node_kind_if_live(paintable) else {
        return;
    };
    if node_painting::is_fragmented_inline(recorder.source, paintable) {
        inline_box::paint(recorder, paintable, phase);
        return;
    }
    if node_painting::has_lines(recorder.source, paintable) {
        if kind == NodeKind::SVGForeignObjectBox && !recorder.is_visible(paintable) {
            return;
        }
        paint_base(recorder, paintable, phase);
        if phase == PaintPhase::Foreground {
            let math_paint_data = paintable_geometry::committed_math_paint_data(recorder.source, paintable);
            if let Some(data) = &math_paint_data {
                math::paint_foreground(recorder, paintable, data);
            }
            if math_paint_data.is_some_and(|data| data.replaces_text) {
                // NB: The glyph of a stretched or large operator is painted instead of its text.
            } else if !crate::painting::paint_order_plan::text_fragments_are_producers(recorder.source, paintable) {
                text::paint_fragments_foreground(recorder, paintable);
            }
            // visibility: hidden on this block does not hide descendants that set visibility:
            // visible again, so fragments (and the caret between their glyphs) are filtered by
            // their own node's visibility instead.
            text::paint_cursor(recorder, paintable, None);
        }
        return;
    }
    match kind {
        NodeKind::Box | NodeKind::AudioBox => {
            paint_base(recorder, paintable, phase);
        }
        NodeKind::ImageBox
        | NodeKind::CanvasBox
        | NodeKind::VideoBox
        | NodeKind::CheckBox
        | NodeKind::RadioButton
        | NodeKind::NavigableContainerViewport => {
            if !recorder.is_visible(paintable) {
                return;
            }
            if crate::layout::node_facts::kind_is_non_devolvable_widget(kind) {
                // A non-devolvable widget keeps its native appearance whatever background it has. Layout already gave
                // it zero border widths, so only its background is left to skip.
                // https://drafts.csswg.org/css-ui/#non-devolvable
                paint_base_with(recorder, paintable, phase, |_, _| {});
            } else {
                paint_base(recorder, paintable, phase);
            }
            // https://drafts.csswg.org/css-contain-2/#valdef-content-visibility-hidden
            // The element skips its contents, which for a replaced element is what it replaces its contents with: its
            // image, canvas, video frame or the document of its navigable. Its own box still paints.
            let skips_contents =
                recorder.source.node_style_if_live(paintable).is_some_and(|style| {
                    style.content_visibility() == crate::css::css_enums::content_visibility::HIDDEN
                }) && !crate::layout::node_facts::kind_is_non_devolvable_widget(kind);
            if phase == PaintPhase::Foreground && !skips_contents {
                match kind {
                    NodeKind::ImageBox => replaced::paint_image_foreground(recorder, paintable),
                    NodeKind::CanvasBox => replaced::paint_canvas_foreground(recorder, paintable),
                    NodeKind::VideoBox => replaced::paint_video_foreground(recorder, paintable),
                    NodeKind::NavigableContainerViewport => {
                        replaced::paint_navigable_container_foreground(recorder, paintable);
                    }
                    NodeKind::CheckBox => form_controls::paint_check_box_foreground(recorder, paintable),
                    NodeKind::RadioButton => {
                        form_controls::paint_radio_button_foreground(recorder, paintable);
                    }
                    _ => unreachable!(),
                }
            }
        }
        NodeKind::FrameSetBox => {
            paint_base(recorder, paintable, phase);
            if phase == PaintPhase::Foreground && recorder.is_visible(paintable) {
                frameset::paint_frameset_borders(recorder, paintable);
            }
        }
        NodeKind::FieldSetBox => {
            if !recorder.is_visible(paintable) {
                return;
            }
            if phase != PaintPhase::Border {
                paint_base_with(recorder, paintable, phase, fieldset::paint_background);
                return;
            }
            let previous = set_own_background_as_contrast_backdrop(recorder, paintable);
            fieldset::paint_border(recorder, paintable);
            recorder.recorder.set_contrast_backdrop(previous);
        }
        NodeKind::SVGSVGBox
        | NodeKind::SVGGraphicsBox
        | NodeKind::SVGMaskBox
        | NodeKind::SVGClipBox
        | NodeKind::SVGMarkerBox
        | NodeKind::SVGPatternBox => paint_base(recorder, paintable, phase),
        NodeKind::SVGGeometryBox | NodeKind::SVGTextBox | NodeKind::SVGTextPathBox => {
            svg::paint_path(recorder, paintable, phase);
        }
        NodeKind::SVGImageBox => svg::paint_image_element(recorder, paintable, phase),
        NodeKind::Unset
        | NodeKind::BreakNode
        | NodeKind::WordBreakOpportunityNode
        | NodeKind::GeneratedTextNode
        | NodeKind::Node
        | NodeKind::TextNode => {}
        NodeKind::Viewport
        | NodeKind::BlockContainer
        | NodeKind::LegendBox
        | NodeKind::TableWrapper
        | NodeKind::TextAreaBox
        | NodeKind::TextInputBox
        | NodeKind::RangeInputBox
        | NodeKind::ListItemMarkerBox
        | NodeKind::SVGForeignObjectBox
        | NodeKind::ListItemBox
        | NodeKind::InlineNode => unreachable!("line and inline paintables are handled before kind dispatch"),
    }
}

pub(crate) fn paint_base<O: Observer>(recorder: &mut PaintRecorder<'_, O>, paintable: NodeSlotId, phase: PaintPhase) {
    paint_base_with(recorder, paintable, phase, background::paint_background);
}

pub(crate) fn paint_base_with<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    phase: PaintPhase,
    paint_background: fn(&mut PaintRecorder<'_, O>, NodeSlotId),
) {
    if phase == PaintPhase::Foreground {
        return;
    }
    let facts = recorder.base_paint_facts(paintable);
    if !facts.is_visible {
        if phase == PaintPhase::Background && table_backgrounds::paints_background_in_cells(recorder.display(paintable))
        {
            paint_background(recorder, paintable);
        }
        return;
    }
    let fragment_count = crate::painting::paintable_geometry::fragment_count(recorder.source, paintable);
    if phase == PaintPhase::Background && !facts.empty_cells_property_applies {
        paint_backdrop_filter(recorder, paintable, &facts);
        if fragment_count > 1 {
            paint_background_of_fragments(recorder, paintable, &facts, fragment_count);
        } else {
            paint_background(recorder, paintable);
            if facts.has_box_shadow
                && let Some(style) = recorder.source.node_style_if_live(paintable)
            {
                let border_box_rect = recorder.border_box_rect(paintable);
                let padding_box_rect = recorder.padding_box_rect(paintable);
                let border_radii = recorder.border_radii(paintable);
                shadow::paint_box_shadow(
                    recorder,
                    paintable,
                    style,
                    border_box_rect,
                    padding_box_rect,
                    border_radii,
                );
            }
        }
    }
    if phase == PaintPhase::Border && !facts.empty_cells_property_applies {
        let previous = set_own_background_as_contrast_backdrop(recorder, paintable);
        if !crate::painting::paintable_geometry::committed_uses_collapsing_borders_model(recorder.source, paintable) {
            if fragment_count > 1 {
                for index in 0..fragment_count {
                    let (border_box_rect, border_radii) = recorder.fragment_border_box(paintable, index);
                    border::paint_borders_from_style(
                        recorder,
                        paintable,
                        &facts,
                        crate::painting::paintable_geometry::committed_fragment_border(
                            recorder.source,
                            paintable,
                            index,
                        ),
                        border_box_rect,
                        border_radii,
                        crate::painting::paintable_geometry::committed_fragment_present_edges(
                            recorder.source,
                            paintable,
                            index,
                        ),
                    );
                }
            } else {
                border::paint_box_borders_from_style(recorder, paintable, &facts);
            }
        }
        if facts.paints_column_rules {
            let context = recorder.for_descendants_context(paintable);
            recorder.with_context(context, |recorder| column_rule::paint_column_rules(recorder, paintable));
        }
        if facts.paints_gap_decorations {
            let context = recorder.for_descendants_context(paintable);
            recorder.with_context(context, |recorder| {
                gap_decorations::paint_gap_decorations(recorder, paintable);
            });
        }
        recorder.recorder.set_contrast_backdrop(previous);
    }
    if phase == PaintPhase::TableCollapsedBorder {
        let previous = set_own_background_as_contrast_backdrop(recorder, paintable);
        table_borders::paint_table_borders(recorder, paintable);
        recorder.recorder.set_contrast_backdrop(previous);
    }
    if phase == PaintPhase::Outline {
        let previous = set_own_background_as_contrast_backdrop(recorder, paintable);
        outline::paint_outline_phase(recorder, paintable);
        recorder.recorder.set_contrast_backdrop(previous);
    }
    if phase == PaintPhase::Overlay {
        overlay::paint_overlay(recorder, paintable);
    }
}

fn paint_background_of_fragments<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    facts: &BasePaintFacts,
    fragment_count: usize,
) {
    use crate::painting::paintable_geometry;
    let source = recorder.source;
    let Some(style) = source.node_style_if_live(paintable) else {
        return;
    };
    let paints_background = background_resolution::has_background_to_paint(
        source,
        paintable,
        recorder.inputs.uncaptured.root_background_source,
    );
    let unbroken_edges = {
        let (_, padding, border) = paintable_geometry::unbroken_box_model(source, paintable);
        (padding, border)
    };
    let unbroken_block_size = style_queries::background_layers_have_image(style)
        .then(|| paintable_geometry::unbroken_border_box_size(source, paintable).height);
    let mut block_offset_in_unbroken_box = CssPixels::default();
    for index in 0..fragment_count {
        let (border_box_rect, border_radii) = recorder.fragment_border_box(paintable, index);
        if paints_background {
            let fragment = background::BackgroundBox {
                rect: border_box_rect,
                radii: border_radii,
            };
            let (area, edges, slice) = match unbroken_block_size {
                Some(height) => {
                    let rect = background_context::fragment_background_rect(
                        border_box_rect,
                        height,
                        &mut block_offset_in_unbroken_box,
                    );
                    (background::BackgroundBox::square(rect), unbroken_edges, Some(fragment))
                }
                None => (
                    fragment,
                    (
                        paintable_geometry::committed_fragment_padding(source, paintable, index),
                        paintable_geometry::committed_fragment_border(source, paintable, index),
                    ),
                    None,
                ),
            };
            background::paint_background_within(
                recorder,
                paintable,
                style,
                crate::painting::visual_context::BackgroundPart::Fragment(index),
                area,
                Some(edges),
                slice,
            );
        }
        if facts.has_box_shadow {
            let padding_box_rect = paintable_geometry::page_fragment_padding_box_rect(source, paintable, index)
                .in_space(recorder.space_inside(paintable));
            shadow::paint_box_shadow(
                recorder,
                paintable,
                style,
                border_box_rect,
                padding_box_rect,
                border_radii,
            );
        }
    }
}

/// Hands force-dark the color the box's borders and selections sit against: its own background as authored.
/// Returns the previous scope for the caller to restore.
fn set_own_background_as_contrast_backdrop<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
) -> Option<libgfx_rust::Color> {
    let backdrop = recorder
        .source
        .node_style_if_live(paintable)
        .map(|style| libgfx_rust::Color(style.background_color()));
    recorder.recorder.set_contrast_backdrop(backdrop)
}

pub(crate) fn paint_backdrop_filter<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    facts: &crate::painting::record::BasePaintFacts,
) {
    if !facts.has_backdrop_filter {
        return;
    }
    let region = recorder
        .converter
        .rounded_device_rect(recorder.border_box_rect(paintable));
    recorder.recorder.backdrop_filter_region(region);
}
