/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The lines the dump and the overlay of layers tell of a plan, and the layers the dump names for each record.

use super::{AnimatedNode, PlannedLayers, WhyEffectIsComposited};
use crate::display_list::layers::{
    EffectGroup, LayerContent, LayerIndex, NodeNamesFromIndices, VisualContextNodeNamer,
    WindowServerPresentationOfMedia, media_name,
};
use crate::display_list::reach::Reach;
use crate::display_list::storage::ListPosition;
use libgfx_rust::{CornerRadii, IntRect};

// The most note lines a plan holds, and the most bytes a line holds. A plan holds only the first lines, each cut to that
// length, to bound the overlay description the compositor keeps.
pub(super) const MAXIMUM_NOTE_LINE_COUNT_OF_PLAN: usize = 1 << 10;
pub(super) const MAXIMUM_NOTE_LINE_LENGTH_OF_PLAN: usize = 1 << 10;

/// The note lines a plan holds of `lines`: as many of the first lines as a plan holds, each cut at a character boundary
/// to the length a plan holds.
pub(super) fn note_lines_a_plan_holds(lines: impl Iterator<Item = String>) -> Vec<String> {
    lines
        .take(MAXIMUM_NOTE_LINE_COUNT_OF_PLAN)
        .map(|mut line| {
            line.truncate(line.floor_char_boundary(MAXIMUM_NOTE_LINE_LENGTH_OF_PLAN));
            line
        })
        .collect()
}

