/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the scroll logic of the compositor makes of the recording a document published last, before the recording
//! reaches the compositor, for tests.

use crate::painting::display_list::storage::DisplayListStorage;
use crate::painting::presentation::display_list_properties_of;
use crate::painting::record::RecordingOutput;
use crate::render_state::DocumentHost;
use libcompositing_rust::scrolling::{DisplayList, FirstWheelStepRouteForTesting};
use libgfx_rust::FloatPoint;
use std::sync::Arc;

/// The display list `output` published, as the compositor takes it, and the tree it was recorded against.
fn display_list_of(
    output: &RecordingOutput,
) -> Option<(DisplayList, Arc<crate::painting::visual_context::VisualContextTree>)> {
    let tree = output.visual_context_tree.clone()?;
    let properties = display_list_properties_of(output);
    let display_list = DisplayList::new(
        DisplayListStorage::recorded_chunks(output.chunks.iter().map(|chunk| &**chunk.latest()), tree.clone()),
        properties.id,
        properties.compatible_visual_context_tree_structural_epoch,
        output.async_scrolling_metadata.clone(),
        properties.surface_clear_color,
        properties.root_group_color,
    );
    Some((display_list, tree))
}

/// The recording `host`'s document published last, as the compositor takes it.
fn published_display_list(
    host: &DocumentHost,
) -> Option<(DisplayList, Arc<crate::painting::visual_context::VisualContextTree>)> {
    let recording = host.recording().published_recording()?;
    display_list_of(&recording)
}

/// The scrolling state of the recording `host`'s document published last, as JSON, or the empty one where it published
/// none.
pub(crate) fn async_scrolling_state_json(host: &DocumentHost) -> String {
    let display_list = published_display_list(host);
    libcompositing_rust::ffi::recorded_display_list_async_scrolling_state_json(
        display_list.as_ref().map(|(display_list, tree)| (display_list, tree)),
    )
}

/// Where the first step of a wheel gesture at `position` by `delta_in_css_pixels` goes through the recording `host`'s
/// document published last, if it published one.
pub(crate) fn route_first_wheel_step(
    host: &DocumentHost,
    newest_wheel_event_listener_state_generation: u64,
    position: FloatPoint,
    delta_in_css_pixels: FloatPoint,
) -> Option<FirstWheelStepRouteForTesting> {
    let (display_list, tree) = published_display_list(host)?;
    Some(libcompositing_rust::ffi::recorded_display_list_route_first_wheel_step(
        &display_list,
        &tree,
        (*host.scroll_state()).clone(),
        newest_wheel_event_listener_state_generation,
        position,
        delta_in_css_pixels,
    ))
}

/// Whether a box of the recording `host`'s document published last blocks a wheel event at `position`.
pub(crate) fn blocks_wheel_event_at(host: &DocumentHost, position: FloatPoint) -> bool {
    published_display_list(host).is_some_and(|(display_list, tree)| {
        libcompositing_rust::ffi::recorded_display_list_blocks_wheel_event_at(
            &display_list,
            &tree,
            (*host.scroll_state()).clone(),
            position,
        )
    })
}
