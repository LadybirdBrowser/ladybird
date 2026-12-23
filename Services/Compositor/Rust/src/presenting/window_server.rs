/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the window server shows of a frame by itself: the media layers it can show, the painted layers it shows tile by
//! tile, each in the groups that place and clip it, the surfaces of the effects the compositor precomposites for it,
//! and the surfaces it shows the overlays of the compositor from.

use super::layers::{
    CompositionStep, LayerCompositingInFrame, PaintedLayers, PrecompositedEffect, visit_compositing_tree,
};
use super::tiles::TileDraw;
use super::{
    ContextPresenting, FrameToPaint, PresentingEnvironment, rect_of_raster_shown_through, rect_of_size, size_of,
};
use crate::raster_host::LiveContent;
use crate::surfaces::painting_surface::{PaintingSurface, PixelRange};
use crate::surfaces::presentable_surface::{PresentableSurface, PresentableSurfacePool};
use crate::window_server::{Backdrop, Group, MediaToShow, PlannedContent, PlannedSublayer, SublayerContent};
use libcompositing_rust::display_list::layers::{
    CompositeChild, GroupIndex, Layer, LayerContent, LayerIndex, LayerPresentation, SpaceToFrame,
    WindowServerCompositing, WindowServerPlacementsOfMedia,
};
use libcompositing_rust::display_list::replay::ScrollbarPart;
use libcompositing_rust::display_list::summary::LiveContent as LiveMedia;
use libcompositing_rust::display_list::tiles::TileCoord;
use libcompositing_rust::display_list::window_server_placement::{
    WhyWindowServerCannotShowMedia, WindowServerPlacement,
};
use libgfx_rust::{AffineTransform, Color, CornerRadii, FloatRect, IntRect, ScalingMode};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

const CANVAS_SUBLAYER_IDENTITY_TAG: u64 = 1 << 60;
const VIDEO_SUBLAYER_IDENTITY_TAG: u64 = 2 << 60;
const COMPOSITOR_OVERLAY_SUBLAYER_IDENTITY: u64 = 4 << 60;
const SUBLAYER_OF_TILED_LAYER_IDENTITY_TAG: u64 = 5 << 60;
const GROUP_OF_RASTER_SUBLAYER_IDENTITY: u64 = 6 << 60;
const SUBLAYER_IDENTITY_BITS_BELOW_TAG: u64 = (1 << 60) - 1;

// The window server composites each sublayer on its own, so a frame with more of them than this is composited by the
// compositor instead. Pages show a few hundred tiles at most.
const MAXIMUM_SUBLAYERS_THE_WINDOW_SERVER_SHOWS_OF_FRAME: usize = 1024;

/// What a sublayer is of a painted layer the window server shows tile by tile.
#[derive(Hash)]
enum PartOfTiledLayer {
    GroupClippingToCompositeClip,
    GroupClippingToRoundedCompositeClip { ordinal: usize },
    GroupOfSpace,
    Tile { column: i32, row: i32 },
    FillOfJoinedOneColorTiles { ordinal: usize },
}

/// What a sublayer is of a composited effect the window server composites.
#[derive(Hash)]
enum EffectSublayer {
    GroupClippingToClipAroundEffect { ordinal: usize },
    GroupOfEffect,
    GroupClippingToRoundedBackdropRegion,
    Backdrop,
    SurfaceOfPrecompositedEffect,
}

/// What the window server shows of a frame: a layer by itself, or the surface of a precomposited effect in place of the
/// layers inside the effect.
enum PartShownByWindowServer<'a> {
    Layer(&'a LayerCompositingInFrame),
    SurfaceOfPrecompositedEffect(&'a PrecompositedEffect),
}

fn identity_of_sublayer_that_is(part: impl Hash, of_layer_or_group: impl Hash) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    of_layer_or_group.hash(&mut hasher);
    part.hash(&mut hasher);
    SUBLAYER_OF_TILED_LAYER_IDENTITY_TAG | (hasher.finish() & SUBLAYER_IDENTITY_BITS_BELOW_TAG)
}

fn group(identity: u64, group_index: Option<usize>, group: Group) -> PlannedSublayer {
    PlannedSublayer {
        identity,
        group_index,
        content: SublayerContent::Group(group),
    }
}

