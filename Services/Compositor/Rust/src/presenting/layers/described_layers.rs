/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the developer tools are told of the layers of a frame and of the effect groups around them, in terms of the
//! stack the frame draws with.

use super::PaintedLayers;
use crate::presenting::layer_overlay::{LayerFacts, rounded_clip_description};
use libcompositing_rust::display_list::layers::{GroupIndex, LayerIdentity, LayerIndex, LayerStack, SpaceToFrame};
use libcompositing_rust::display_list::placement::{RasterSpaceAnchorKind, RasterSpaceIndex};
use libcompositing_rust::display_list::summary::LiveContent;
use libcompositing_rust::ipc_types::{
    Compositing_CompositorEffectGroupDescription as CompositorEffectGroupDescription,
    Compositing_CompositorLayerKind as CompositorLayerKind,
    Compositing_CompositorRasterSpaceAnchor as CompositorRasterSpaceAnchor,
    Web_CompositorLayerNode as CompositorLayerNode, Web_CompositorLayerNodeKind as CompositorLayerNodeKind,
};
use libcompositing_rust::visual_context::{EffectNodeData, VisualContextTree};
use libgfx_rust::{AffineTransform, CompositingAndBlendingOperator, CornerRadii, CornerRadius, IntPoint, IntRect};
use std::collections::HashMap;

/// The canvas, video or nested context that the layer shows, or the scroller of the scroll bar it shows.
pub(super) fn node_of_media(identity: &LayerIdentity) -> Option<CompositorLayerNode> {
    let LayerIdentity::Media { content, .. } = identity else {
        return None;
    };
    let (kind, id) = match *content {
        LiveContent::Canvas(id) => (CompositorLayerNodeKind::Canvas, id.0),
        LiveContent::VideoFrame(id) => (CompositorLayerNodeKind::Video, id.0),
        LiveContent::CompositedContext(id) => (CompositorLayerNodeKind::NestedContext, id.0),
        LiveContent::ScrollBar { scroll_node, .. } => (CompositorLayerNodeKind::Spatial, scroll_node.0.into()),
        LiveContent::ImageFrame(_) | LiveContent::Caret => return None,
    };
    Some(CompositorLayerNode { kind, id })
}

fn kind_of_layer(identity: &LayerIdentity) -> CompositorLayerKind {
    match identity {
        LayerIdentity::Painted { .. } => CompositorLayerKind::Painted,
        LayerIdentity::Media { content, .. } => match content {
            LiveContent::Canvas(_) => CompositorLayerKind::Canvas,
            LiveContent::VideoFrame(_) => CompositorLayerKind::Video,
            LiveContent::ImageFrame(_) => CompositorLayerKind::Image,
            LiveContent::CompositedContext(_) => CompositorLayerKind::NestedContext,
            LiveContent::Caret => CompositorLayerKind::Caret,
            LiveContent::ScrollBar { .. } => CompositorLayerKind::ScrollBar,
        },
    }
}

fn spaces_around(stack: &LayerStack, space: RasterSpaceIndex) -> impl Iterator<Item = RasterSpaceIndex> + '_ {
    std::iter::successors(Some(space), |space| {
        (*space != RasterSpaceIndex::VIEWPORT).then(|| stack.spaces[space.0].parent_index)
    })
}