impl PlannedLayers {
    // Each effect the stack composites, with why it is composited and what it reads of what is composited below it, as
    // where it is placed tells.
    pub(super) fn composited_effects_with_why_and_backdrop_read_reach(
        &self,
    ) -> impl Iterator<Item = (EffectGroup<'_>, WhyEffectIsComposited, Reach<IntRect>)> + '_ {
        self.stack.groups().map(|group| {
            let (why, read) = self.placement.composited_effects_by_group_index[group.group_index.0].unwrap();
            (group, why, read)
        })
    }

    /// What the dump says of each effect the compositor composites: the space of its node, what it reads of what is
    /// composited below it, why it is composited, and who composites it in a frame of `presentation`.
    pub fn lines_of_composited_effects<'a>(
        &'a self,
        node_namer: &'a dyn VisualContextNodeNamer,
        presentation: &'a WindowServerPresentationOfMedia,
    ) -> impl Iterator<Item = String> + 'a {
        let stack = &self.stack;
        self.composited_effects_with_why_and_backdrop_read_reach()
            .map(move |(composited, why, backdrop_read_reach)| {
                let node_index = composited.group_index;
                let who_composites_it = match presentation.placements_of_effects.of_node(node_index) {
                    Some(Ok(_)) => String::from(", can be composited by the window server"),
                    Some(Err(why_window_server_cannot_composite))
                        if presentation.effect_of_node_is_precomposited(node_index) =>
                    {
                        format!(
                            ", precomposited into a surface the window server can show: \
                             {why_window_server_cannot_composite}"
                        )
                    }
                    Some(Err(why_window_server_cannot_composite)) => {
                        format!(", composited by the compositor: {why_window_server_cannot_composite}")
                    }
                    None => String::new(),
                };
                let backdrop_read_text = match backdrop_read_reach {
                    Reach::Nothing => String::new(),
                    Reach::Within(rect) => format!(" reads=[{},{} {}x{}]", rect.x, rect.y, rect.width, rect.height),
                    Reach::Anywhere => " reads=anywhere".into(),
                };
                format!(
                    "composited {} space={}{backdrop_read_text}: {}{who_composites_it}",
                    node_namer.name_of_effect_node(composited.effect),
                    stack.name_of_space(composited.placement.raster_space_index, node_namer)
                        + &stack.names_of_effects(composited.parent, node_namer),
                    why
                )
            })
    }

    /// What the dump says of each backdrop filter or blend mode that finds all it reads in the layer it goes into, and
    /// reads it there rather than the compositor compositing it, in paint order.
    pub fn lines_of_effects_reading_only_own_layer<'a>(
        &'a self,
        node_namer: &'a dyn VisualContextNodeNamer,
    ) -> impl Iterator<Item = String> + 'a {
        let groups = &self.stack;
        self.placement
            .backdrop_readers_in_paint_order
            .iter()
            .filter(|reader| groups.groups().all(|composited| composited.effect != **reader))
            .map(|effect| {
                format!(
                    "{} is not composited: it reads only its own layer",
                    node_namer.name_of_effect_node(*effect)
                )
            })
    }

    /// What the dump says of each drawing of live content that was not given a layer, and why.
    pub fn lines_of_media_without_layers(&self) -> impl Iterator<Item = String> + '_ {
        self.placement
            .media_without_layers
            .iter()
            .map(|(content, why_no_layer)| format!("no layer for {}: {why_no_layer}", media_name(*content)))
    }

    /// The lines the overlay of layers shows of the stack past its layers: those
    /// of the effects the compositor composites, of the live content without layers, and of the effects that read only
    /// their own layer, with nodes named by their indices, as many and as long as a plan holds.
    /// A stack of one layer that replays the whole list has none.
    pub fn note_lines_for_layers_overlay(&self) -> Vec<String> {
        if self.stack.replays_whole_list() {
            return Vec::new();
        }
        let presentation_of_no_frame = WindowServerPresentationOfMedia::default();
        note_lines_a_plan_holds(
            self.lines_of_composited_effects(&NodeNamesFromIndices, &presentation_of_no_frame)
                .chain(self.lines_of_media_without_layers())
                .chain(self.lines_of_effects_reading_only_own_layer(&NodeNamesFromIndices)),
        )
    }

    /// What the dump says of each node the compositor animates whose content was not given layers of its own, and why.
    pub fn lines_of_animations_without_layers<'a>(
        &'a self,
        node_namer: &'a dyn VisualContextNodeNamer,
    ) -> impl Iterator<Item = String> + 'a {
        self.placement
            .animations_without_layers
            .iter()
            .map(|(animated_node, why_no_layer)| {
                let node_name = match animated_node {
                    AnimatedNode::Transform(spatial) => node_namer.name_of_spatial_node(*spatial),
                    AnimatedNode::Effect(effect) => node_namer.name_of_effect_node(*effect),
                };
                format!("no layer for animated {node_name}: {why_no_layer}")
            })
    }

    /// The lines of the Layers section of the dump, each with the layer it is about, if it is about one. There is one
    /// line per layer, bottom to top: its index, what it holds, the space it is rastered in, what it sits above, the
    /// records `describe_records` names for it, what it is clipped to as it is composited, and whether the window
    /// server that `presentation` is of can show it. A layer below the base layer, or one that can hold nothing, is
    /// left out. Then a line for each effect the compositor composites, each drawing of live content without a layer,
    /// each animation without a layer, and each effect that reads only its own layer.
    pub fn layer_lines(
        &self,
        presentation: &WindowServerPresentationOfMedia,
        node_namer: &dyn VisualContextNodeNamer,
        describe_records: impl Fn(LayerIndex) -> Option<String>,
    ) -> Vec<(Option<LayerIndex>, String)> {
        let stack = &self.stack;
        let records_suffix_of = |layer_index: LayerIndex| {
            describe_records(layer_index).map_or_else(String::new, |records| format!(" records={records}"))
        };
        if let Some(why_list_is_one_layer) = stack.why_list_is_one_layer {
            let only_layer = LayerIndex(0);
            return vec![(
                Some(only_layer),
                format!(
                    "{}{}: {why_list_is_one_layer}",
                    stack.name_of_layer(only_layer, node_namer),
                    records_suffix_of(only_layer)
                ),
            )];
        }
        let mut lines = Vec::new();
        for (index, layer) in stack.layers().enumerate() {
            let layer_index = LayerIndex(index);
            let node = &layer.placement;
            let mut line = format!(
                "{}{}",
                stack.name_of_layer(layer_index, node_namer),
                records_suffix_of(layer_index)
            );
            for clip in node.composite_clips.iter() {
                let clip_rect = clip.rect;
                line.push_str(&format!(
                    " composited within {}[{},{} {}x{}]{} of {}",
                    if clip.path.is_some() { "a path in " } else { "" },
                    clip_rect.x,
                    clip_rect.y,
                    clip_rect.width,
                    clip_rect.height,
                    text_of_corner_radii_if_any(clip.corner_radii),
                    stack.name_of_space(clip.raster_space_index, node_namer)
                ));
            }
            if matches!(layer.content, LayerContent::Media { .. }) {
                match presentation.placements.of_layer(layer_index) {
                    Some(Ok(placement)) if presentation.layer_is_shown_by_window_server(layer_index) => {
                        line.push_str(&format!(" can be shown by the window server: {placement}"));
                    }
                    Some(Ok(_)) if stack.layer_is_inside_composited_effects(layer_index) => {
                        line.push_str(" replayed: inside an effect the compositor composites");
                    }
                    Some(Ok(_)) => line.push_str(" replayed: under a layer the frame holds"),
                    Some(Err(why_window_server_cannot_show)) => {
                        line.push_str(&format!(" replayed: {why_window_server_cannot_show}"));
                    }
                    None => {}
                }
            } else if let Some(why_frame_holds_layer) = presentation.why_frame_holds_painted_layer(stack, layer_index) {
                line.push_str(&format!(" held by the frame: {why_frame_holds_layer}"));
            }
            lines.push((Some(layer_index), line));
        }
        lines.extend(
            self.lines_of_composited_effects(node_namer, presentation)
                .chain(self.lines_of_media_without_layers())
                .chain(self.lines_of_animations_without_layers(node_namer))
                .chain(self.lines_of_effects_reading_only_own_layer(node_namer))
                .map(|line| (None, line)),
        );
        lines
    }

    /// The unique owner of a record that was placed.
    pub fn layer_of_record(&self, position: ListPosition) -> Option<LayerIndex> {
        self.stack
            .layers()
            .position(|layer| {
                let spans = layer.record_spans;
                spans
                    .get(spans.partition_point(|span| span.end <= position))
                    .is_some_and(|span| span.contains(position))
            })
            .map(LayerIndex)
    }
}

fn text_of_corner_radii_if_any(radii: CornerRadii) -> String {
    if !radii.has_any_radius() {
        return String::new();
    }
    let corners = [radii.top_left, radii.top_right, radii.bottom_right, radii.bottom_left];
    let every_corner_is_circular = corners
        .iter()
        .all(|corner| corner.horizontal_radius == corner.vertical_radius);
    let corner_texts: Vec<String> = corners
        .iter()
        .map(|corner| {
            if every_corner_is_circular {
                corner.horizontal_radius.to_string()
            } else {
                format!("{}x{}", corner.horizontal_radius, corner.vertical_radius)
            }
        })
        .collect();
    format!(" radii=({})", corner_texts.join(","))
}
