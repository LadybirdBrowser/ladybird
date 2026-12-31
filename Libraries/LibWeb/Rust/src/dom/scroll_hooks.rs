/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The scrolls of navigables, which the Rust bindings perform, for the algorithms in this crate.

use super::box_description::FfiAsyncScrollNodeStableId;
use super::event_target::EventTargetCell;
use super::node::NodeCell;
use super::promise::PromiseRef;
use crate::bindings_hooks::bindings_hooks;
use crate::css::css_pixels::CssPixelPoint;
use crate::html::scroll_into_view::{ScrollIntoViewAlignment, ScrollIntoViewMode, ScrollIntoViewTarget};
use crate::stage::ScriptHook;

/// Laid out as Bindings::ScrollBehavior. https://drafts.csswg.org/cssom-view/#enumdef-scrollbehavior
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollBehavior {
    #[default]
    Auto,
    Instant,
    Smooth,
}

/// What the compositor is asked for as a scroll offset is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompositorScrollRequest {
    None,
    /// The compositor reports where it keeps the box, without moving it.
    OffsetReport,
    ProgrammaticJump,
    UserInputJump,
    /// A programmatic jump that the compositor is asked for even if the box was already where it is stored to.
    ProgrammaticJumpEvenIfUnmoved,
}

// NB: Most of these run layout, and script where there is a promise.
//     Only a ScriptHook can run script, or update style or layout.
#[expect(clippy::type_complexity, reason = "the types name the arguments")]
pub struct ScrollHooks {
    /// Scrolls the target into view as scrollIntoView() does with the behavior "auto".
    pub scroll_into_view: ScriptHook<
        fn(
            target: ScrollIntoViewTarget<'_>,
            block: ScrollIntoViewAlignment,
            inline: ScrollIntoViewAlignment,
            ScrollIntoViewMode,
        ),
    >,
    /// Scrolls the caret at the offset in the text node into view, as near as it takes, if it has a client rect.
    pub scroll_caret_into_view: ScriptHook<fn(text: &NodeCell, offset: u32)>,
    /// Stores the scroll offset of the viewport as it is. Runs no layout and no script, but can update style.
    pub store_viewport_scroll_offset:
        ScriptHook<fn(document: &NodeCell, FfiAsyncScrollNodeStableId, CssPixelPoint, CompositorScrollRequest)>,
    /// Stores the scroll offset that layout clamped the box of the scroll node to, and has the compositor report its own.
    /// Runs no layout and no script.
    pub report_clamped_scroll_offset: fn(document: &NodeCell, FfiAsyncScrollNodeStableId, CssPixelPoint),
    /// Scrolls the box of the scroll node to the offset, clamped to its scroll range, if it has scrollable overflow and
    /// is not there yet.
    pub jump_to_scroll_offset: ScriptHook<fn(document: &NodeCell, FfiAsyncScrollNodeStableId, CssPixelPoint)>,
    /// Re-snaps the scroll containers of the document, the active document of its navigable, that wait for it.
    pub re_snap_scroll_containers: ScriptHook<fn(document: &NodeCell)>,
    /// Has the user's scroll gestures that ended while the layout of the document was out of date snap, now that it is
    /// up to date.
    pub snap_user_scroll_gestures_that_awaited_layout: ScriptHook<fn(document: &NodeCell)>,
    /// Whether the box of the scroll node can leave the offset this thread has for it without another scroll being asked
    /// for. Runs no layout and no script.
    pub box_may_leave_its_offset: fn(document: &NodeCell, FfiAsyncScrollNodeStableId) -> bool,
    /// Performs a scroll of the element to the position where its document has a navigable, as for the displacement of
    /// a scrollBy() call if there is one, and resolves the promise with the promise that returns, or else with
    /// undefined.
    pub perform_a_scroll: ScriptHook<
        fn(
            element: &NodeCell,
            position: CssPixelPoint,
            ScrollBehavior,
            relative_displacement: Option<CssPixelPoint>,
            Option<PromiseRef>,
        ),
    >,
    /// Invokes scroll() on the window with x, y and the behavior as options, as for the displacement of a scrollBy()
    /// call if there is one, and resolves the promise with the promise that returns.
    pub scroll_window: ScriptHook<
        fn(
            window: &EventTargetCell,
            x: f64,
            y: f64,
            ScrollBehavior,
            relative_displacement: Option<CssPixelPoint>,
            Option<PromiseRef>,
        ),
    >,
}

pub(crate) fn hooks() -> &'static ScrollHooks {
    &bindings_hooks().scrolling
}
