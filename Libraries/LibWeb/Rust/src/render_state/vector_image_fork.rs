/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A fork of the render state of an SVG image's document, which the thread that records a page lays out and records at
//! the sizes the page draws the image at. The document itself is the main thread's, but nothing a new size changes needs
//! it once the main thread has rendered the image: it only forks documents whose style does not follow their viewport.

use super::{DetachedFork, DocumentHost, RenderState};
use crate::css::css_pixels::{CssPixelRect, CssPixels};
use crate::layout::ClockRound;
use crate::painting::paint_passes::{
    note_filtered_boxes_resized, refresh_scroll_state, rendering_preparation_pending,
    update_accumulated_visual_contexts,
};
use crate::painting::record::RecordingInputs;
use crate::painting::record::publish::{
    VectorImagesAtNewSizes, publish_to_presenter, publish_with_vector_images, renders_vector_images,
    vector_image_records_beside_host,
};
use crate::painting::record::recorder_state::RecorderState;
use crate::painting::recording_slot::{FrameInputs, freeze_recording_frame, record_frame};
use crate::painting::vector_image_cache::{FfiVectorImageKey, VectorImageCache};
use crate::painting::vector_image_records::VectorImageRecords;
use crate::stage::MainThread;
use libgfx_rust::{IntRect, IntSize};
use std::sync::Arc;

pub(crate) struct VectorImageFork {
    state: DetachedFork,
    round: ClockRound,
    /// The inputs of the host's last recording of the document, which differ from those of a recording at another size
    /// only in the size.
    inputs: RecordingInputs,
    raster_scale: f32,
    color_scheme: u8,
    /// How many of the last sizes the fork left to the host for an SVG image that the image draws itself.
    sizes_left_to_host_in_a_row: u8,
}

/// An image drawn in the image has its own fork after the host rendered it at two sizes. One that has none by then never
/// gets one, and each try lays the image out and records it in vain.
const MOST_SIZES_LEFT_TO_HOST_IN_A_ROW: u8 = 3;

const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<VectorImageFork>();
};

/// The sizes a fork leaves to the host.
pub(crate) enum ForkNeedsHost {
    /// This one, for which an SVG image that the image draws itself has yet to be rendered, or to get a fork.
    ForThisSize,
    ForEverySize,
}

impl VectorImageFork {
    /// Forks the render state of `host`'s document, which was just rendered for `key` and recorded with `inputs`.
    pub(crate) fn new(
        main_thread: &MainThread,
        host: &DocumentHost,
        read: &super::BegunRead,
        key: &FfiVectorImageKey,
        inputs: RecordingInputs,
    ) -> Option<Self> {
        let round = crate::layout::seal_clock_round(main_thread, host, read)?;
        Some(Self {
            state: host.ask(read, |state: &mut RenderState| state.detached_fork()),
            round,
            inputs,
            raster_scale: key.raster_scale,
            color_scheme: key.color_scheme,
            sizes_left_to_host_in_a_row: 0,
        })
    }

    /// Whether `renderings` holds one in the raster scale and color scheme of the fork.
    pub(crate) fn is_of_a_rendering_in(&self, renderings: &VectorImageCache) -> bool {
        renderings.holds_scale_and_color_scheme(self.raster_scale, self.color_scheme)
    }

    /// Whether the fork renders for `key`: its style is of one raster scale and color scheme.
    pub(crate) fn renders_for(&self, key: &FfiVectorImageKey) -> bool {
        self.raster_scale.to_bits() == key.raster_scale.to_bits() && self.color_scheme == key.color_scheme
    }