/// A group that clips its sublayers to a rect of the pixels it shares with the group it is in.
fn group_clipping_to(
    identity: u64,
    group_index: Option<usize>,
    clip_rect: FloatRect,
    corner_radii: CornerRadii,
) -> PlannedSublayer {
    group(
        identity,
        group_index,
        Group {
            clip_rect: Some(clip_rect),
            corner_radii,
            ..Group::default()
        },
    )
}

// The checks of a plan keep the ordinal of a media layer below the most media layers a plan makes, so it stays clear of
// the tag.
const MEDIA_ORDINAL_SHIFT_PAST_CANVAS_AND_VIDEO_IDS: u32 = 44;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WhyMediaIsReplayed {
    ContextBelongsToNoRemoteLayer,
    NoGpu,
    ContextIsPresentedFromCpuMemory,
    Placement(WhyWindowServerCannotShowMedia),
    NoPlacement(LiveMedia),
    CanvasHasNoPresentableSurface,
    HighDynamicRangeIsNotShownNow,
    WindowServerShowsNoTiles,
    WindowServerCannotShowThePlacement,
    TilesWerePaintedStraightIntoTheFrame,
    InsideAnEffectTheCompositorComposites,
    InsideAPrecompositedEffect,
    UnderALayerTheFrameHolds,
}

impl std::fmt::Display for WhyMediaIsReplayed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            WhyMediaIsReplayed::ContextBelongsToNoRemoteLayer => "the context belongs to no remote layer",
            WhyMediaIsReplayed::NoGpu => "the compositor has no GPU",
            WhyMediaIsReplayed::ContextIsPresentedFromCpuMemory => "the context is presented from CPU memory",
            WhyMediaIsReplayed::Placement(rejection) => return write!(formatter, "{rejection}"),
            WhyMediaIsReplayed::NoPlacement(LiveMedia::ImageFrame(_)) => "the window server does not show images",
            WhyMediaIsReplayed::NoPlacement(_) => "where the window server would show it is not worked out",
            WhyMediaIsReplayed::CanvasHasNoPresentableSurface => "the canvas has no surface the window server can show",
            WhyMediaIsReplayed::HighDynamicRangeIsNotShownNow => {
                "the window server does not show high dynamic range now"
            }
            WhyMediaIsReplayed::WindowServerShowsNoTiles => "the window server shows no tiles",
            WhyMediaIsReplayed::WindowServerCannotShowThePlacement => "the window server cannot show it where it is",
            WhyMediaIsReplayed::TilesWerePaintedStraightIntoTheFrame => "tiles were painted straight into the frame",
            WhyMediaIsReplayed::InsideAnEffectTheCompositorComposites => {
                "it is inside an effect the compositor composites"
            }
            WhyMediaIsReplayed::InsideAPrecompositedEffect => "it is inside a precomposited effect",
            WhyMediaIsReplayed::UnderALayerTheFrameHolds => "it is under a layer the frame holds",
        })
    }
}

#[derive(Default)]
pub(super) struct WindowServerLayers {
    compositor_overlays_surface_pool: PresentableSurfacePool,
    latest_compositor_overlays_surface_and_rect: Option<(Rc<PresentableSurface>, IntRect)>,
    /// Whether the surface holds the overlays of the frame painted last, rather than those of a frame before it whose
    /// overlays went into the frame's store since.
    compositor_overlays_surface_holds_overlays_of_latest_frame: bool,
}

impl WindowServerLayers {
    /// Tells that the overlays of a frame were painted into the frame's store, so that the surface the window server
    /// shows overlays from holds those of an earlier frame.
    pub(super) fn did_paint_compositor_overlays_into_store(&mut self) {
        self.compositor_overlays_surface_holds_overlays_of_latest_frame = false;
    }
}

fn unclipped_untransformed_surface_sublayer(
    identity: u64,
    surface: &Rc<PresentableSurface>,
    rect_in_frame: IntRect,
) -> PlannedSublayer {
    PlannedSublayer {
        identity,
        group_index: None,
        content: SublayerContent::Placed {
            content: PlannedContent::Surface(surface.clone()),
            placement: WindowServerPlacement {
                content_rect: rect_in_frame,
                content_to_viewport: AffineTransform::identity(),
                clip_rect: rect_in_frame.to_float(),
                rounded_clip: None,
                path_clip: None,
                scaling_mode: ScalingMode::NearestNeighbor,
            },
        },
    }
}