pub(super) fn facts_of_layer(
    stack: &LayerStack,
    layer_index: LayerIndex,
    effect_group: Option<u32>,
    rounded_composite_clips: Vec<(IntRect, CornerRadii)>,
    memory_of_own_surfaces: Option<u64>,
) -> LayerFacts {
    let layer = stack.layer(layer_index);
    let space_index = stack.space_of_layer(layer_index);
    let space = &stack.spaces[space_index.0];
    let (raster_space_anchor, anchor_is_in_page) = match space.anchor_kind {
        RasterSpaceAnchorKind::Viewport => (CompositorRasterSpaceAnchor::Viewport, false),
        RasterSpaceAnchorKind::ViewportScroller => (CompositorRasterSpaceAnchor::Document, false),
        RasterSpaceAnchorKind::Scroller => (CompositorRasterSpaceAnchor::Scroller, true),
        RasterSpaceAnchorKind::StickyBox { .. } => (CompositorRasterSpaceAnchor::StickyBox, true),
        RasterSpaceAnchorKind::AnimatedTransform { .. } => (CompositorRasterSpaceAnchor::AnimatedTransform, true),
        RasterSpaceAnchorKind::Plane { .. } => (CompositorRasterSpaceAnchor::Plane, true),
    };
    LayerFacts {
        kind: kind_of_layer(&layer.identity),
        effect_group,
        raster_space_anchor,
        raster_space_anchor_node_index: anchor_is_in_page.then_some(space.anchor.0),
        is_base: layer_index == stack.base_layer,
        is_animated: spaces_around(stack, space_index).any(|space| {
            matches!(
                stack.spaces[space.0].anchor_kind,
                RasterSpaceAnchorKind::AnimatedTransform { .. }
            )
        }),
        reach: layer.reach,
        rounded_composite_clips,
        memory_of_own_surfaces,
    }
}

/// The clip, which is in the pixels of the raster of the page, in those of the frame. `raster_to_frame` is a scale and a
/// translation, where the frame has one.
pub(super) fn rounded_clip_in_frame(
    &(rect, radii): &(IntRect, CornerRadii),
    raster_to_frame: Option<AffineTransform>,
) -> (IntRect, CornerRadii) {
    let Some(transform) = raster_to_frame else {
        return (rect, radii);
    };
    let scaled = |radius: CornerRadius| CornerRadius {
        horizontal_radius: (radius.horizontal_radius as f32 * transform.a()).round() as i32,
        vertical_radius: (radius.vertical_radius as f32 * transform.d()).round() as i32,
    };
    let radii = CornerRadii {
        top_left: scaled(radii.top_left),
        top_right: scaled(radii.top_right),
        bottom_right: scaled(radii.bottom_right),
        bottom_left: scaled(radii.bottom_left),
    };
    (SpaceToFrame::Transform(transform).rect_in_frame(rect), radii)
}

/// Describes the effect groups around the layers, each after the one around it, and tells where in the answer each is.
pub(super) fn effect_groups_around_layers(
    painted_layers: &PaintedLayers,
    layers: impl Iterator<Item = LayerIndex>,
    tree: &VisualContextTree,
    composite_offsets: &[IntPoint],
    raster_to_frame: Option<AffineTransform>,
) -> (Vec<CompositorEffectGroupDescription>, HashMap<GroupIndex, u32>) {
    let stack = painted_layers.stack.as_ref();
    let mut descriptions = Vec::new();
    let mut position_of_group: HashMap<GroupIndex, u32> = HashMap::new();
    for layer in layers {
        let mut groups_not_described: Vec<GroupIndex> = stack
            .groups_around_layer(layer)
            .take_while(|group| !position_of_group.contains_key(group))
            .collect();
        while let Some(group) = groups_not_described.pop() {
            let parent = stack
                .group(group)
                .parent
                .and_then(|parent| position_of_group.get(&parent).copied());
            position_of_group.insert(group, descriptions.len() as u32);
            descriptions.push(describe_effect_group(
                painted_layers,
                group,
                parent,
                tree,
                composite_offsets,
                raster_to_frame,
            ));
        }
    }
    (descriptions, position_of_group)
}

