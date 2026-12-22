/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The effects a frame precomposites for the window server.
//!
//! The window server composites some effects by itself around the layers it shows, such as an opacity or a clip, and
//! cannot composite others, such as a mask or a filter. The compositor precomposites one of those that reads nothing
//! below it: it composites the layers inside the effect, inside the effect, into a surface of the effect, which the
//! window server then shows as one layer in their place. The layers below the effect stay with the window server.
//!
//! `LayerStack::presentation_of_layers` tells which layers are inside which precomposited effect. A frame works out
//! where each of those effects shows (`precomposited_effects_of_frame`), composites those whose surface holds something
//! else than the frame composites into it (`precomposite_effects`), and has the window server show the surfaces.

use super::{LayerCompositingInFrame, LayerUpdate, LayersToComposite};
use crate::presenting::{ContextPresenting, FrameToPaint, PresentingEnvironment, size_of};
use crate::surfaces::painting_surface::{PaintingSurface, PixelRange};
use crate::surfaces::presentable_surface::{PresentableSurface, PresentableSurfacePool};
use libcompositing_rust::display_list::effect_geometry::mask_rect_in_raster_space;
use libcompositing_rust::display_list::layers::{
    CompositeClipPath, CompositingIdentity, GroupIndex, LayerPresentation, LayerStack, SpaceToFrame,
};
use libcompositing_rust::display_list::placement::RasterSpaceGeometry;
use libcompositing_rust::display_list::reach::Reach;
use libcompositing_rust::visual_context::VisualContextTree;
use libgfx_rust::{Color, IntPoint, IntRect, IntSize, translation_matrix};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

/// An effect a frame precomposites, and what of the frame the surface of the effect holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PrecompositedEffect {
    /// The effect group in the stack the frame draws with.
    pub(crate) group_index: GroupIndex,
    /// Names the effect from one stack to the next.
    pub(crate) identity: CompositingIdentity,
    /// What of the raster the surface holds, at its top left.
    pub(crate) rect_in_raster: IntRect,
    surface_size: IntSize,
}

/// The effects the frame precomposites and shows something of, bottom to top.
pub(super) fn precomposited_effects_of_frame(
    stack: &LayerStack,
    tree: &VisualContextTree,
    geometries: &[Rc<RasterSpaceGeometry>],
    composite_offsets: &[IntPoint],
    spaces_to_frame: &[SpaceToFrame],
    rect_of_raster_shown: IntRect,
    compositing_of_layers: &[LayerCompositingInFrame],
) -> Vec<PrecompositedEffect> {
    let mut precomposited_groups: Vec<GroupIndex> = Vec::new();
    for compositing in compositing_of_layers {
        if let LayerPresentation::InPrecompositedEffect(group_index) = compositing.presentation
            && !precomposited_groups.contains(&group_index)
        {
            precomposited_groups.push(group_index);
        }
    }
    precomposited_groups
        .into_iter()
        .filter_map(|group_index| {
            let node = &stack.group(group_index);
            let effect = node.effect;
            let space_to_frame = spaces_to_frame[node.placement.raster_space_index.0];

            let mut reach_in_space = node.reach;
            if let Some(mask_rect) =
                mask_rect_in_raster_space(tree, &geometries[node.placement.raster_space_index.0], effect)
            {
                reach_in_space = reach_in_space.limited_to(mask_rect);
            }
            let mut reach_in_raster = match reach_in_space {
                Reach::Nothing => Reach::Nothing,
                Reach::Within(rect_in_space) => Reach::Within(space_to_frame.rect_in_frame(rect_in_space)),
                Reach::Anywhere => Reach::Anywhere,
            };
            if let Some(composite_clip) = stack.composite_clip_of_node_in_viewport(node.placement, composite_offsets) {
                reach_in_raster = reach_in_raster.limited_to(composite_clip);
            }

            let effect_moves_by_whole_pixels = matches!(space_to_frame, SpaceToFrame::Offset(_));
            let (rect_in_raster, surface_size) =
                rect_in_raster_and_surface_size(reach_in_raster, effect_moves_by_whole_pixels, rect_of_raster_shown)?;
            Some(PrecompositedEffect {
                group_index,
                identity: node.identity,
                rect_in_raster,
                surface_size,
            })
        })
        .collect()
}

