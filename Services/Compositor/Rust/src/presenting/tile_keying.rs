/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Warms the tile keys of a frame that needs to bind layers, using the same keying as a synchronous frame.

use crate::core::messages::display_list_timing_enabled;
use libcompositing_rust::display_list::commands::{
    CanvasId, CompositorContextId, ImageFrameResourceId, VideoSinkHandle,
};
use libcompositing_rust::display_list::layers::{LayerIndex, LayerStack};
use libcompositing_rust::display_list::placement::RasterSpaceGeometrySnapshot;
use libcompositing_rust::display_list::replay::ScrollbarShownByFrame;
use libcompositing_rust::display_list::storage::DisplayListStorage;
use libcompositing_rust::display_list::summary::DisplayListSummary;
use libcompositing_rust::display_list::tile_keys::{
    ContentHash, FrameStateReadByReplay, KeyedTile, LayerTileKeys, LiveContentVersions, TileCoverage, TileKeyingOfList,
    TileKeyingOfRasterSpace,
};
use libcompositing_rust::display_list::tiles::TileCoord;
use libcompositing_rust::visual_context::VisualContextTree;
use libgfx_rust::{Color, IntRect};
use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Publishes to the context's own result slot, and answers whether it still needs a wake.
pub(crate) type TileKeyingTask = Box<dyn FnOnce() -> bool + Send>;

#[derive(Default)]
pub(super) struct LiveContentVersionsSnapshot {
    canvases: HashMap<CanvasId, u64>,
    videos: HashMap<VideoSinkHandle, u64>,
    images: HashMap<ImageFrameResourceId, (Option<u64>, bool)>,
    contexts: HashMap<CompositorContextId, u64>,
}

impl LiveContentVersionsSnapshot {
    pub(super) fn take(summary: &DisplayListSummary, live: &dyn LiveContentVersions) -> Self {
        Self {
            canvases: summary
                .canvas_ids
                .iter()
                .map(|&id| {
                    let id = CanvasId(id);
                    (id, live.canvas_content_generation(id))
                })
                .collect(),
            videos: summary
                .video_sink_handles
                .iter()
                .filter_map(|&id| {
                    let id = VideoSinkHandle(id);
                    live.video_frame_id(id).map(|version| (id, version))
                })
                .collect(),
            images: summary
                .image_frame_ids
                .iter()
                .map(|&id| {
                    let id = ImageFrameResourceId(id);
                    (
                        id,
                        (live.image_frame_pixel_generation(id), live.image_frame_has_gain_map(id)),
                    )
                })
                .collect(),
            contexts: summary
                .composited_context_ids
                .iter()
                .filter_map(|&id| {
                    let id = CompositorContextId(id);
                    live.nested_context_frame_generation(id).map(|version| (id, version))
                })
                .collect(),
        }
    }
}

impl LiveContentVersions for LiveContentVersionsSnapshot {
    fn canvas_content_generation(&self, id: CanvasId) -> u64 {
        self.canvases.get(&id).copied().unwrap_or_default()
    }

    fn video_frame_id(&self, id: VideoSinkHandle) -> Option<u64> {
        self.videos.get(&id).copied()
    }

    fn image_frame_pixel_generation(&self, id: ImageFrameResourceId) -> Option<u64> {
        self.images.get(&id).and_then(|&(generation, _)| generation)
    }

    fn image_frame_has_gain_map(&self, id: ImageFrameResourceId) -> bool {
        self.images.get(&id).is_some_and(|&(_, gain_map)| gain_map)
    }

    fn nested_context_frame_generation(&self, id: CompositorContextId) -> Option<u64> {
        self.contexts.get(&id).copied()
    }
}

#[derive(Clone, Copy)]
pub(super) struct LayerTileKeyingInputs {
    pub shown_rect: IntRect,
    pub kept_rect: IntRect,
    pub frame_rect: Option<IntRect>,
    pub coverage_clip: Option<IntRect>,
    pub raster_settings_hash: ContentHash,
    pub clear_color: Color,
}

impl LayerTileKeyingInputs {
    pub(super) fn part_of_cell_needed(self, stack: &LayerStack, tile: &KeyedTile) -> IntRect {
        let needed = if tile.layer_index == stack.base_layer {
            tile.coord.cell_rect()
        } else {
            tile.content_bounds
        };
        // A tile of the viewport's space is rastered over all of its cell within the space.
        self.coverage_clip.map_or(needed, |clip| needed.intersected(clip))
    }

