/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The snapshots the compositor keeps for WebContent, and the drag images that show them over the outermost contexts.

use super::*;
use crate::overlays::DragImage;
use libcompositing_rust::ipc_types::{Gfx_AlphaType, Web_Bindings_PredefinedColorSpace};
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libgfx_rust::{Color, FloatRect, FloatSize, IntPoint, IntRect};

// A client keeps the snapshots of the drags of its pages, which are few.
const MAXIMUM_SNAPSHOTS_PER_CLIENT: usize = 16;

impl CompositorCore {
    pub(crate) fn may_keep_snapshot(&self, client: WebContentClientId, token: u64) -> bool {
        self.snapshots
            .borrow()
            .get(&client)
            .is_none_or(|snapshots| !snapshots.contains_key(&token) && snapshots.len() < MAXIMUM_SNAPSHOTS_PER_CLIENT)
    }

    pub(crate) fn keep_snapshot(&self, client: WebContentClientId, token: u64, snapshot: Rc<PaintingSurface>) {
        self.snapshots
            .borrow_mut()
            .entry(client)
            .or_default()
            .insert(token, snapshot);
    }

    /// Hides the drag image that shows the snapshot, too.
    pub(crate) fn release_snapshot(&self, client: WebContentClientId, token: u64) {
        let snapshot = self
            .snapshots
            .borrow_mut()
            .get_mut(&client)
            .and_then(|snapshots| snapshots.remove(&token));
        if let Some(snapshot) = snapshot {
            self.hide_drag_images(|_, image| Rc::ptr_eq(&image.snapshot, &snapshot));
        }
    }

    pub(crate) fn forget_snapshots_of_client(&self, client: WebContentClientId) {
        let _entered = self.enter();

        self.snapshots.borrow_mut().remove(&client);
        self.hide_drag_images(|_, image| image.client == client);
    }

    /// Shows the snapshot over the outermost context that the context is nested in, with its hot spot at the position,
    /// which is in device pixels of the context. Where the outermost context saw the pointer dragged to, as of the input
    /// event with the ID or after it, takes the place of the position. A position that cannot be placed in the outermost
    /// context leaves the image where it was.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn show_drag_image(
        &self,
        client: WebContentClientId,
        context_id: CompositorContextId,
        snapshot_token: u64,
        size: FloatSize,
        hot_spot: FloatPoint,
        position: FloatPoint,
        input_event_id: u64,
    ) {
        let snapshot = self
            .snapshots
            .borrow()
            .get(&client)
            .and_then(|snapshots| snapshots.get(&snapshot_token).cloned());
        let Some(snapshot) = snapshot else {
            return;
        };
        let Some((outermost_context_id, pointer)) = self.outermost_context_and_position(context_id, position) else {
            return;
        };
        let outermost_context = self
            .context_if_present(outermost_context_id)
            .expect("the outermost context exists");
        let shows_snapshot = |image: &DragImage| Rc::ptr_eq(&image.snapshot, &snapshot);
        let pointer_seen_by_compositor = outermost_context
            .borrow()
            .position_of_pointer_drag_as_of(input_event_id);
        let pointer = pointer_seen_by_compositor.or(pointer).or_else(|| {
            outermost_context
                .borrow()
                .drag_image()
                .filter(|image| shows_snapshot(image))
                .and_then(|image| image.pointer)
        });
        // A context that moved into another outermost context shows its drag image over that one only.
        self.hide_drag_images(|id, image| id != outermost_context_id && shows_snapshot(image));
        let drag_image = DragImage {
            client,
            snapshot,
            size,
            hot_spot,
            pointer,
            input_event_id,
        };
        if outermost_context.borrow_mut().set_drag_image(Some(drag_image)) {
            self.request_present_at_presented_viewport_rect(outermost_context_id);
        }
    }

    /// A drag image over the context moves with the pointer that the context sees dragged.
    pub(super) fn move_drag_image_with_pointer(
        &self,
        context_id: CompositorContextId,
        context: &RefCell<ContextState>,
        pointer: FloatPoint,
    ) {
        let drag_image = context.borrow().drag_image().cloned();
        // The image of a drag that WebContent has yet to end stays where that drag was released.
        let Some(drag_image) =
            drag_image.filter(|image| context.borrow().is_of_latest_pointer_drag(image.input_event_id))
        else {
            return;
        };
        let drag_image = DragImage {
            pointer: Some(pointer),
            ..drag_image
        };
        if context.borrow_mut().set_drag_image(Some(drag_image)) {
            self.request_present_at_presented_viewport_rect(context_id);
        }
    }

    fn hide_drag_images(&self, hides: impl Fn(CompositorContextId, &DragImage) -> bool) {
        for (&context_id, context) in &self.contexts {
            let shows_image_to_hide = context
                .borrow()
                .drag_image()
                .is_some_and(|image| hides(context_id, image));
            if shows_image_to_hide && context.borrow_mut().set_drag_image(None) {
                self.request_present_at_presented_viewport_rect(context_id);
            }
        }
    }

    /// The outermost context that the context is nested in, or the context itself, and where the position in device
    /// pixels of the context lies in it, if that can be found.
    fn outermost_context_and_position(
        &self,
        mut context_id: CompositorContextId,
        position: FloatPoint,
    ) -> Option<(CompositorContextId, Option<FloatPoint>)> {
        let mut position = Some(position);
        // A walk up the parents that outlasts the number of contexts went around a loop.
        for _ in 0..=self.contexts.len() {
            let context = self.context_if_present(context_id)?;
            let Some(parent_context_id) = context.borrow().parent_context_id() else {
                return Some((context_id, position));
            };
            let parent_context = self.context_if_present(parent_context_id)?;
            let viewport_size = context.borrow().viewport_size();
            position = position.and_then(|position| {
                parent_context
                    .borrow_mut()
                    .position_of_nested_context_position(context_id, position, viewport_size)
            });
            context_id = parent_context_id;
        }
        None
    }

    /// The rect of the drag image that the client shows over the outermost context that the context is nested in, and
    /// its snapshot.
    pub fn drag_image_for_testing(
        &self,
        client: WebContentClientId,
        context_id: CompositorContextId,
    ) -> Option<(FloatRect, Rc<PaintingSurface>)> {
        let _entered = self.enter();

        let (outermost_context_id, _) = self.outermost_context_and_position(context_id, FloatPoint::default())?;
        let outermost_context = self.context_if_present(outermost_context_id)?.borrow();
        let image = outermost_context.drag_image().filter(|image| image.client == client)?;
        Some((image.rect()?, image.snapshot.clone()))
    }

    /// None for a pixel outside the surface.
    pub fn color_of_pixel_for_testing(&self, surface: &Rc<PaintingSurface>, pixel: IntPoint) -> Option<Color> {
        let mapping = AnonymousBuffer::create(size_of::<u32>()).ok()?.map_read_write().ok()?;
        self.raster.read_back_surface(
            surface,
            IntRect::new(pixel.x, pixel.y, 1, 1),
            Gfx_AlphaType::Premultiplied,
            Web_Bindings_PredefinedColorSpace::Srgb,
            &mapping,
        )?;
        let mut bgra = [0; size_of::<u32>()];
        mapping.copy_to(0, &mut bgra).ok()?;
        Some(Color(u32::from_le_bytes(bgra)))
    }
}