fn describe_effect_group(
    painted_layers: &PaintedLayers,
    group_index: GroupIndex,
    parent: Option<u32>,
    tree: &VisualContextTree,
    composite_offsets: &[IntPoint],
    raster_to_frame: Option<AffineTransform>,
) -> CompositorEffectGroupDescription {
    let stack = painted_layers.stack.as_ref();
    let group = stack.group(group_index);
    let description = CompositorEffectGroupDescription {
        id: group.identity.0,
        parent,
        effect_node_index: group.effect.0,
        opacity: 1.0,
        blend_mode: name_of_blend_mode(CompositingAndBlendingOperator::Normal)
            .to_owned()
            .into(),
        is_animated: tree.effect_opacity_or_filter_is_animated(group.effect),
        is_precomposited: painted_layers
            .precomposited_effects
            .iter()
            .any(|effect| effect.group_index == group_index),
        clip: stack
            .composite_clip_of_node_in_viewport(group.placement, composite_offsets)
            .map(|clip| match raster_to_frame {
                Some(transform) => SpaceToFrame::Transform(transform).rect_in_frame(clip),
                None => clip,
            }),
        rounded_clips: stack
            .rounded_composite_clips_of_node_in_viewport(group.placement, composite_offsets)
            .iter()
            .map(|clip| rounded_clip_description(&rounded_clip_in_frame(clip, raster_to_frame)))
            .collect(),
        ..Default::default()
    };
    match tree.effect_nodes.get(group.effect.0 as usize).map(|node| &node.data) {
        Some(EffectNodeData::Effects(effects)) => CompositorEffectGroupDescription {
            opacity: if effects.opacity.is_finite() {
                effects.opacity
            } else {
                1.0
            },
            blend_mode: name_of_blend_mode(effects.blend_mode).to_owned().into(),
            has_filter: effects.filter.is_some(),
            has_backdrop_filter: effects.backdrop_filter.is_some(),
            is_isolated: effects.isolation,
            ..description
        },
        Some(EffectNodeData::Mask(_)) => CompositorEffectGroupDescription {
            has_mask: true,
            ..description
        },
        Some(EffectNodeData::BackgroundColorAnimation | EffectNodeData::Dead) | None => description,
    }
}

/// What CSS calls the blend mode. The other operators only come from parts of masks and of canvases.
fn name_of_blend_mode(blend_mode: CompositingAndBlendingOperator) -> &'static str {
    match blend_mode {
        CompositingAndBlendingOperator::Normal | CompositingAndBlendingOperator::SourceOver => "normal",
        CompositingAndBlendingOperator::Multiply => "multiply",
        CompositingAndBlendingOperator::Screen => "screen",
        CompositingAndBlendingOperator::Darken => "darken",
        CompositingAndBlendingOperator::Lighten => "lighten",
        CompositingAndBlendingOperator::Overlay => "overlay",
        CompositingAndBlendingOperator::ColorDodge => "color-dodge",
        CompositingAndBlendingOperator::ColorBurn => "color-burn",
        CompositingAndBlendingOperator::HardLight => "hard-light",
        CompositingAndBlendingOperator::SoftLight => "soft-light",
        CompositingAndBlendingOperator::Difference => "difference",
        CompositingAndBlendingOperator::Exclusion => "exclusion",
        CompositingAndBlendingOperator::Hue => "hue",
        CompositingAndBlendingOperator::Saturation => "saturation",
        CompositingAndBlendingOperator::Color => "color",
        CompositingAndBlendingOperator::Luminosity => "luminosity",
        CompositingAndBlendingOperator::PlusDarker => "plus-darker",
        CompositingAndBlendingOperator::PlusLighter => "plus-lighter",
        CompositingAndBlendingOperator::Clear
        | CompositingAndBlendingOperator::Copy
        | CompositingAndBlendingOperator::DestinationOver
        | CompositingAndBlendingOperator::SourceIn
        | CompositingAndBlendingOperator::DestinationIn
        | CompositingAndBlendingOperator::SourceOut
        | CompositingAndBlendingOperator::DestinationOut
        | CompositingAndBlendingOperator::SourceATop
        | CompositingAndBlendingOperator::DestinationATop
        | CompositingAndBlendingOperator::Xor
        | CompositingAndBlendingOperator::Lighter => "other",
    }
}