    /// Renders the image for `key`, as the host does: lays the document out in a viewport of its size, prepares it for
    /// painting and records all of it.
    pub(crate) fn render(&mut self, key: &FfiVectorImageKey) -> Result<Arc<VectorImageRecords>, ForkNeedsHost> {
        debug_assert!(self.renders_for(key));
        self.lay_out(key.css_width, key.css_height)?;

        let inputs = self.inputs_for(key);
        let arena = self.state.arena.arena_mut();
        let viewport = arena.layout_root();
        arena.settle_scrollable_overflow();
        note_filtered_boxes_resized(arena);
        if arena.svg_paint_resources().needs_sync() {
            return Err(ForkNeedsHost::ForEverySize);
        }
        if let Some(pending) = rendering_preparation_pending(arena) {
            pending.prepare(arena, None);
        }
        let tree_inputs = arena
            .paint_state()
            .visual_context
            .last_tree_inputs
            .ok_or(ForkNeedsHost::ForEverySize)?;
        update_accumulated_visual_contexts(arena, viewport, tree_inputs);
        refresh_scroll_state(
            arena,
            tree_inputs.device_pixels_per_css_pixel,
            inputs.device_viewport_size,
        );

        let frame_inputs = FrameInputs {
            viewport,
            css_viewport_rect: inputs.css_viewport_rect,
            publishes_recording: false,
            published_root_background_canvas_rect: None,
        };
        let frozen = freeze_recording_frame(arena, frame_inputs).ok_or(ForkNeedsHost::ForEverySize)?;
        let mut inputs = inputs;
        inputs.uncaptured.root_background_source = frozen.root_background_source;

        // NB: The recorder state is new, so the recording copies nothing of the one before it, which was of another size.
        let mut recorder = RecorderState::default();
        let (pending, _) = record_frame(frozen.frame, &mut recorder, viewport, false, inputs);
        let output = if renders_vector_images(&pending) {
            let Some(vector_images) =
                vector_image_records_beside_host(&pending, &recorder, VectorImagesAtNewSizes::Render)
            else {
                self.sizes_left_to_host_in_a_row += 1;
                return Err(if self.sizes_left_to_host_in_a_row < MOST_SIZES_LEFT_TO_HOST_IN_A_ROW {
                    ForkNeedsHost::ForThisSize
                } else {
                    ForkNeedsHost::ForEverySize
                });
            };
            publish_with_vector_images(pending, &recorder, &vector_images)
        } else {
            publish_to_presenter(pending, &recorder)
        };
        self.sizes_left_to_host_in_a_row = 0;
        Ok(VectorImageRecords::recorded(
            &output.display_list(),
            &output.resources,
            key.raster_viewport_size(),
        ))
    }

    fn lay_out(&mut self, width: CssPixels, height: CssPixels) -> Result<(), ForkNeedsHost> {
        self.round.set_viewport_size(width, height);
        let arena = self.state.arena.arena_mut();
        let viewport = arena.layout_root();
        if viewport.is_invalid() {
            return Err(ForkNeedsHost::ForEverySize);
        }
        arena.set_needs_layout_update(viewport, true);
        // What the round owes goes with the fork, which no host takes back.
        let mut owed = Vec::new();
        let answer = self
            .round
            .run(&mut self.state.arena, &mut owed)
            .map_err(|_| ForkNeedsHost::ForEverySize)?;
        // The host evaluates the queries of a container whose size moved.
        if answer.is_some_and(|answer| answer.resized_size_containers().next().is_some())
            || !self.state.arena.arena().layout_is_up_to_date(false)
        {
            return Err(ForkNeedsHost::ForEverySize);
        }
        Ok(())
    }

    fn inputs_for(&self, key: &FfiVectorImageKey) -> RecordingInputs {
        let device_length = |length: CssPixels| (length.to_double() * f64::from(key.raster_scale)).round() as i32;
        let device_viewport_size = IntSize {
            width: device_length(key.css_width),
            height: device_length(key.css_height),
        };
        let mut inputs = self.inputs.clone();
        inputs.publishes_recording = false;
        inputs.device_viewport_size = device_viewport_size;
        inputs.css_viewport_rect = CssPixelRect {
            x: CssPixels::default(),
            y: CssPixels::default(),
            width: key.css_width,
            height: key.css_height,
        };
        inputs.bitmap_rect = IntRect {
            x: 0,
            y: 0,
            width: device_viewport_size.width,
            height: device_viewport_size.height,
        };
        inputs
    }
}