impl ContextPresenting {
    /// What the window server can composite for this frame, or why the frame holds all its layers.
    pub(super) fn window_server_compositing(
        &self,
        env: &PresentingEnvironment<'_>,
    ) -> Result<WindowServerCompositing, WhyMediaIsReplayed> {
        if !self.belongs_to_remote_layer {
            return Err(WhyMediaIsReplayed::ContextBelongsToNoRemoteLayer);
        }
        if !env.has_gpu {
            return Err(WhyMediaIsReplayed::NoGpu);
        }
        if env.presents_from_cpu_memory {
            return Err(WhyMediaIsReplayed::ContextIsPresentedFromCpuMemory);
        }
        let Some(window_server) = env.window_server_of_remote_layer() else {
            return Err(WhyMediaIsReplayed::ContextBelongsToNoRemoteLayer);
        };
        let compositing = window_server.compositing();
        if !compositing.shows_tiles_of_painted_layers {
            return Err(WhyMediaIsReplayed::WindowServerShowsNoTiles);
        }
        Ok(compositing)
    }

    pub(super) fn why_window_server_does_not_show_media_layer(
        &self,
        env: &PresentingEnvironment<'_>,
        window_server_placements_of_media: &WindowServerPlacementsOfMedia,
        layer_index: LayerIndex,
        layer: &Layer,
        live_content: &LiveContent,
    ) -> Option<WhyMediaIsReplayed> {
        let LayerContent::Media(media) = layer.content else {
            return None;
        };
        let content = &media.content;
        let placement = match window_server_placements_of_media.of_layer(layer_index) {
            Some(Ok(placement)) => placement,
            Some(Err(why)) => return Some(WhyMediaIsReplayed::Placement(*why)),
            None => return Some(WhyMediaIsReplayed::NoPlacement(*content)),
        };
        // A canvas without a surface, a video without a frame and media outside of the viewport draw nothing, whoever
        // composites them.
        if placement.visible_content().is_empty() {
            return None;
        }
        let surface_of_canvas;
        let media = match content {
            LiveMedia::Canvas(id) => {
                live_content.canvas_generations.get(&id.0)?;
                surface_of_canvas = env
                    .raster
                    .presentable_surface_shown_by_canvas(env.web_content_client_id, *id);
                let Some(surface) = &surface_of_canvas else {
                    return Some(WhyMediaIsReplayed::CanvasHasNoPresentableSurface);
                };
                MediaToShow::Surface(surface)
            }
            LiveMedia::VideoFrame(id) => {
                let frame = live_content
                    .video_sinks
                    .get(&id.0)
                    .and_then(|sink| sink.frame.as_ref())?;
                if !env.window_server_may_show_high_dynamic_range && frame.color.holds_high_dynamic_range() {
                    return Some(WhyMediaIsReplayed::HighDynamicRangeIsNotShownNow);
                }
                MediaToShow::Video(frame)
            }
            LiveMedia::ImageFrame(_)
            | LiveMedia::CompositedContext(_)
            | LiveMedia::Caret
            | LiveMedia::ScrollBar { .. } => {
                return Some(WhyMediaIsReplayed::NoPlacement(*content));
            }
        };
        let Some(remote_layer) = &env.remote_layer else {
            return Some(WhyMediaIsReplayed::ContextBelongsToNoRemoteLayer);
        };
        if !remote_layer.layer.can_show(placement, media) {
            return Some(WhyMediaIsReplayed::WindowServerCannotShowThePlacement);
        }
        None
    }

