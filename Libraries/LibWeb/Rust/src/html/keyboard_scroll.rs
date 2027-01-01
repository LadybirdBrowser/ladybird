/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the compositor scrolls for a typed key, ahead of this process.
//!
//! Each frame of a top-level traversable carries it. Whatever can change it in between tells the compositor to leave the
//! keys alone until the next frame.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};

use libgc_api::WeakImpl;

use crate::dom::box_description::FfiAsyncScrollNodeStableId;
use crate::dom::cssom_view::{page_scales, scroll_node_of_keys, viewport_page_scroll_distance};
use crate::dom::dispatch::event_path_of_type;
use crate::dom::document::is_fully_active;
use crate::dom::entry_node::{EntryNode, LentNode};
use crate::dom::event_listeners::has_blocking_keyboard_listener;
use crate::dom::event_target::EventTargetRef;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::DOCUMENT_OPEN_HAS_HAD_KEYBOARD_SCROLL_STATE;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::is_shadow_including_inclusive_descendant_of;
use crate::dom::weak_node::WeakNode;
use crate::html::body::body_element;
use crate::html::focus::focused_area;
use crate::html::key_input::{active_input_events_target, focused_area_activates_on_space};
use crate::html::navigable::{LocalNavigableRef, RawLocalNavigableRef};
use crate::html::navigable_container::node_navigable;
use crate::stage::MainThread;

// FIXME: Implement scroll by line and by page instead of approximating the behavior of other browsers.
const ARROW_KEY_SCROLL_DISTANCE: f64 = 100.0;

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    fn web_html_invalidate_keyboard_scroll_state_of_compositor(navigable: RawLocalNavigableRef, generation: u64);
}

/// The keyboard scroll state that the last frame of a top-level traversable took, and what it depends on.
struct KeyboardScroll {
    generation: u64,
    is_current: bool,
    has_scroll_node: bool,
    focus_is_editable: bool,
    /// The targets on the path of a key event, which the page can add listeners to.
    event_path: Vec<WeakImpl>,
    scroll_target: Option<WeakNode>,
}

/// A generation that is newer than all before it.
///
/// NB: A navigable can take over the compositor context of the one that showed its page before, and the compositor
///     ignores a state that is older than the one it has. So all navigables count together.
fn next_generation() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    LAST.fetch_add(1, Ordering::Relaxed) + 1
}

impl KeyboardScroll {
    fn new() -> Self {
        Self {
            generation: next_generation(),
            is_current: false,
            has_scroll_node: false,
            focus_is_editable: false,
            event_path: Vec::new(),
            scroll_target: None,
        }
    }

    fn event_path_contains(&self, target: EventTargetRef) -> bool {
        self.event_path.iter().any(|dependency| is_target(dependency, target))
    }
}

fn is_target(weak: &WeakImpl, target: EventTargetRef) -> bool {
    weak.cell()
        .is_some_and(|cell| cell == NonNull::from(target.cell()).cast())
}

/// The KeyboardScroll of a navigable, or null where no frame took one.
#[repr(transparent)]
pub struct KeyboardScrollField(Cell<Option<Box<KeyboardScroll>>>);

const _: () = assert!(size_of::<KeyboardScrollField>() == size_of::<*const c_void>());

impl KeyboardScrollField {
    /// `access` must not use the field.
    fn with<R>(&self, access: impl FnOnce(&mut KeyboardScroll) -> R) -> Option<R> {
        let mut state = self.0.take()?;
        let result = access(&mut state);
        self.0.set(Some(state));
        Some(result)
    }

    pub(super) fn clear(&self) {
        self.0.set(None);
    }
}

impl LocalNavigableRef {
    /// Invalidates the state that the compositor has, if it has one and `is_affected` says so.
    fn invalidate_keyboard_scroll_state_if(self, is_affected: impl FnOnce(&KeyboardScroll) -> bool) {
        let invalidated = self.keyboard_scroll().with(|state| {
            if !state.is_current || !is_affected(state) {
                return None;
            }
            state.is_current = false;
            state.generation = next_generation();
            Some((state.has_scroll_node, state.generation))
        });
        let Some((had_scroll_node, generation)) = invalidated.flatten() else {
            return;
        };
        // No synchronous barrier is needed if the last publication already disabled keyboard scrolling.
        if had_scroll_node {
            // SAFETY: The navigable is live.
            unsafe { web_html_invalidate_keyboard_scroll_state_of_compositor(self, generation) };
        }
        self.set_needs_repaint();
    }
}

/// Invalidates the state made from `document`, if `is_affected` says so.
fn invalidate_if(document: NodeRef, is_affected: impl FnOnce(&KeyboardScroll) -> bool) {
    // OPTIMIZATION: Most documents that no top-level traversable shows never had such a state, like those of iframes.
    if document
        .document_core()
        .has_open_flag(DOCUMENT_OPEN_HAS_HAD_KEYBOARD_SCROLL_STATE)
        && let Some(navigable) = node_navigable(document)
    {
        navigable.invalidate_keyboard_scroll_state_if(is_affected);
    }
}

pub(crate) fn invalidate_keyboard_scroll_state(document: NodeRef) {
    invalidate_if(document, |_| true);
}

/// The listeners of `target`, which belongs to `document`, for keys changed.
pub(crate) fn keyboard_listeners_changed(document: NodeRef, target: EventTargetRef) {
    invalidate_if(document, |state| state.event_path_contains(target));
}

