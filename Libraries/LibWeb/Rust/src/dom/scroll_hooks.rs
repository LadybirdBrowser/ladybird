/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The scrolls of navigables, which the Rust bindings perform, for the algorithms in this crate. The bindings depend on
//! this crate, and so register them.

use std::sync::OnceLock;

use super::event_target::EventTargetCell;
use super::node::NodeCell;
use super::promise::PromiseRef;
use crate::css::css_pixels::CssPixelPoint;
use crate::html::scroll_into_view::{ScrollIntoViewAlignment, ScrollIntoViewMode, ScrollIntoViewTarget};

/// Laid out as Bindings::ScrollBehavior. https://drafts.csswg.org/cssom-view/#enumdef-scrollbehavior
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollBehavior {
    #[default]
    Auto,
    Instant,
    Smooth,
}

// NB: Each of these can run layout, and script where there is a promise.
pub struct ScrollHooks {
    /// Scrolls the target into view as scrollIntoView() does with the behavior "auto".
    pub scroll_into_view: fn(
        target: ScrollIntoViewTarget<'_>,
        block: ScrollIntoViewAlignment,
        inline: ScrollIntoViewAlignment,
        ScrollIntoViewMode,
    ),
    /// Performs a scroll of the element to the position where its document has a navigable, as for the displacement of
    /// a scrollBy() call if there is one, and resolves the promise with the promise that returns, or else with
    /// undefined.
    pub perform_a_scroll: fn(
        element: &NodeCell,
        position: CssPixelPoint,
        ScrollBehavior,
        relative_displacement: Option<CssPixelPoint>,
        Option<PromiseRef>,
    ),
    /// Invokes scroll() on the window with x and y as arguments, as for the displacement of a scrollBy() call if there
    /// is one, and resolves the promise with the promise that returns.
    pub scroll_window:
        fn(window: &EventTargetCell, x: f64, y: f64, relative_displacement: Option<CssPixelPoint>, Option<PromiseRef>),
}

static HOOKS: OnceLock<ScrollHooks> = OnceLock::new();

pub(crate) fn hooks() -> &'static ScrollHooks {
    HOOKS
        .get()
        .expect("the bindings register the scroll hooks before anything scrolls")
}

/// Registers how the bindings scroll, which each agent does as it starts. All of them register the same hooks, of which
/// the first stay.
pub fn register_scroll_hooks(hooks: ScrollHooks) {
    HOOKS.get_or_init(|| hooks);
}