    /// Paints the overlays of the frame into a surface the window server shows them from, unless the surface holds
    /// them already: it holds those of the frame painted last, which `overlays_draw_same_as_in_latest_frame` says draw
    /// the same. Answers false where no surface could be had.
    pub(super) fn present_compositor_overlays_to_window_server(
        &mut self,
        env: &PresentingEnvironment<'_>,
        frame: &FrameToPaint<'_>,
        like: &Rc<PaintingSurface>,
        overlays_draw_same_as_in_latest_frame: bool,
    ) -> bool {
        let raster = env.raster;
        let mut overlays_rect = frame.frame_inputs.overlays.bounds;
        let draws_overlay_of_layers = self.layer_overlay.latest_frame().is_some();
        if draws_overlay_of_layers {
            overlays_rect = overlays_rect.united(self.raster_rect());
        }
        if overlays_rect.is_empty() {
            self.layers.window_server.latest_compositor_overlays_surface_and_rect = None;
            self.layers
                .window_server
                .compositor_overlays_surface_holds_overlays_of_latest_frame = true;
            return true;
        }
        let surface_holds_overlays_of_frame = overlays_draw_same_as_in_latest_frame
            && !draws_overlay_of_layers
            && self
                .layers
                .window_server
                .compositor_overlays_surface_holds_overlays_of_latest_frame
            && self
                .layers
                .window_server
                .latest_compositor_overlays_surface_and_rect
                .as_ref()
                .is_some_and(|(_, rect)| *rect == overlays_rect);
        if surface_holds_overlays_of_frame {
            return true;
        }
        let overlays_size = size_of(overlays_rect);
        let Some(presentable) = self
            .layers
            .window_server
            .compositor_overlays_surface_pool
            .surface_for_next_content(overlays_size, like.gpu_backend_context(), || {
                raster.create_presentable_surface(overlays_size, Some(like), PixelRange::Standard)
            })
        else {
            return false;
        };
        let target = presentable.painting_surface();
        raster.clear(target, Color::TRANSPARENT);
        let state = target
            .target_state()
            .translated(-overlays_rect.x as f32, -overlays_rect.y as f32);
        target.with_target_state(state, || self.paint_overlays(env, target, frame.frame_inputs));
        self.layers.window_server.latest_compositor_overlays_surface_and_rect = Some((presentable, overlays_rect));
        // An overlay of the layers shows what the frame did, which the next frame does not repeat.
        self.layers
            .window_server
            .compositor_overlays_surface_holds_overlays_of_latest_frame = !draws_overlay_of_layers;
        true
    }

    /// Presents to the window server what it shows of the frame besides canvases and videos, once the tiles of the
    /// frame are rastered, and answers the sublayers it then shows, bottom to top. None where a surface could not be
    /// had, or where the frame has more sublayers than the window server shows of one.
    pub(super) fn present_layers_to_window_server(
        &mut self,
        env: &PresentingEnvironment<'_>,
        frame: &FrameToPaint<'_>,
        painted_layers: &PaintedLayers,
        like: &Rc<PaintingSurface>,
        overlays_draw_same_as_in_latest_frame: bool,
    ) -> Option<Vec<PlannedSublayer>> {
        if !self.present_compositor_overlays_to_window_server(env, frame, like, overlays_draw_same_as_in_latest_frame) {
            return None;
        }
        let sublayers = self.sublayers_shown_by_window_server(env, painted_layers);
        (sublayers.len() <= MAXIMUM_SUBLAYERS_THE_WINDOW_SERVER_SHOWS_OF_FRAME).then_some(sublayers)
    }

