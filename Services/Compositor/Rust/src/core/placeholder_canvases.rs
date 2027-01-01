/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The placeholder canvases of WebContent processes, each of which shows the frames that an OffscreenCanvas commits to
//! it, from whichever process the OffscreenCanvas is in.

use super::CompositorCore;
use crate::host::WebContentClientId;
use crate::raster_host::SharedMemory;
use crate::surfaces::presentable_surface::PresentableSurfacePool;
use crate::webgl::host::MappedMemory;
use ak::time::MonotonicTime;
use libcompositing_rust::display_list::commands::CanvasId;
use libcompositing_rust::ipc_types::compositor_web_content_client::messages::PlaceholderCanvasCommitted;
use libcompositing_rust::ipc_types::{
    Compositing_PlaceholderCanvasToken as Token, Gfx_AlphaType, Web_Bindings_PredefinedColorSpace,
};
use libcompositing_rust::scrolling::CompositorContextId;
use libgfx_rust::{IntRect, IntSize};
use std::collections::HashMap;

struct PlaceholderCanvas {
    owner: WebContentClientId,
    canvas_id: CanvasId,
    presented_surfaces: PresentableSurfacePool,
    size: IntSize,
    is_origin_clean: bool,
}

/// What an OffscreenCanvas committed.
#[derive(Clone, Copy)]
pub(super) struct PlaceholderCanvasCommit {
    pub client: WebContentClientId,
    /// Empty where the OffscreenCanvas has no pixels.
    pub source_canvas_id: Option<CanvasId>,
    pub size: IntSize,
    pub is_origin_clean: bool,
}

#[derive(Default)]
pub struct PlaceholderCanvases {
    placeholders: HashMap<Token, PlaceholderCanvas>,
    /// What each OffscreenCanvas committed last, a frame only while its canvas exists. An OffscreenCanvas that does not
    /// draw again has nobody to tell it of a placeholder that was allocated after its commit.
    last_commits: HashMap<Token, PlaceholderCanvasCommit>,
}

impl PlaceholderCanvases {
    fn of_client(&self, client: WebContentClientId, canvas_id: CanvasId) -> Option<&PlaceholderCanvas> {
        self.placeholders
            .values()
            .find(|placeholder| placeholder.owner == client && placeholder.canvas_id == canvas_id)
    }

    pub(super) fn source_was_destroyed(&mut self, client: WebContentClientId, canvas_id: CanvasId) {
        self.last_commits
            .retain(|_, commit| commit.client != client || commit.source_canvas_id != Some(canvas_id));
    }
}

