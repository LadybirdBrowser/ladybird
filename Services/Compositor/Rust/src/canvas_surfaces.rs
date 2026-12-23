/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The surfaces that the WebGL and the placeholder canvases of WebContent processes show, and what the canvases of every
//! kind share: where their IDs and the generations of their content come from.

use crate::host::WebContentClientId;
use crate::surfaces::painting_surface::PaintingSurface;
use crate::surfaces::presentable_surface::PresentableSurface;
use libcompositing_rust::display_list::commands::CanvasId;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

/// A surface that holds the content of a canvas.
pub struct CanvasSurface {
    painting_surface: Rc<PaintingSurface>,
    /// Empty where the window server cannot show the surface as it is.
    presentable_surface: Weak<PresentableSurface>,
}

impl From<&Rc<PaintingSurface>> for CanvasSurface {
    fn from(surface: &Rc<PaintingSurface>) -> Self {
        Self {
            painting_surface: surface.clone(),
            presentable_surface: Weak::new(),
        }
    }
}

impl From<&Rc<PresentableSurface>> for CanvasSurface {
    fn from(surface: &Rc<PresentableSurface>) -> Self {
        Self {
            painting_surface: surface.painting_surface().clone(),
            presentable_surface: Rc::downgrade(surface),
        }
    }
}

struct ShownContent {
    surface: CanvasSurface,
    generation: u64,
}

/// NB: A canvas ID that a display list or a command stream names only finds a surface together with the client that
///     sent it, so a WebContent cannot draw (and then read back) the canvases of another.
type OwnedCanvasId = (WebContentClientId, CanvasId);

#[derive(Default)]
pub struct CanvasSurfaces {
    shown: RefCell<HashMap<OwnedCanvasId, ShownContent>>,
    last_reserved_id: Cell<u64>,
    last_content_generation: Cell<u64>,
}

impl CanvasSurfaces {
    /// Reserves canvas IDs that name nothing else, as many as asked for, and answers the first of them.
    pub fn reserve_ids(&self, count: u64) -> u64 {
        let last_id = self.last_reserved_id.get();
        self.last_reserved_id.set(last_id + count);
        last_id + 1
    }

    /// A generation that no content of a canvas has had.
    pub fn next_content_generation(&self) -> u64 {
        let generation = self.last_content_generation.get() + 1;
        self.last_content_generation.set(generation);
        generation
    }

    /// The canvas shows the new content of the surface.
    pub fn show(&self, client: WebContentClientId, canvas_id: CanvasId, surface: impl Into<CanvasSurface>) {
        let content = ShownContent {
            surface: surface.into(),
            generation: self.next_content_generation(),
        };
        self.shown.borrow_mut().insert((client, canvas_id), content);
    }

    pub fn remove(&self, client: WebContentClientId, canvas_id: CanvasId) {
        self.shown.borrow_mut().remove(&(client, canvas_id));
    }

    pub fn forget_client(&self, client: WebContentClientId) {
        self.shown.borrow_mut().retain(|&(owner, _), _| owner != client);
    }

    /// The surface that the canvas shows now. None for a 2D canvas, which `RasterHost::surface_shown_by_canvas` finds.
    pub fn surface_of_webgl_or_placeholder_canvas(
        &self,
        client: WebContentClientId,
        canvas_id: CanvasId,
    ) -> Option<Rc<PaintingSurface>> {
        let shown = self.shown.borrow();
        Some(shown.get(&(client, canvas_id))?.surface.painting_surface.clone())
    }

    /// The surface that the canvas shows now, if the window server can show it.
    pub fn presentable_surface(
        &self,
        client: WebContentClientId,
        canvas_id: CanvasId,
    ) -> Option<Rc<PresentableSurface>> {
        let shown = self.shown.borrow();
        shown.get(&(client, canvas_id))?.surface.presentable_surface.upgrade()
    }

    /// The canvas shows the same content for as long as this answers the same.
    pub fn generation_of_shown_content(&self, client: WebContentClientId, canvas_id: CanvasId) -> Option<u64> {
        Some(self.shown.borrow().get(&(client, canvas_id))?.generation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surfaces::painting_surface::testing::surface_for_testing;
    use libgfx_rust::IntSize;

    const OWNER: WebContentClientId = WebContentClientId(1);
    const OTHER: WebContentClientId = WebContentClientId(2);

    fn surface() -> Rc<PaintingSurface> {
        surface_for_testing(IntSize { width: 1, height: 1 }, 0)
    }

    #[test]
    fn a_canvas_is_found_only_for_its_owner() {
        let surfaces = CanvasSurfaces::default();
        let canvas = CanvasId(surfaces.reserve_ids(1));
        let shown = surface();
        surfaces.show(OWNER, canvas, &shown);

        assert!(Rc::ptr_eq(
            &surfaces.surface_of_webgl_or_placeholder_canvas(OWNER, canvas).unwrap(),
            &shown
        ));
        assert!(surfaces.surface_of_webgl_or_placeholder_canvas(OTHER, canvas).is_none());
        assert!(surfaces.generation_of_shown_content(OTHER, canvas).is_none());

        surfaces.remove(OTHER, canvas);
        surfaces.forget_client(OTHER);
        assert!(surfaces.surface_of_webgl_or_placeholder_canvas(OWNER, canvas).is_some());
        surfaces.forget_client(OWNER);
        assert!(surfaces.surface_of_webgl_or_placeholder_canvas(OWNER, canvas).is_none());
    }

    #[test]
    fn a_canvas_shows_the_latest_content_it_was_given() {
        let surfaces = CanvasSurfaces::default();
        let canvas = CanvasId(surfaces.reserve_ids(1));
        surfaces.show(OWNER, canvas, &surface());
        let first_generation = surfaces.generation_of_shown_content(OWNER, canvas);
        assert!(surfaces.presentable_surface(OWNER, canvas).is_none());

        let presentable_surface = PresentableSurface::shown_by_no_window_server(surface());
        surfaces.show(OWNER, canvas, &presentable_surface);
        assert_ne!(surfaces.generation_of_shown_content(OWNER, canvas), first_generation);
        let shown = surfaces.presentable_surface(OWNER, canvas).unwrap();
        assert!(Rc::ptr_eq(&shown, &presentable_surface));
    }
}