    /// Appends the sublayers of a painted layer the window server shows tile by tile, in the group of `group_index`,
    /// whose pixels are the frame's: a group per clip the layer is composited within, each in the one before, and in
    /// the innermost, the group of the layer's space, which holds `draws` of the layer: its tiles and a fill per run of
    /// tiles of one color.
    fn append_sublayers_of_tiled_layer(
        &self,
        sublayers: &mut Vec<PlannedSublayer>,
        compositing: &LayerCompositingInFrame,
        draws: Vec<TileDraw<'_>>,
        group_index: Option<usize>,
        raster_moves_by_whole_pixels_only: bool,
    ) {
        if draws.is_empty() {
            return;
        }
        let identity_of = |part: PartOfTiledLayer| identity_of_sublayer_that_is(part, compositing.identity);
        let mut innermost_group_index = group_index;
        if let Some(composite_clip) = compositing.composite_clip {
            sublayers.push(group_clipping_to(
                identity_of(PartOfTiledLayer::GroupClippingToCompositeClip),
                innermost_group_index,
                composite_clip.to_float(),
                CornerRadii::default(),
            ));
            innermost_group_index = Some(sublayers.len() - 1);
        }
        for (ordinal, (rounded_clip_rect, corner_radii)) in compositing.rounded_composite_clips.iter().enumerate() {
            sublayers.push(group_clipping_to(
                identity_of(PartOfTiledLayer::GroupClippingToRoundedCompositeClip { ordinal }),
                innermost_group_index,
                rounded_clip_rect.to_float(),
                *corner_radii,
            ));
            innermost_group_index = Some(sublayers.len() - 1);
        }
        sublayers.push(group(
            identity_of(PartOfTiledLayer::GroupOfSpace),
            innermost_group_index,
            Group {
                to_parent: match compositing.space_to_frame {
                    SpaceToFrame::Offset(offset) => AffineTransform {
                        values: [1.0, 0.0, 0.0, 1.0, offset.x as f32, offset.y as f32],
                    },
                    SpaceToFrame::Transform(transform) => transform,
                    SpaceToFrame::Projective(_) => {
                        unreachable!("the frame holds the layers of spaces it composites in perspective")
                    }
                },
                ..Group::default()
            },
        ));
        let index_of_group_of_space = Some(sublayers.len() - 1);
        // Scaled or moved by a fraction of a pixel, a tile is sampled at its border too, which can be transparent
        // beside an opaque tile.
        let window_server_samples_no_tile_border = raster_moves_by_whole_pixels_only
            && match compositing.space_to_frame {
                SpaceToFrame::Offset(_) => true,
                SpaceToFrame::Transform(transform) => AffineTransform::is_whole_pixel_translation(transform),
                SpaceToFrame::Projective(_) => false,
            };
        let mut ordinal_of_fill = 0;
        for draw in draws {
            match draw {
                TileDraw::TileSurface {
                    coord,
                    surface,
                    every_pixel_is_opaque,
                    rect_in_layer_space,
                    rect_in_surface,
                } => sublayers.push(PlannedSublayer {
                    identity: identity_of(PartOfTiledLayer::Tile {
                        column: coord.column,
                        row: coord.row,
                    }),
                    group_index: index_of_group_of_space,
                    content: SublayerContent::Tile {
                        surface: surface.clone(),
                        rect: rect_in_layer_space,
                        rect_in_surface,
                        every_pixel_is_opaque: every_pixel_is_opaque && window_server_samples_no_tile_border,
                    },
                }),
                TileDraw::FillOfJoinedOneColorTiles {
                    rect_in_layer_space,
                    color,
                } => {
                    if color.alpha() == 0 {
                        continue;
                    }
                    sublayers.push(PlannedSublayer {
                        identity: identity_of(PartOfTiledLayer::FillOfJoinedOneColorTiles {
                            ordinal: ordinal_of_fill,
                        }),
                        group_index: index_of_group_of_space,
                        content: SublayerContent::Color {
                            color,
                            rect: rect_in_layer_space,
                        },
                    });
                    ordinal_of_fill += 1;
                }
            }
        }
    }