/// What of the raster the surface of a precomposited effect holds, and the size of the surface, for an effect that
/// draws within `reach_in_raster`. None where the frame shows nothing of the effect.
///
/// The surface holds all the effect draws where that is no larger than what the frame shows of the raster, and moves
/// only by whole pixels: scrolling then moves the surface, and leaves what it holds as it is. Otherwise the surface is
/// as large as what the frame shows of the raster, and holds what the frame shows of the effect.
fn rect_in_raster_and_surface_size(
    reach_in_raster: Reach<IntRect>,
    effect_moves_by_whole_pixels: bool,
    rect_of_raster_shown: IntRect,
) -> Option<(IntRect, IntSize)> {
    let rect_shown = reach_in_raster.part_of(rect_of_raster_shown);
    if rect_shown.is_empty() {
        return None;
    }
    let size_frame_shows = size_of(rect_of_raster_shown);
    match reach_in_raster {
        Reach::Within(whole_rect)
            if effect_moves_by_whole_pixels
                && whole_rect.width <= size_frame_shows.width
                && whole_rect.height <= size_frame_shows.height =>
        {
            Some((whole_rect, size_of(whole_rect)))
        }
        _ => Some((rect_shown, size_frame_shows)),
    }
}

/// Hashes what a surface holds of the raster. Where something is in the raster is hashed from the top left of what the
/// surface holds, so that the hash stays while all of it moves together, as when the page scrolls.
struct HasherOfSurfaceContent {
    top_left_in_raster: IntPoint,
    hasher: DefaultHasher,
}

impl HasherOfSurfaceContent {
    fn write(&mut self, value: impl Hash) {
        value.hash(&mut self.hasher);
    }

    fn write_rect_in_raster(&mut self, rect: Option<IntRect>) {
        let top_left = self.top_left_in_raster;
        self.write(rect.map(|rect| rect.translated(-top_left.x, -top_left.y)));
    }

    fn write_path_in_raster(&mut self, path: &CompositeClipPath) {
        let top_left = self.top_left_in_raster;
        path.translated(-top_left.x as f32, -top_left.y as f32)
            .hash_into(&mut self.hasher);
    }

    fn write_space_to_frame(&mut self, space_to_frame: SpaceToFrame) {
        let top_left = self.top_left_in_raster;
        self.write(std::mem::discriminant(&space_to_frame));
        match space_to_frame {
            SpaceToFrame::Offset(offset) => self.write((offset.x - top_left.x, offset.y - top_left.y)),
            SpaceToFrame::Transform(transform) => {
                let [a, b, c, d, e, f] = transform.values;
                self.write([a, b, c, d, e - top_left.x as f32, f - top_left.y as f32].map(f32::to_bits));
            }
            SpaceToFrame::Projective(matrix) => {
                let from_top_left = translation_matrix(-top_left.x as f32, -top_left.y as f32, 0.0).multiplied(matrix);
                self.write(from_top_left.elements.map(|row| row.map(f32::to_bits)));
            }
        }
    }
}

/// The surfaces a context holds of the effects its frames precomposite.
#[derive(Default)]
pub(crate) struct SurfacesOfPrecompositedEffects {
    by_identity: HashMap<CompositingIdentity, SurfacesOfPrecompositedEffect>,
}

/// The surfaces one effect is precomposited into in turn, as nothing is painted into a surface the window server shows
/// or still reads.
#[derive(Default)]
struct SurfacesOfPrecompositedEffect {
    pool: PresentableSurfacePool,
    latest: Option<LatestSurface>,
}

struct LatestSurface {
    surface: Rc<PresentableSurface>,
    content_hash: u64,
}

impl SurfacesOfPrecompositedEffects {
    /// The surface the effect was precomposited into last.
    pub(crate) fn latest_surface_of(&self, precomposited: &PrecompositedEffect) -> Option<&Rc<PresentableSurface>> {
        let latest = self.by_identity.get(&precomposited.identity)?.latest.as_ref()?;
        Some(&latest.surface)
    }

    pub(super) fn keep_only_those_of(&mut self, precomposited_effects: &[PrecompositedEffect]) {
        self.by_identity.retain(|identity, _| {
            precomposited_effects
                .iter()
                .any(|precomposited| precomposited.identity == *identity)
        });
    }
}