    pub(super) fn key_tiles(
        self,
        keying: &TileKeyingOfRasterSpace<'_>,
        keys: &mut LayerTileKeys,
        stack: &LayerStack,
    ) -> u64 {
        keying
            .key_shown_tiles(
                keys,
                stack,
                self.raster_settings_hash,
                self.shown_rect,
                self.kept_rect,
                self.frame_rect,
            )
            .cells_binned as u64
    }
}

pub(super) struct TileKeyingJob {
    pub storage: Arc<DisplayListStorage>,
    pub tree: Arc<VisualContextTree>,
    pub stack: Arc<LayerStack>,
    pub geometries: Vec<Arc<RasterSpaceGeometrySnapshot>>,
    /// The inputs of layers that need a new binding, in layer index order.
    pub layers: Vec<(LayerIndex, LayerTileKeyingInputs)>,
    pub scrollbars: Vec<ScrollbarShownByFrame>,
    pub time_ns: i64,
    pub live_content: LiveContentVersionsSnapshot,
}

pub(super) struct KeyedLayer {
    pub index: LayerIndex,
    pub inputs: LayerTileKeyingInputs,
    pub keys: LayerTileKeys,
    pub cells_binned: u64,
    pub coverage_by_cell: HashMap<TileCoord, (ContentHash, TileCoverage)>,
}

struct TileKeyingTiming {
    submitted_at: Instant,
    job: Duration,
    waited: Duration,
    frames_meanwhile: u64,
}

pub(super) struct PreparedTileKeying {
    pub storage: Arc<DisplayListStorage>,
    pub tree: Arc<VisualContextTree>,
    pub stack: Arc<LayerStack>,
    pub geometries: Vec<Arc<RasterSpaceGeometrySnapshot>>,
    pub layers: Vec<KeyedLayer>,
    pub chunks_placed: u64,
    timing: Option<TileKeyingTiming>,
}

impl PreparedTileKeying {
    pub(super) fn into_layers_for_frame(
        mut self,
        storage: &Arc<DisplayListStorage>,
        tree: &Arc<VisualContextTree>,
        stack: &Arc<LayerStack>,
        layer_has_no_keys_with: impl Fn(LayerIndex, &Arc<RasterSpaceGeometrySnapshot>) -> bool,
    ) -> (Vec<KeyedLayer>, u64) {
        let layers = self.layers.len();
        let cells: u64 = self.layers.iter().map(|layer| layer.cells_binned).sum();
        if Arc::ptr_eq(&self.storage, storage) && Arc::ptr_eq(&self.stack, stack) {
            // Samples can change which runs belong to a depth-sorted context, independently of a space's geometry.
            // This check is for adopting a worker result. Bindings kept from the preceding frame do not use it.
            let changed_depth_sorting = (!Arc::ptr_eq(&self.tree, tree)
                && tree.transform_animation_animates_plane_of_sorting_context())
            .then(|| (storage.depth_sorting(&self.tree), storage.depth_sorting(tree)))
            .filter(|(before, now)| !Arc::ptr_eq(before, now));
            self.layers.retain(|layer| {
                let snapshot = &self.geometries[stack.space_of_layer(layer.index).0];
                layer_has_no_keys_with(layer.index, snapshot)
                    && changed_depth_sorting
                        .as_ref()
                        .is_none_or(|(before, now)| layer.keys.binding_reads_same_depth_sorting(storage, before, now))
            });
        } else {
            self.layers.clear();
        }
        if let Some(timing) = self.timing {
            let adopted = self.layers.len();
            let _ = writeln!(
                std::io::stderr(),
                "TILE_KEYING layers={} adopted={} dropped={} cells={} job={} µs waited={} µs frames_meanwhile={}",
                layers,
                adopted,
                layers - adopted,
                cells,
                timing.job.as_micros(),
                timing.waited.as_micros(),
                timing.frames_meanwhile,
            );
        }
        let chunks_placed = if self.layers.is_empty() { 0 } else { self.chunks_placed };
        (self.layers, chunks_placed)
    }
}