    /// Appends the groups of a composited effect the window server composites, in the group of
    /// `group_index`, whose pixels are the frame's: a group per clip the effect is entered within, each in the one
    /// before, and in the innermost, the group of the effect, which composites the layers of the group at the effect's
    /// opacity. Answers the index of the group of the effect, whose pixels are the frame's too.
    fn append_effect_group(
        sublayers: &mut Vec<PlannedSublayer>,
        painted: &PaintedLayers,
        effect_group: GroupIndex,
        group_index: Option<usize>,
        rect_of_raster_shown: IntRect,
    ) -> Option<usize> {
        let node_index = effect_group;
        let node = &painted.stack.group(node_index);
        // The frame holds the layers inside an effect the window server cannot composite.
        let Some(Ok(placement)) = painted.window_server_placements_of_effects.of_node(node_index) else {
            return group_index;
        };
        let identity_of = |part: EffectSublayer| identity_of_sublayer_that_is(part, node.identity);
        let mut innermost_group_index = group_index;
        for (ordinal, (clip_rect, corner_radii)) in placement.clips.iter().enumerate() {
            sublayers.push(group_clipping_to(
                identity_of(EffectSublayer::GroupClippingToClipAroundEffect { ordinal }),
                innermost_group_index,
                *clip_rect,
                *corner_radii,
            ));
            innermost_group_index = Some(sublayers.len() - 1);
        }
        sublayers.push(group(
            identity_of(EffectSublayer::GroupOfEffect),
            innermost_group_index,
            Group {
                opacity: placement.opacity.clamp(0.0, 1.0),
                ..Group::default()
            },
        ));
        let index_of_group_of_effect = Some(sublayers.len() - 1);
        // The filtered backdrop is below all the effect holds. A window server filters whatever its window shows within
        // the region, and past the frame that is what the window holds next to the page.
        if let Some(backdrop) = &placement.backdrop
            && let region_shown_by_frame = backdrop.region.intersected(rect_of_raster_shown.to_float())
            && !region_shown_by_frame.is_empty()
        {
            let mut index_of_group_of_backdrop = index_of_group_of_effect;
            if backdrop.corner_radii.has_any_radius() {
                sublayers.push(group_clipping_to(
                    identity_of(EffectSublayer::GroupClippingToRoundedBackdropRegion),
                    index_of_group_of_effect,
                    backdrop.region,
                    backdrop.corner_radii,
                ));
                index_of_group_of_backdrop = Some(sublayers.len() - 1);
            }
            sublayers.push(PlannedSublayer {
                identity: identity_of(EffectSublayer::Backdrop),
                group_index: index_of_group_of_backdrop,
                content: SublayerContent::Backdrop(Backdrop {
                    region: region_shown_by_frame,
                    filters: backdrop.filters,
                }),
            });
        }
        index_of_group_of_effect
    }

