/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What this crate asks of a Window that the bindings keep, such as whether the user has activated it.

use core::ptr::NonNull;

use super::close_watcher::CloseWatcherManager;
use super::environments::EnvironmentSettingsObjectCore;
use super::window::WindowCore;
use crate::bindings_hooks::bindings_hooks;
use crate::dom::bindings::OnMainThread;
use crate::dom::dispatch::relevant_window;
use crate::dom::event_target::{EventTargetCell, EventTargetRef};
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::dom::trace::fields_without_cells;
use crate::html::media::weak_element;
use crate::stage::MainThread;
use libgc_api::WeakImpl;

/// The event targets are Windows. None of these runs script.
pub struct WindowHooks {
    /// Sets the [[Window]] internal slot value of the WindowProxy of the document's browsing context to the Window.
    pub set_active_window: fn(document: &NodeCell, &EventTargetCell),
    /// https://html.spec.whatwg.org/multipage/interaction.html#sticky-activation
    pub has_sticky_activation: fn(&EventTargetCell) -> bool,
    /// https://html.spec.whatwg.org/multipage/interaction.html#transient-activation
    pub has_transient_activation: fn(&EventTargetCell) -> bool,
    /// https://html.spec.whatwg.org/multipage/interaction.html#consume-user-activation
    pub consume_user_activation: fn(&EventTargetCell),
    /// https://html.spec.whatwg.org/multipage/interaction.html#history-action-activation
    pub has_history_action_activation: fn(&EventTargetCell) -> bool,
    /// https://html.spec.whatwg.org/multipage/interaction.html#consume-history-action-user-activation
    pub consume_history_action_user_activation: fn(&EventTargetCell),
    /// The Window owns the manager.
    /// https://html.spec.whatwg.org/multipage/interaction.html#close-watcher-manager
    pub close_watcher_manager: fn(&EventTargetCell) -> NonNull<CloseWatcherManager>,
    /// https://drafts.csswg.org/cssom-view/#dom-window-innerheight
    pub inner_height: fn(&EventTargetCell) -> i32,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#script-settings-for-window-objects:concept-settings-object-time-origin
    pub time_origin: fn(&EventTargetCell) -> f64,
    /// Runs the steps along with the next animation frame callbacks of the Window.
    pub request_animation_frame: fn(&EventTargetCell, AnimationFrameSteps),
    /// Queues a new VisibilityStateEntry whose visibility state is that of the document and whose timestamp is the
    /// given one, or the current high resolution time given the document's relevant global object.
    /// https://html.spec.whatwg.org/multipage/interaction.html#visibilitystateentry
    pub queue_visibility_state_entry: fn(document: &NodeCell, timestamp: Option<f64>),
    /// https://w3c.github.io/navigation-timing/#queue-the-navigation-timing-entry
    pub queue_navigation_timing_entry: fn(document: &NodeCell),
    /// Enables the client message queue of the ServiceWorkerContainer object whose associated service worker client is
    /// the document's relevant settings object.
    pub enable_client_message_queue: fn(document: &NodeCell),
}

type StepsForElement = Box<dyn FnOnce(&mut MainThread<'_>, NodeRef)>;

/// What the browser does for an element in an animation frame, unless the element is gone by then.
pub struct AnimationFrameSteps {
    element: WeakImpl,
    steps: StepsForElement,
}

fields_without_cells!(AnimationFrameSteps);

impl AnimationFrameSteps {
    pub fn run(self, cx: impl OnMainThread) {
        let mut main_thread = MainThread::of(cx);
        if let Some(element) = self.element.cell() {
            // SAFETY: The weak reference is to the cell of a node, which is live.
            let element = NodeRef::from_cell(unsafe { element.cast::<NodeCell>().as_ref() }, &main_thread);
            (self.steps)(&mut main_thread, element);
        }
    }
}

/// Runs `steps` with `element` in the next animation frame of its document's Window. Answers whether there is one.
pub(crate) fn request_animation_frame(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    steps: impl FnOnce(&mut MainThread<'_>, NodeRef) + 'static,
) -> bool {
    let Some(window) = relevant_window(main_thread, element.into()) else {
        return false;
    };
    let steps = AnimationFrameSteps {
        element: weak_element(element),
        steps: Box::new(steps),
    };
    (hooks(main_thread).request_animation_frame)(window.cell(), steps);
    true
}

pub(crate) fn hooks(_main_thread: &mut MainThread<'_>) -> &'static WindowHooks {
    &bindings_hooks().windows
}

/// Whether the relevant global object of `node` has sticky activation.
/// https://html.spec.whatwg.org/multipage/interaction.html#sticky-activation
pub(crate) fn has_sticky_activation(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    relevant_window(main_thread, node.into())
        .is_some_and(|window| (hooks(main_thread).has_sticky_activation)(window.cell()))
}

/// Whether the relevant global object of `node` has transient activation.
/// https://html.spec.whatwg.org/multipage/interaction.html#transient-activation
pub(crate) fn has_transient_activation(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    relevant_window(main_thread, node.into())
        .is_some_and(|window| (hooks(main_thread).has_transient_activation)(window.cell()))
}

/// Consumes user activation given the relevant global object of `node`, a Window.
/// https://html.spec.whatwg.org/multipage/interaction.html#consume-user-activation
pub(crate) fn consume_user_activation(main_thread: &mut MainThread<'_>, node: NodeRef) {
    let window = relevant_window_of(main_thread, node);
    (hooks(main_thread).consume_user_activation)(window.cell());
}

/// The innerHeight of the window of `document`, or zero where it has none.
pub(crate) fn window_inner_height(main_thread: &mut MainThread<'_>, document: NodeRef) -> i32 {
    document
        .window()
        .map_or(0, |window| (hooks(main_thread).inner_height)(window.cell()))
}

/// Whether the origin of the relevant settings object of `node`, that of a Window, is same origin with its top-level
/// origin.
pub(crate) fn is_same_origin_with_top_level_origin(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    let window = relevant_window_of(main_thread, node);
    let window = WindowCore::of_event_target(&window);
    // NB: The origin of the settings object of a Window is that of its associated Document.
    let document = window
        .associated_document()
        .expect("a Window that has nodes has an associated Document");
    // SAFETY: The window keeps its settings object alive.
    let settings = unsafe { EnvironmentSettingsObjectCore::of(window.relevant_settings_object()) };
    let top_level_origin = settings.top_level_origin();
    let top_level_origin = top_level_origin
        .as_ref()
        .expect("the settings object of a Window has a top-level origin");
    document.document_core().origin.get().is_same_origin(top_level_origin)
}

/// The time origin of the relevant settings object of `document`.
pub(crate) fn time_origin(main_thread: &mut MainThread<'_>, document: NodeRef) -> f64 {
    let window = relevant_window_of(main_thread, document);
    (hooks(main_thread).time_origin)(window.cell())
}

fn relevant_window_of(main_thread: &mut MainThread<'_>, node: NodeRef) -> EventTargetRef {
    relevant_window(main_thread, node.into()).expect("the relevant global object of the node is a Window")
}
