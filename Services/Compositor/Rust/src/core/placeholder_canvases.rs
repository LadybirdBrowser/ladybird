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
use crate::surfaces::painting_surface::PaintingSurface;
use crate::surfaces::presentable_surface::PresentableSurfacePool;
use crate::webgl::host::MappedMemory;
use ak::time::MonotonicTime;
use libcompositing_rust::display_list::commands::CanvasId;
use libcompositing_rust::ipc_types::compositor_web_content_client::messages::PlaceholderCanvasCommitted;
use libcompositing_rust::ipc_types::{Gfx_AlphaType, Web_Bindings_PredefinedColorSpace};
use libcompositing_rust::scrolling::CompositorContextId;
use libgfx_rust::{IntRect, IntSize};
use std::collections::HashMap;
use std::rc::Rc;

struct PlaceholderCanvas {
    owner: WebContentClientId,
    /// Who commits a frame proves with the secret that the owner handed it the canvas.
    secret: u64,
    presented_surfaces: PresentableSurfacePool,
    size: IntSize,
    is_origin_clean: bool,
}

#[derive(Default)]
pub struct PlaceholderCanvases(HashMap<CanvasId, PlaceholderCanvas>);

impl PlaceholderCanvases {
    fn of_client(&self, client: WebContentClientId, canvas_id: CanvasId) -> Option<&PlaceholderCanvas> {
        self.0.get(&canvas_id).filter(|placeholder| placeholder.owner == client)
    }
}

impl CompositorCore {
    /// Answers the placeholder and its secret.
    pub fn allocate_placeholder_canvas(&self, owner: WebContentClientId, size: IntSize) -> (CanvasId, u64) {
        let canvas_id = CanvasId(self.raster.canvas_surfaces().reserve_ids(1));
        let mut secret = [0; size_of::<u64>()];
        getrandom::fill(&mut secret).expect("the platform CSPRNG fills buffers");
        let secret = u64::from_ne_bytes(secret);
        let placeholder = PlaceholderCanvas {
            owner,
            secret,
            presented_surfaces: PresentableSurfacePool::default(),
            size,
            is_origin_clean: true,
        };
        self.placeholder_canvases.borrow_mut().0.insert(canvas_id, placeholder);
        (canvas_id, secret)
    }

    pub fn release_placeholder_canvas(&self, client: WebContentClientId, canvas_id: CanvasId) {
        let mut placeholders = self.placeholder_canvases.borrow_mut();
        if placeholders.of_client(client, canvas_id).is_none() {
            return;
        }
        placeholders.0.remove(&canvas_id);
        self.raster.canvas_surfaces().remove(client, canvas_id);
        self.canvas_was_destroyed(client, canvas_id);
    }

    pub fn forget_placeholder_canvases_of_client(&self, client: WebContentClientId) {
        self.placeholder_canvases
            .borrow_mut()
            .0
            .retain(|_, placeholder| placeholder.owner != client);
    }

    /// Has the placeholder show a copy of the frame, or nothing where the OffscreenCanvas has no pixels.
    pub fn commit_placeholder_canvas(
        &self,
        canvas_id: CanvasId,
        secret: u64,
        frame: Option<&Rc<PaintingSurface>>,
        size: IntSize,
        is_origin_clean: bool,
        now: MonotonicTime,
    ) {
        let _entered = self.enter();

        let (owner, owner_knows_of_it) = {
            let mut placeholders = self.placeholder_canvases.borrow_mut();
            let Some(placeholder) = placeholders
                .0
                .get_mut(&canvas_id)
                .filter(|placeholder| placeholder.secret == secret)
            else {
                return;
            };
            let surfaces = self.raster.canvas_surfaces();
            if let Some(frame) = frame {
                let pool = &mut placeholder.presented_surfaces;
                let Some(surface) = self.raster.copy_into_surface_of_pool(pool, frame) else {
                    return;
                };
                surfaces.show(placeholder.owner, canvas_id, &surface);
            } else {
                surfaces.remove(placeholder.owner, canvas_id);
            }
            let owner_knows_of_it = placeholder.size == size && placeholder.is_origin_clean == is_origin_clean;
            placeholder.size = size;
            placeholder.is_origin_clean = is_origin_clean;
            (placeholder.owner, owner_knows_of_it)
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
                canvas_id,
                size,
                origin_clean: is_origin_clean,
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
