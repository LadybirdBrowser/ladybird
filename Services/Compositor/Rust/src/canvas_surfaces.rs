/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The surfaces of the canvases of WebContent processes: the one that a canvas shows, and the one that the context of a
//! 2D canvas draws into.

use crate::host::WebContentClientId;
use crate::raster_host::CanvasContent;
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
    drawn_into: RefCell<HashMap<OwnedCanvasId, Rc<PaintingSurface>>>,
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

    /// The canvas shows the new content of the surface.
    pub fn show(&self, client: WebContentClientId, canvas_id: CanvasId, surface: impl Into<CanvasSurface>) {
        let generation = self.last_content_generation.get() + 1;
        self.last_content_generation.set(generation);
        let content = ShownContent {
            surface: surface.into(),
            generation,
        };
        self.shown.borrow_mut().insert((client, canvas_id), content);
    }

    /// The canvas shows the same content from another surface, so what was drawn of it stays current.
    pub fn move_content(&self, client: WebContentClientId, canvas_id: CanvasId, surface: impl Into<CanvasSurface>) {
        let mut shown = self.shown.borrow_mut();
        let content = shown.get_mut(&(client, canvas_id));
        content.expect("the canvas shows content").surface = surface.into();
    }

    pub fn set_drawn_into(&self, client: WebContentClientId, canvas_id: CanvasId, surface: Rc<PaintingSurface>) {
        self.drawn_into.borrow_mut().insert((client, canvas_id), surface);
    }

    pub fn remove(&self, client: WebContentClientId, canvas_id: CanvasId) {
        self.shown.borrow_mut().remove(&(client, canvas_id));
        self.drawn_into.borrow_mut().remove(&(client, canvas_id));
    }

    pub fn forget_client(&self, client: WebContentClientId) {
        self.shown.borrow_mut().retain(|&(owner, _), _| owner != client);
        self.drawn_into.borrow_mut().retain(|&(owner, _), _| owner != client);
    }

    /// The surface that the canvas shows now, if it shows one.
    pub fn shown(&self, client: WebContentClientId, canvas_id: CanvasId) -> Option<Rc<PaintingSurface>> {
        let shown = self.shown.borrow();
        Some(shown.get(&(client, canvas_id))?.surface.painting_surface.clone())
    }

    /// The surface that the context of the canvas draws into, if it is a 2D context.
    pub fn drawn_into(&self, client: WebContentClientId, canvas_id: CanvasId) -> Option<Rc<PaintingSurface>> {
        self.drawn_into.borrow().get(&(client, canvas_id)).cloned()
    }

    pub fn content(&self, client: WebContentClientId, canvas_id: CanvasId) -> Option<CanvasContent> {
        let shown = self.shown.borrow();
        let content = shown.get(&(client, canvas_id))?;
        Some(CanvasContent {
            content_generation: content.generation,
            presentable_surface: content.surface.presentable_surface.upgrade(),
        })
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
        let drawn_into = surface();
        surfaces.show(OWNER, canvas, &shown);
        surfaces.set_drawn_into(OWNER, canvas, drawn_into.clone());

        assert!(Rc::ptr_eq(&surfaces.shown(OWNER, canvas).unwrap(), &shown));
        assert!(Rc::ptr_eq(&surfaces.drawn_into(OWNER, canvas).unwrap(), &drawn_into));
        assert!(surfaces.shown(OTHER, canvas).is_none());
        assert!(surfaces.drawn_into(OTHER, canvas).is_none());
        assert!(surfaces.content(OTHER, canvas).is_none());

        surfaces.remove(OTHER, canvas);
        surfaces.forget_client(OTHER);
        assert!(surfaces.shown(OWNER, canvas).is_some());
        surfaces.forget_client(OWNER);
        assert!(surfaces.shown(OWNER, canvas).is_none());
        assert!(surfaces.drawn_into(OWNER, canvas).is_none());
    }

    #[test]
    fn content_stays_current_when_it_moves_to_another_surface() {
        let surfaces = CanvasSurfaces::default();
        let canvas = CanvasId(surfaces.reserve_ids(1));
        let generation = || surfaces.content(OWNER, canvas).unwrap().content_generation;
        surfaces.show(OWNER, canvas, &surface());
        let shown_first = generation();

        let presentable_surface = PresentableSurface::shown_by_no_window_server(surface());
        surfaces.move_content(OWNER, canvas, &presentable_surface);
        assert_eq!(generation(), shown_first);
        let content = surfaces.content(OWNER, canvas).unwrap();
        assert!(Rc::ptr_eq(&content.presentable_surface.unwrap(), &presentable_surface));

        surfaces.show(OWNER, canvas, &surface());
        assert_ne!(generation(), shown_first);
        assert!(surfaces.content(OWNER, canvas).unwrap().presentable_surface.is_none());
    }
}