    /// The sublayers the window server shows of a frame that did `painted` with its layers, bottom to top, each group
    /// before the sublayers in it.
    fn sublayers_shown_by_window_server(
        &self,
        env: &PresentingEnvironment<'_>,
        painted: &PaintedLayers,
    ) -> Vec<PlannedSublayer> {
        let layers = &self.layers.window_server;
        let mut sublayers = Vec::new();
        if !painted.shown_by_window_server() {
            return sublayers;
        }
        // Every sublayer of the page is in the pixels of the raster, which this group maps to those of the frame. It
        // is there for frames that do not move the raster too, so that a frame that does moves no sublayer to another
        // group.
        sublayers.push(group(
            GROUP_OF_RASTER_SUBLAYER_IDENTITY,
            None,
            Group {
                to_parent: painted.raster_to_frame.unwrap_or_else(AffineTransform::identity),
                ..Group::default()
            },
        ));
        let index_of_group_of_raster = Some(sublayers.len() - 1);
        // The remote layer scales the sublayers of a frame it scales to fit a view along with the frame.
        let raster_moves_by_whole_pixels_only = !env.scales_frames_to_fit
            && painted
                .raster_to_frame
                .is_none_or(AffineTransform::is_whole_pixel_translation);
        let rect_of_raster_shown = rect_of_raster_shown_through(painted.raster_to_frame, self.raster_rect());
        let mut entered_groups: Vec<Option<usize>> = Vec::new();
        let innermost_group_index =
            |entered_groups: &[Option<usize>]| entered_groups.last().copied().unwrap_or(index_of_group_of_raster);
        let surfaces: std::collections::HashMap<_, _> = painted
            .precomposited_effects
            .iter()
            .map(|effect| (effect.group_index, effect))
            .collect();
        visit_compositing_tree(
            &painted.stack,
            None,
            |child| match child {
                CompositeChild::Group(index) => surfaces
                    .get(&index)
                    .map(|surface| PartShownByWindowServer::SurfaceOfPrecompositedEffect(surface)),
                CompositeChild::Layer(index) => {
                    let layer = &painted.compositing_of_layers[index.0];
                    (layer.presentation == LayerPresentation::ShownByWindowServer
                        && !self.layer_overlay.hides_layer(&layer.identity))
                    .then_some(PartShownByWindowServer::Layer(layer))
                }
            },
            |step| {
                let compositing = match step {
                    CompositionStep::EnterGroup(effect_group) => {
                        let index_of_group_around = innermost_group_index(&entered_groups);
                        entered_groups.push(Self::append_effect_group(
                            &mut sublayers,
                            painted,
                            effect_group,
                            index_of_group_around,
                            rect_of_raster_shown,
                        ));
                        return;
                    }
                    CompositionStep::LeaveGroup => {
                        entered_groups.pop();
                        return;
                    }
                    CompositionStep::Composite(PartShownByWindowServer::SurfaceOfPrecompositedEffect(
                        precomposited,
                    )) => {
                        let surface_of_effect = self
                            .layers
                            .surfaces_of_precomposited_effects
                            .latest_surface_of(precomposited);
                        if let Some(surface) = surface_of_effect {
                            sublayers.push(PlannedSublayer {
                                identity: identity_of_sublayer_that_is(
                                    EffectSublayer::SurfaceOfPrecompositedEffect,
                                    precomposited.identity,
                                ),
                                group_index: innermost_group_index(&entered_groups),
                                content: SublayerContent::Tile {
                                    surface: surface.clone(),
                                    rect: precomposited.rect_in_raster,
                                    rect_in_surface: rect_of_size(size_of(precomposited.rect_in_raster)),
                                    every_pixel_is_opaque: false,
                                },
                            });
                        }
                        return;
                    }
                    CompositionStep::Composite(PartShownByWindowServer::Layer(compositing)) => compositing,
                };
                let layer_index = compositing.layer_index;
                let layer = compositing.layer_in(&painted.stack);
                let group_index = innermost_group_index(&entered_groups);
                if let LayerContent::Media(media) = layer.content {
                    let Some(Ok(placement)) = painted.window_server_placements_of_media.of_layer(layer_index) else {
                        return;
                    };
                    // Presentation checked this frame's live content. The plan holds IDs until the frame
                    // acquires the surfaces and video frames it will actually show.
                    let (planned_content, sublayer_identity_of_media) = match media.content {
                        LiveMedia::Canvas(id) => (PlannedContent::Canvas(id.0), CANVAS_SUBLAYER_IDENTITY_TAG | id.0),
                        LiveMedia::VideoFrame(id) => (PlannedContent::Video(id.0), VIDEO_SUBLAYER_IDENTITY_TAG | id.0),
                        LiveMedia::ImageFrame(_)
                        | LiveMedia::CompositedContext(_)
                        | LiveMedia::Caret
                        | LiveMedia::ScrollBar { .. } => return,
                    };
                    sublayers.push(PlannedSublayer {
                        identity: sublayer_identity_of_media
                            | (u64::from(media.ordinal) << MEDIA_ORDINAL_SHIFT_PAST_CANVAS_AND_VIDEO_IDS),
                        group_index,
                        content: SublayerContent::Placed {
                            content: planned_content,
                            placement: placement.clone(),
                        },
                    });
                    return;
                }
                if let LayerContent::OwnSurface(_) = layer.content {
                    let draws = self
                        .layers
                        .tiles
                        .own_surfaces_of(compositing.identity)
                        .map(|(scrollbar_part, surface, rect_in_layer_space)| TileDraw::TileSurface {
                            // The sublayer of a thumb is the same one in a frame that fills the gutter below it.
                            coord: TileCoord::new(i32::from(scrollbar_part == Some(ScrollbarPart::Thumb)), 0),
                            surface,
                            every_pixel_is_opaque: false,
                            rect_in_layer_space,
                            rect_in_surface: rect_of_size(size_of(rect_in_layer_space)),
                        })
                        .collect();
                    self.append_sublayers_of_tiled_layer(
                        &mut sublayers,
                        compositing,
                        draws,
                        group_index,
                        raster_moves_by_whole_pixels_only,
                    );
                    return;
                }
                let draws = self.layers.tiles.draws_reaching_into(compositing, rect_of_raster_shown);
                self.append_sublayers_of_tiled_layer(
                    &mut sublayers,
                    compositing,
                    draws,
                    group_index,
                    raster_moves_by_whole_pixels_only,
                );
            },
        );
        if let Some((surface, rect_in_frame)) = &layers.latest_compositor_overlays_surface_and_rect {
            sublayers.push(unclipped_untransformed_surface_sublayer(
                COMPOSITOR_OVERLAY_SUBLAYER_IDENTITY,
                surface,
                *rect_in_frame,
            ));
        }
        sublayers
    }
}
