/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The picture of one layer of the frame on screen, as the developer tools show it: what the layer holds, without what
//! is below it, the effects around it or its clips.

use super::{GeometrySharedAmongReplays, ListSpan, PaintedLayers, ReplaySelection, TileDraw};
use crate::presenting::layer_overlay::id_of_layer;
use crate::presenting::{ContextPresenting, FrameToPaint, PresentingEnvironment, replay_with_scroll_offsets};
use crate::raster_host::{SurfaceBlend, SurfaceSampling};
use crate::surfaces::painting_surface::{PaintingSurface, PixelRange};
use libcompositing_rust::display_list::layers::{LayerContent, LayerIndex, SpaceToFrame};
use libgfx_rust::{Color, FloatPoint, FloatSize, IntRect, IntSize};
use std::rc::Rc;
use std::sync::Arc;

/// The longest side that a picture of a layer can have, whatever is asked for.
const LONGEST_SIDE_OF_PICTURE: u32 = 1024;

/// The size of the picture of `rect` that fits into a square of `maximum_size`, or none where there is nothing to show.
fn size_of_picture(rect: IntRect, maximum_size: u32) -> Option<IntSize> {
    let longest_side_of_picture = f64::from(maximum_size.min(LONGEST_SIDE_OF_PICTURE));
    if rect.is_empty() || longest_side_of_picture == 0.0 {
        return None;
    }
    let scale = (longest_side_of_picture / f64::from(rect.width.max(rect.height))).min(1.0);
    let scaled = |length: i32| (f64::from(length) * scale).round().clamp(1.0, longest_side_of_picture) as i32;
    Some(IntSize {
        width: scaled(rect.width),
        height: scaled(rect.height),
    })
}

impl ContextPresenting {
    /// Paints what the layer of the frame on screen holds into a surface whose sides are at most `maximum_size` long,
    /// and answers with the part of the layer that it shows. None where the frame has no such layer, or it holds
    /// nothing.
    pub fn picture_of_layer(
        &self,
        env: &PresentingEnvironment<'_>,
        layer_id: u64,
        maximum_size: u32,
    ) -> Option<(Rc<PaintingSurface>, IntRect)> {
        let painted_frame = self.painted_frame.as_ref()?;
        let painted_layers = &painted_frame.layers;
        let compositing = painted_layers
            .compositing_of_layers
            .iter()
            .find(|compositing| id_of_layer(&compositing.identity) == layer_id)?;
        let layer = compositing.layer_in(&painted_layers.stack);
        let rect = match layer.content {
            LayerContent::Painted(_) => self.layers.tiles.bounds_held_by(&compositing.identity),
            LayerContent::Media(_) | LayerContent::OwnSurface(_) => layer.reach,
        };
        let size = size_of_picture(rect, maximum_size)?;
        let surface = env.raster.create_surface(size, None, false, PixelRange::Standard)?;
        env.raster.clear(&surface, Color::TRANSPARENT);
        let scale = FloatSize {
            width: size.width as f32 / rect.width as f32,
            height: size.height as f32 / rect.height as f32,
        };
        let state = surface
            .target_state()
            .transformed(scale, FloatPoint::default())
            .translated(-rect.x as f32, -rect.y as f32);
        let painted = surface.with_target_state(state, || match layer.content.placed_media() {
            Some(media) => {
                let frame = FrameToPaint {
                    display_list: &painted_frame.display_list,
                    frame_inputs: &painted_frame.frame_inputs,
                    updates_layer_overlay: false,
                };
                self.replay_media_of_layer(
                    env,
                    &surface,
                    &frame,
                    painted_layers,
                    compositing.layer_index,
                    &media.record_span,
                )
            }
            None => {
                let in_its_own_space = super::LayerCompositingInFrame {
                    space_to_frame: SpaceToFrame::Offset(Default::default()),
                    composite_clip: None,
                    ..compositing.clone()
                };
                for draw in self.layers.tiles.draws_reaching_into(&in_its_own_space, rect) {
                    match draw {
                        TileDraw::TileSurface {
                            surface: tile_surface,
                            rect_in_layer_space,
                            rect_in_surface,
                            ..
                        } => {
                            env.raster.draw_surface(
                                &surface,
                                tile_surface.painting_surface(),
                                rect_in_surface,
                                rect_in_layer_space,
                                SurfaceBlend::Source,
                                SurfaceSampling::Linear,
                            );
                        }
                        TileDraw::FillOfJoinedOneColorTiles {
                            rect_in_layer_space,
                            color,
                        } => {
                            let state = surface.target_state().clipped(rect_in_layer_space);
                            surface.with_target_state(state, || env.raster.clear(&surface, color));
                        }
                    }
                }
                true
            }
        });
        painted.then_some((surface, rect))
    }

    /// Replays the canvas, video, image, nested context, caret or scroll bar of a layer in the layer's own space.
    /// Answers whether the frame on screen is still the one that the geometry of the spaces is of.
    fn replay_media_of_layer(
        &self,
        env: &PresentingEnvironment<'_>,
        target: &Rc<PaintingSurface>,
        frame: &FrameToPaint<'_>,
        painted_layers: &PaintedLayers,
        layer_index: LayerIndex,
        record_span: &ListSpan,
    ) -> bool {
        let stack = painted_layers.stack.as_ref();
        let raster_space_index = stack.space_of_layer(layer_index);
        let Some(geometry) = self
            .layers
            .live_stack
            .as_ref()
            .filter(|live_stack| Arc::ptr_eq(&live_stack.stack, &painted_layers.stack))
            .and_then(|live_stack| live_stack.geometry_by_space[raster_space_index.0].as_ref())
            .map(|cached| cached.geometry.clone())
        else {
            return false;
        };
        let space = &stack.spaces[raster_space_index.0];
        let geometry_shared_among_replays = GeometrySharedAmongReplays::default();
        let selection = ReplaySelection {
            record_spans: Some(std::slice::from_ref(record_span)),
            clips_left_to_composite: (!geometry.clips_left_to_composite().is_empty())
                .then_some(geometry.clips_left_to_composite()),
            composited_effect: stack.effect_of_layer(layer_index),
            raster_root: space.raster_root(),
            records_are_of_one_plane: space.is_of_a_plane(),
            geometry_shared_among_replays: Some(&geometry_shared_among_replays),
            ..ReplaySelection::default()
        };
        replay_with_scroll_offsets(env, target, frame, selection, geometry.raster_scroll_offsets());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_no_larger_than_the_limit() {
        let size = |width, height, maximum_size| {
            size_of_picture(IntRect::new(-5, 7, width, height), maximum_size).map(|size| (size.width, size.height))
        };
        assert_eq!(size(100, 50, 256), Some((100, 50)));
        assert_eq!(size(1000, 500, 250), Some((250, 125)));
        assert_eq!(size(i32::MAX, 1, 256), Some((256, 1)));
        assert_eq!(size(i32::MAX, i32::MAX, u32::MAX), Some((1024, 1024)));
        assert_eq!(size(100, 50, 0), None);
        assert_eq!(size(0, 50, 256), None);
        assert_eq!(size(-1, 50, 256), None);
    }
}