/// The subtree of `node` changes, which can change what the compositor scrolls for a typed key.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn dom_tree_changed(node: NodeRef) {
    let document = node.document();
    invalidate_if(document, |state| {
        if state.event_path_contains(node.into()) {
            return true;
        }
        let scroll_target = state.scroll_target.as_ref().and_then(WeakNode::get);
        if scroll_target.is_some_and(|target| is_shadow_including_inclusive_descendant_of(target, node)) {
            return true;
        }
        // With no focused area, inserting/replacing the body can change the event target even though the new body
        // was not in the previous snapshot's path.
        focused_area(document).is_none()
            && state
                .event_path
                .first()
                .is_some_and(|first| !is_target(first, target_of_keys(document).into()))
    });
}

pub(crate) fn editability_changed(main_thread: &MainThread<'_>, document: NodeRef) {
    invalidate_if(document, |state| {
        state.focus_is_editable != focus_is_editable(main_thread, document)
    });
}

fn focus_is_editable(main_thread: &MainThread<'_>, document: NodeRef) -> bool {
    active_input_events_target(main_thread, document, None).is_some()
}

/// The node that the events of a typed key are fired at.
fn target_of_keys(document: NodeRef) -> NodeRef {
    focused_area(document)
        .or_else(|| body_element(document))
        .unwrap_or_else(|| document.root())
}

/// A Compositing::KeyboardScrollState.
#[repr(C)]
pub struct FfiKeyboardScrollState {
    pub generation: u64,
    pub has_target: bool,
    pub target: FfiAsyncScrollNodeStableId,
    pub page_scroll_distance: f32,
    pub arrow_scroll_distance: f32,
}

/// Writes what the compositor scrolls for keys to `out`, for a frame of the active document `document` of a top-level
/// traversable. `scroll_target` is the node whose box the keys scroll from, if any, and `ignores_input` whether the
/// page ignores the keys.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_take_keyboard_scroll_state(
    document: EntryNode<'_>,
    scroll_target: Option<&LentNode>,
    ignores_input: bool,
    out: &mut FfiKeyboardScrollState,
) {
    let (mut main_thread, document) = document.enter();
    let scroll_target = scroll_target.map(|target| target.hold(&main_thread));
    let Some(navigable) = node_navigable(document) else {
        return;
    };
    document
        .document_core()
        .set_open_flag(DOCUMENT_OPEN_HAS_HAD_KEYBOARD_SCROLL_STATE, true);

    // Remember the entire composed path even when scrolling is blocked: removing a listener on it can make the
    // next snapshot eligible. These weak dependencies let mutations elsewhere avoid invalidating keyboard routing.
    let mut event_path = Vec::new();
    let mut has_blocking_keyboard_listeners = false;
    let keydown = ak::fly_string_raw!("keydown");
    event_path_of_type(&mut main_thread, keydown, target_of_keys(document).into(), |target| {
        // SAFETY: The target is live.
        event_path.push(unsafe { WeakImpl::for_cell(NonNull::from(target.cell()).cast()) });
        // NB: A passive listener can't cancel the key's default action, so the compositor scrolls ahead of it. One that
        //     moves focus or adds a blocking listener only changes what the next key does.
        has_blocking_keyboard_listeners |= has_blocking_keyboard_listener(&target);
    });

    let focus_is_editable = focus_is_editable(&main_thread, document);
    let focused_area = focused_area(document);
    let scrolls_ahead = is_fully_active(document)
        && navigable.is_focused_navigable_of_page_with_system_focus()
        && document.core().cpp_flags().is_rendered()
        && !focus_is_editable
        && !ignores_input
        && !has_blocking_keyboard_listeners
        && !focused_area_activates_on_space(focused_area)
        && !focused_area.is_some_and(|area| {
            area.class_id().is_a(NodeClassId::NavigableContainer) || area.class_id().is_a(NodeClassId::HTMLMediaElement)
        });
    let scroll_node = scrolls_ahead
        .then(|| scroll_node_of_keys(&main_thread, document, scroll_target))
        .flatten();

    let mut state = navigable
        .keyboard_scroll()
        .0
        .take()
        .unwrap_or_else(|| Box::new(KeyboardScroll::new()));
    state.is_current = true;
    state.has_scroll_node = scroll_node.is_some();
    state.focus_is_editable = focus_is_editable;
    state.event_path = event_path;
    state.scroll_target = scroll_target.map(WeakNode::new);
    out.generation = state.generation;
    navigable.keyboard_scroll().0.set(Some(state));

    if let Some(scroll_node) = scroll_node {
        let scale = page_scales(document).device_pixels_per_css_pixel;
        out.has_target = true;
        out.target = scroll_node;
        out.page_scroll_distance = (viewport_page_scroll_distance(&main_thread, document) * scale) as f32;
        out.arrow_scroll_distance = (ARROW_KEY_SCROLL_DISTANCE * scale) as f32;
    }
}

/// Invalidates the keyboard scroll state of the navigable, whose active document or focus changes.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_invalidate_keyboard_scroll_state(navigable: RawLocalNavigableRef) {
    navigable.invalidate_keyboard_scroll_state_if(|_| true);
}

/// The generation of the keyboard scroll state of the navigable, which changes each time it is invalidated.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_keyboard_scroll_state_generation(navigable: RawLocalNavigableRef) -> u64 {
    navigable
        .keyboard_scroll()
        .with(|state| state.generation)
        .unwrap_or_default()
}