impl CompositorCore {
    pub(super) fn allocate_placeholder_canvas(
        &self,
        owner: WebContentClientId,
        token: Token,
        size: IntSize,
        is_origin_clean: bool,
        now: MonotonicTime,
    ) -> Result<CanvasId, &'static str> {
        let canvas_id = CanvasId(self.raster.canvas_surfaces().reserve_ids(1));
        let last_commit = {
            let mut placeholders = self.placeholder_canvases.borrow_mut();
            if placeholders.placeholders.contains_key(&token) {
                return Err("WebContent allocated a placeholder canvas that there is already");
            }
            let placeholder = PlaceholderCanvas {
                owner,
                canvas_id,
                presented_surfaces: PresentableSurfacePool::default(),
                size,
                is_origin_clean,
            };
            placeholders.placeholders.insert(token, placeholder);
            placeholders.last_commits.get(&token).copied()
        };
        if let Some(commit) = last_commit {
            self.show_commit_in_placeholder_canvas(token, commit, now);
        }
        Ok(canvas_id)
    }

    pub(super) fn release_placeholder_canvas(&self, client: WebContentClientId, token: Token) {
        let canvas_id = {
            let mut placeholders = self.placeholder_canvases.borrow_mut();
            let Some(placeholder) = placeholders.placeholders.get(&token).filter(|it| it.owner == client) else {
                return;
            };
            let canvas_id = placeholder.canvas_id;
            placeholders.placeholders.remove(&token);
            placeholders.last_commits.remove(&token);
            canvas_id
        };
        self.raster.canvas_surfaces().remove(client, canvas_id);
        self.canvas_was_destroyed(client, canvas_id);
    }

    pub fn forget_placeholder_canvases_of_client(&self, client: WebContentClientId) {
        let mut placeholders = self.placeholder_canvases.borrow_mut();
        placeholders
            .placeholders
            .retain(|_, placeholder| placeholder.owner != client);
        placeholders.last_commits.retain(|_, commit| commit.client != client);
    }

    pub(super) fn commit_placeholder_canvas(&self, token: Token, commit: PlaceholderCanvasCommit, now: MonotonicTime) {
        self.placeholder_canvases
            .borrow_mut()
            .last_commits
            .insert(token, commit);
        self.show_commit_in_placeholder_canvas(token, commit, now);
    }

    /// Has the placeholder show a copy of the frame, or nothing where the OffscreenCanvas has no pixels.
    fn show_commit_in_placeholder_canvas(&self, token: Token, commit: PlaceholderCanvasCommit, now: MonotonicTime) {
        let _entered = self.enter();

        let (owner, canvas_id, owner_knows_of_it) = {
            let mut placeholders = self.placeholder_canvases.borrow_mut();
            let Some(placeholder) = placeholders.placeholders.get_mut(&token) else {
                return;
            };
            let surfaces = self.raster.canvas_surfaces();
            if let Some(source_canvas_id) = commit.source_canvas_id {
                let Some(frame) = self.raster.surface_shown_by_canvas(commit.client, source_canvas_id) else {
                    return;
                };
                let pool = &mut placeholder.presented_surfaces;
                let Some(surface) = self.raster.copy_into_surface_of_pool(pool, &frame) else {
                    return;
                };
                surfaces.show(placeholder.owner, placeholder.canvas_id, &surface);
            } else {
                surfaces.remove(placeholder.owner, placeholder.canvas_id);
            }
            let owner_knows_of_it =
                placeholder.size == commit.size && placeholder.is_origin_clean == commit.is_origin_clean;
            placeholder.size = commit.size;
            placeholder.is_origin_clean = commit.is_origin_clean;
            (placeholder.owner, placeholder.canvas_id, owner_knows_of_it)
        };

        // The contexts that drew the placeholder last show its new pixels next.
        self.note_canvas_changes(owner, &[canvas_id], now);
        let context_ids: Vec<CompositorContextId> = self
            .contexts_of_client(owner)
            .map(|(context_id, _)| context_id)
            .filter(|&context_id| {
                self.presenting_of(context_id)
                    .is_some_and(|presenting| presenting.borrow().draws_canvas(canvas_id.0))
            })
            .collect();
        for context_id in context_ids {
            self.present_changed_live_content(context_id, now);
        }
        self.canvas_captures
            .borrow_mut()
            .placeholder_was_committed(owner, canvas_id, now);
        self.capture_due_canvas_frames(now);
        self.finish_entry(now);

        if !owner_knows_of_it {
            let message = PlaceholderCanvasCommitted {
                token,
                size: commit.size,
                origin_clean: commit.is_origin_clean,
            };
            self.host.post_to_web_content(owner, message);
        }
    }

    /// Answers the size of what was read, and whether the frame of the placeholder is origin-clean.
    pub fn read_placeholder_canvas_pixels(
        &self,
        client: WebContentClientId,
        canvas_id: CanvasId,
        rect: IntRect,
        pixels: Option<&SharedMemory>,
    ) -> (Option<IntSize>, bool) {
        let placeholders = self.placeholder_canvases.borrow();
        let Some(placeholder) = placeholders.of_client(client, canvas_id) else {
            return (None, true);
        };
        let size = pixels.and_then(|pixels| self.read_back_placeholder_canvas(client, canvas_id, rect, pixels));
        (size, placeholder.is_origin_clean)
    }

    fn read_back_placeholder_canvas(
        &self,
        client: WebContentClientId,
        canvas_id: CanvasId,
        rect: IntRect,
        pixels: &dyn MappedMemory,
    ) -> Option<IntSize> {
        self.raster.read_back_surface(
            &self
                .raster
                .canvas_surfaces()
                .surface_of_webgl_or_placeholder_canvas(client, canvas_id)?,
            rect,
            Gfx_AlphaType::Premultiplied,
            Web_Bindings_PredefinedColorSpace::Srgb,
            pixels,
        )
    }

    /// The size of the frame that a capture of the placeholder reads, if the client may read it.
    pub(super) fn placeholder_canvas_size_for_capture(
        &self,
        client: WebContentClientId,
        canvas_id: CanvasId,
    ) -> Option<IntSize> {
        let placeholders = self.placeholder_canvases.borrow();
        let placeholder = placeholders.of_client(client, canvas_id)?;
        // NB: The owner hears that a frame committed from another process tainted the placeholder only after the commit.
        if !placeholder.is_origin_clean {
            return None;
        }
        let surface = self
            .raster
            .canvas_surfaces()
            .surface_of_webgl_or_placeholder_canvas(client, canvas_id);
        Some(surface.map_or(placeholder.size, |surface| surface.size()))
    }

    pub(super) fn read_back_placeholder_canvas_for_capture(
        &self,
        client: WebContentClientId,
        canvas_id: CanvasId,
        size: IntSize,
        pixels: &dyn MappedMemory,
    ) -> Option<IntSize> {
        if self
            .raster
            .canvas_surfaces()
            .surface_of_webgl_or_placeholder_canvas(client, canvas_id)
            .is_some()
        {
            let rect = IntRect::new(0, 0, size.width, size.height);
            return self.read_back_placeholder_canvas(client, canvas_id, rect, pixels);
        }
        // A placeholder shows transparent black until a frame is committed to it.
        pixels.fill_with_zeros();
        Some(size)
    }
}