impl TileKeyingJob {
    fn prepare(self) -> PreparedTileKeying {
        let (layers, chunks_placed) = {
            let frame_state = FrameStateReadByReplay {
                scrollbars: &self.scrollbars,
                time_ns: self.time_ns,
                live_content: &self.live_content,
            };
            let list = TileKeyingOfList::new(&self.storage, &self.tree, &self.stack, frame_state);
            let geometries: Vec<_> = self
                .geometries
                .iter()
                .map(|geometry| geometry.geometry_for_tree(&self.tree))
                .collect();
            let keying: Vec<_> = geometries
                .iter()
                .map(|geometry| TileKeyingOfRasterSpace::new(&list, geometry))
                .collect();
            let layers = self
                .layers
                .iter()
                .map(|&(index, inputs)| {
                    let keying = &keying[self.stack.space_of_layer(index).0];
                    let mut keys = keying.bind_layer(&self.stack, index);
                    let cells_binned = inputs.key_tiles(keying, &mut keys, &self.stack);
                    let coverage_by_cell = keys
                        .tiles_within(inputs.shown_rect)
                        .filter_map(|tile| {
                            let needed = inputs.part_of_cell_needed(&self.stack, tile);
                            (!needed.is_empty()).then(|| {
                                (
                                    tile.coord,
                                    (
                                        tile.content_hash,
                                        keying.coverage_of_tile(&keys, tile, needed, inputs.clear_color),
                                    ),
                                )
                            })
                        })
                        .collect();
                    KeyedLayer {
                        index,
                        inputs,
                        keys,
                        cells_binned,
                        coverage_by_cell,
                    }
                })
                .collect();
            (layers, keying.iter().map(|space| space.chunks_placed()).sum())
        };
        PreparedTileKeying {
            storage: self.storage,
            tree: self.tree,
            stack: self.stack,
            geometries: self.geometries,
            layers,
            chunks_placed,
            timing: None,
        }
    }
}

/// A result slot owned by the context. A destroyed context can neither retain a result nor receive a wake for it.
pub(super) struct PendingTileKeying {
    result: Arc<Mutex<Option<PreparedTileKeying>>>,
    pub(super) live_frame_wait: Option<&'static str>,
    pub(super) frames_meanwhile: u64,
}

impl PendingTileKeying {
    pub(super) fn new(job: TileKeyingJob) -> (Self, TileKeyingTask) {
        let result = Arc::new(Mutex::new(None));
        let pending = Arc::downgrade(&result);
        let submitted_at = display_list_timing_enabled().then(Instant::now);
        let task = Box::new(move || {
            if pending.strong_count() == 0 {
                return false;
            }
            let started_at = Instant::now();
            let mut prepared = job.prepare();
            prepared.timing = submitted_at.map(|submitted_at| TileKeyingTiming {
                submitted_at,
                job: started_at.elapsed(),
                waited: Duration::ZERO,
                frames_meanwhile: 0,
            });
            let Some(result) = pending.upgrade() else {
                return false;
            };
            *result.lock().unwrap() = Some(prepared);
            true
        });
        (
            Self {
                result,
                live_frame_wait: Some("no-painted-frame"),
                frames_meanwhile: 0,
            },
            task,
        )
    }

    pub(super) fn is_ready(&self) -> bool {
        self.result.lock().unwrap().is_some()
    }

    pub(super) fn take(self) -> PreparedTileKeying {
        let mut result = self.result.lock().unwrap().take().expect("tile keying has completed");
        if let Some(timing) = &mut result.timing {
            timing.waited = timing.submitted_at.elapsed();
            timing.frames_meanwhile = self.frames_meanwhile;
        }
        result
    }
}

pub(super) enum TileKeyingAttempt<'a> {
    Synchronous,
    /// Continue drawing with the live stack while the pending stack's keys are worked out.
    LiveStack,
    MaySubmit(&'a dyn Fn(TileKeyingTask)),
    Completed(PreparedTileKeying),
}

impl TileKeyingAttempt<'_> {
    /// Once the result is taken, this frame keys synchronously if the inputs have changed.
    pub(super) fn take_completed(&mut self) -> Option<PreparedTileKeying> {
        match std::mem::replace(self, Self::Synchronous) {
            Self::Completed(prepared) => Some(prepared),
            attempt => {
                *self = attempt;
                None
            }
        }
    }
}
