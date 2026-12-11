/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What one paint draws, as plain data that a painter can take more than once.

use crate::display_list::commands::{EffectNodeIndex, ReplayLayer};
use crate::display_list::placement::CompositeClipPath;
use crate::display_list::replay::{
    CompositeClipsOfRaster, CompositedInto, RecordsContext, ReplayCanvas, ReplayFrame, ReplayPainter, ReplaySelection,
    composite_inside_effects, replay_display_list, replay_records,
};
use crate::display_list::storage::{DisplayListStorage, ListSpan};
use crate::host::CanvasAtStart;
use crate::visual_context::VisualContextTree;
use libgfx_rust::{Color, CornerRadii, FloatMatrix4x4, FloatVector3, IntRect};
use std::ffi::c_void;

pub enum PaintSource<'a> {
    List {
        tree: &'a VisualContextTree,
        display_list: &'a DisplayListStorage,
        root_group_color: Color,
        frame: ReplayFrame<'a>,
        selection: ReplaySelection<'a>,
    },
    /// Rasters of a frame, composited inside the effects that the compositor applies to them, see
    /// `composite_inside_effects()`.
    Composite {
        tree: &'a VisualContextTree,
        display_list: &'a DisplayListStorage,
        root_group_color: Color,
        frame: ReplayFrame<'a>,
        composited_into: CompositedInto,
        steps: &'a CompositeSteps,
    },
    /// Records drawn over a frame in the space of the viewport, in parts.
    Overlay {
        tree: &'a VisualContextTree,
        parts: &'a [OverlayPart<'a>],
    },
}

impl PaintSource<'_> {
    /// How far above SDR white the gain maps of images may draw, where the selection of the records says so.
    pub fn gain_map_headroom(&self) -> Option<f32> {
        match self {
            Self::List { selection, .. } => selection.gain_map_headroom,
            Self::Composite { .. } | Self::Overlay { .. } => None,
        }
    }
}

pub struct OverlayPart<'a> {
    pub records: &'a [u8],
    pub layer: Option<ReplayLayer>,
}

#[derive(Clone, Copy)]
pub enum CompositeStep {
    EnterEffect(EffectNodeIndex),
    LeaveEffect,
    PushPlaneClip {
        first: u32,
        count: u32,
    },
    PopPlaneClip,
    DrawRaster {
        surface: *mut c_void,
        source_rect: IntRect,
        target_rect: IntRect,
        clips: CompositeStepClips,
        target_to_surface: Option<FloatMatrix4x4>,
        /// Every pixel of `source_rect` of the surface is opaque.
        opaque: bool,
    },
    FillRect {
        rect: IntRect,
        color: Color,
        clips: CompositeStepClips,
        rect_to_surface: Option<FloatMatrix4x4>,
    },
    ReplayRecords(ListSpan),
}

/// The clips of a step: a rect and ranges into the rounded rects and paths of `CompositeSteps`.
#[derive(Clone, Copy)]
pub struct CompositeStepClips {
    pub rect: Option<IntRect>,
    pub rounded_rects: (u32, u32),
    pub paths: (u32, u32),
}

#[derive(Default)]
pub struct CompositeSteps {
    pub steps: Vec<CompositeStep>,
    vertices: Vec<FloatVector3>,
    pub rounded_rects: Vec<(IntRect, CornerRadii)>,
    pub paths: Vec<CompositeClipPath>,
}

impl CompositeSteps {
    pub fn enter_effect(&mut self, effect: EffectNodeIndex) {
        self.steps.push(CompositeStep::EnterEffect(effect));
    }

    pub fn leave_effect(&mut self) {
        self.steps.push(CompositeStep::LeaveEffect);
    }

    pub fn push_plane_clip(&mut self, vertices: &[FloatVector3]) {
        let first = self.vertices.len() as u32;
        self.vertices.extend_from_slice(vertices);
        self.steps.push(CompositeStep::PushPlaneClip {
            first,
            count: vertices.len() as u32,
        });
    }

    pub fn pop_plane_clip(&mut self) {
        self.steps.push(CompositeStep::PopPlaneClip);
    }

    pub(crate) fn plane_clip(&self, first: u32, count: u32) -> &[FloatVector3] {
        &self.vertices[first as usize..(first + count) as usize]
    }

    pub fn draw_raster(
        &mut self,
        surface: *mut c_void,
        source_rect: IntRect,
        target_rect: IntRect,
        clips: CompositeClipsOfRaster<'_>,
        target_to_surface: Option<FloatMatrix4x4>,
        opaque: bool,
    ) {
        let clips = self.clips(clips);
        self.steps.push(CompositeStep::DrawRaster {
            surface,
            source_rect,
            target_rect,
            clips,
            target_to_surface,
            opaque,
        });
    }

    pub fn fill_rect(
        &mut self,
        rect: IntRect,
        color: Color,
        clips: CompositeClipsOfRaster<'_>,
        rect_to_surface: Option<FloatMatrix4x4>,
    ) {
        let clips = self.clips(clips);
        self.steps.push(CompositeStep::FillRect {
            rect,
            color,
            clips,
            rect_to_surface,
        });
    }

    pub fn replay_records(&mut self, span: ListSpan) {
        self.steps.push(CompositeStep::ReplayRecords(span));
    }

    fn clips(&mut self, clips: CompositeClipsOfRaster<'_>) -> CompositeStepClips {
        let rounded_rects_start = self.rounded_rects.len() as u32;
        let paths_start = self.paths.len() as u32;
        self.rounded_rects.extend_from_slice(clips.rounded_rects);
        self.paths.extend_from_slice(clips.paths);
        CompositeStepClips {
            rect: clips.rect,
            rounded_rects: (rounded_rects_start, self.rounded_rects.len() as u32),
            paths: (paths_start, self.paths.len() as u32),
        }
    }

    pub fn clips_of(&self, clips: &CompositeStepClips) -> CompositeClipsOfRaster<'_> {
        CompositeClipsOfRaster {
            rect: clips.rect,
            rounded_rects: &self.rounded_rects[clips.rounded_rects.0 as usize..clips.rounded_rects.1 as usize],
            paths: &self.paths[clips.paths.0 as usize..clips.paths.1 as usize],
        }
    }
}

pub fn play_paint_source<Painter: ReplayPainter + ?Sized>(
    source: &PaintSource<'_>,
    start: CanvasAtStart,
    painter: &mut Painter,
) {
    match source {
        PaintSource::List {
            tree,
            display_list,
            root_group_color,
            frame,
            selection,
        } => replay_display_list(tree, display_list, *root_group_color, frame, *selection, start, painter),
        PaintSource::Composite {
            tree,
            display_list,
            root_group_color,
            frame,
            composited_into,
            steps,
        } => composite_inside_effects(
            tree,
            display_list,
            *root_group_color,
            frame,
            *composited_into,
            start,
            painter,
            steps,
        ),
        PaintSource::Overlay { tree, parts } => {
            let mut canvas = ReplayCanvas::new(painter, start);
            let frame = ReplayFrame::unscrolled(0);
            let context = RecordsContext {
                tree,
                frame: &frame,
                scrollbar_part: None,
            };
            for part in *parts {
                if let Some(layer) = &part.layer {
                    canvas.push_layer(layer);
                }
                replay_records(part.records, &context, &mut canvas);
                if part.layer.is_some() {
                    canvas.pop();
                }
            }
        }
    }
}