impl ContextPresenting {
    /// Composites each effect the frame precomposites into a surface the window server can show, made like `like`,
    /// unless the surface the effect was composited into last holds just that. Answers false where a surface could not
    /// be had.
    #[must_use]
    pub(super) fn precomposite_effects(
        &mut self,
        env: &PresentingEnvironment<'_>,
        like: &Rc<PaintingSurface>,
        frame: &FrameToPaint<'_>,
        layer_update: &LayerUpdate,
    ) -> bool {
        let can_be_shown_and_drawn = |surface: &Rc<PresentableSurface>| {
            surface.can_be_shown_by_window_server() && surface.painting_surface().shares_backend_with(like)
        };
        let mut surfaces = std::mem::take(&mut self.layers.surfaces_of_precomposited_effects);
        let mut every_surface_could_be_had = true;
        for precomposited in &layer_update.layers.precomposited_effects {
            let content_hash = self.content_hash_of_precomposited_effect(layer_update, precomposited);
            let surfaces_of_effect = surfaces.by_identity.entry(precomposited.identity).or_default();
            let latest_surface_holds_effect = surfaces_of_effect
                .latest
                .as_ref()
                .is_some_and(|latest| latest.content_hash == content_hash && can_be_shown_and_drawn(&latest.surface));
            if latest_surface_holds_effect {
                continue;
            }
            let size = precomposited.surface_size;
            let surface = surfaces_of_effect
                .pool
                .surface_for_next_content(size, like.gpu_backend_context(), || {
                    env.raster
                        .create_presentable_surface(size, Some(like), PixelRange::Standard)
                })
                .filter(can_be_shown_and_drawn);
            let Some(surface) = surface else {
                every_surface_could_be_had = false;
                break;
            };
            self.precomposite_effect(env, surface.painting_surface(), frame, layer_update, precomposited);
            surfaces_of_effect.latest = Some(LatestSurface { surface, content_hash });
        }
        self.layers.surfaces_of_precomposited_effects = surfaces;
        every_surface_could_be_had
    }

    fn precomposite_effect(
        &self,
        env: &PresentingEnvironment<'_>,
        surface: &Rc<PaintingSurface>,
        frame: &FrameToPaint<'_>,
        layer_update: &LayerUpdate,
        precomposited: &PrecompositedEffect,
    ) {
        let raster = env.raster;
        let rect_in_raster = precomposited.rect_in_raster;
        raster.clear(surface, Color::TRANSPARENT);
        let state = surface
            .target_state()
            .translated(-rect_in_raster.x as f32, -rect_in_raster.y as f32)
            .clipped(rect_in_raster);
        surface.with_target_state(state, || {
            self.composite_layers_above_base_of_stack(
                env,
                surface,
                frame,
                rect_in_raster,
                &layer_update.layers,
                &layer_update.composited_filter_read_reach_by_layer,
                LayersToComposite::InsidePrecompositedEffect(precomposited.group_index),
            );
        });
    }

    /// A hash of what precompositing the effect composites into its surface: of each layer inside the effect, where it
    /// is composited, the effects it is composited inside, and the tiles it shows or what its records draw.
    fn content_hash_of_precomposited_effect(
        &self,
        layer_update: &LayerUpdate,
        precomposited: &PrecompositedEffect,
    ) -> u64 {
        let painted = &layer_update.layers;
        let stack = &painted.stack;
        let rect_in_raster = precomposited.rect_in_raster;
        let mut hasher = HasherOfSurfaceContent {
            top_left_in_raster: IntPoint {
                x: rect_in_raster.x,
                y: rect_in_raster.y,
            },
            hasher: DefaultHasher::new(),
        };
        hasher.write((rect_in_raster.width, rect_in_raster.height));
        let layers_composited = painted
            .compositing_of_layers
            .iter()
            .filter(|compositing| {
                LayersToComposite::InsidePrecompositedEffect(precomposited.group_index).includes(compositing)
            })
            .filter(|compositing| !self.layer_overlay.hides_layer(&compositing.identity));
        for compositing in layers_composited {
            let layer_index = compositing.layer_index;
            for group_index in stack.groups_around_layer(layer_index) {
                let node = &stack.group(group_index);
                hasher.write(node.identity);
                hasher.write(painted.content_hash_by_composited_node.get(&node.identity));
                hasher.write_space_to_frame(layer_update.spaces_to_frame[node.placement.raster_space_index.0]);
                hasher.write_rect_in_raster(
                    stack.composite_clip_of_node_in_viewport(node.placement, &layer_update.composite_offsets),
                );
                if group_index == precomposited.group_index {
                    break;
                }
            }
            hasher.write(compositing.identity);
            hasher.write_space_to_frame(compositing.space_to_frame);
            hasher.write_rect_in_raster(compositing.composite_clip);
            for (rounded_clip_rect, corner_radii) in &compositing.rounded_composite_clips {
                hasher.write_rect_in_raster(Some(*rounded_clip_rect));
                hasher.write(corner_radii);
            }
            for path in &compositing.paths_of_composite_clips {
                hasher.write_path_in_raster(path);
            }
            match painted.media_replayed_by_identity.get(&compositing.identity) {
                Some(media_replayed) => hasher.write(media_replayed.content_hash),
                None => {
                    for tile in layer_update.shown_tiles_of_layer(layer_index) {
                        hasher.write((tile.coord, tile.content_hash, tile.part_of_cell_needed));
                    }
                }
            }
        }
        hasher.hasher.finish()
    }
}
