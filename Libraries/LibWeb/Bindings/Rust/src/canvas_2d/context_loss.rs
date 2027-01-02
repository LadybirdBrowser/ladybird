/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The 2D contexts of a thread lose their backing storage with the Compositor that holds it.

use core::cell::RefCell;

use libjs_rust::api::{EmbedderCell, GcWeak, MarkedVec, Trace, Vm};

use super::context::{ContextState, Offscreen, OnScreen, RenderingContext2D};
use crate::bindings::interface::{Ref, Wrapped};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::dom::event::Event;

#[derive(Clone, Copy, Trace)]
pub(super) enum ContextRef {
    OnScreen(Ref<RenderingContext2D<OnScreen>>),
    Offscreen(Ref<RenderingContext2D<Offscreen>>),
}

impl ContextRef {
    fn state(&self) -> &ContextState {
        match self {
            Self::OnScreen(context) => context,
            Self::Offscreen(context) => context,
        }
    }
}

#[derive(Clone)]
enum WeakContext {
    OnScreen(GcWeak<EmbedderCell<Wrapped<RenderingContext2D<OnScreen>>>>),
    Offscreen(GcWeak<EmbedderCell<Wrapped<RenderingContext2D<Offscreen>>>>),
}

impl WeakContext {
    fn get(&self) -> Option<ContextRef> {
        match self {
            Self::OnScreen(context) => context.get().map(ContextRef::OnScreen),
            Self::Offscreen(context) => context.get().map(ContextRef::Offscreen),
        }
    }
}

struct ContextsOfThisThread {
    contexts: Vec<WeakContext>,
    live_after_pruning: usize,
    /// The page was told that it lost these, and may have nothing but their listeners left that refers to them.
    waiting_for_compositor: Option<MarkedVec<'static, ContextRef>>,
}

impl ContextsOfThisThread {
    const CONTEXTS_BEFORE_FIRST_PRUNING: usize = 128;

    fn add(&mut self, vm: &Vm, context: ContextRef) {
        if self.contexts.len() >= (2 * self.live_after_pruning).max(Self::CONTEXTS_BEFORE_FIRST_PRUNING) {
            self.contexts.retain(|context| context.get().is_some());
            self.live_after_pruning = self.contexts.len();
        }
        self.contexts.push(match context {
            ContextRef::OnScreen(context) => WeakContext::OnScreen(GcWeak::new(vm.heap(), context)),
            ContextRef::Offscreen(context) => WeakContext::Offscreen(GcWeak::new(vm.heap(), context)),
        });
    }
}

thread_local! {
    static CONTEXTS_OF_THIS_THREAD: RefCell<ContextsOfThisThread> = const {
        RefCell::new(ContextsOfThisThread {
            contexts: Vec::new(),
            live_after_pruning: 0,
            waiting_for_compositor: None,
        })
    };
}

pub(super) fn register_context(vm: &Vm, context: ContextRef) {
    CONTEXTS_OF_THIS_THREAD.with_borrow_mut(|contexts| contexts.add(vm, context));
}

pub(crate) fn forget_contexts_of_agent() {
    let waiting = CONTEXTS_OF_THIS_THREAD.with_borrow_mut(|contexts| {
        contexts.contexts.clear();
        contexts.live_after_pruning = 0;
        contexts.waiting_for_compositor.take()
    });
    drop(waiting);
}

fn live_contexts_of_this_thread(vm: &Vm) -> MarkedVec<'_, ContextRef> {
    let live_contexts = MarkedVec::new(vm);
    CONTEXTS_OF_THIS_THREAD.with_borrow(|contexts| {
        for context in contexts.contexts.iter().filter_map(WeakContext::get) {
            live_contexts.push(context);
        }
    });
    live_contexts
}

fn queue_a_task_of_canvas(vm: &Vm, context: ContextRef, steps: fn(&Vm, ContextRef)) {
    let Some(realm) = context.state().canvas_handle().relevant_realm() else {
        return;
    };
    queue_a_global_task(vm, realm.global_object(), TaskSource::DOMManipulation, context, steps);
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#context-lost-steps
fn run_context_lost_steps(vm: &Vm, context: ContextRef) {
    let state = context.state();

    // 1. Let canvas be the value of context's canvas attribute, if context is a CanvasRenderingContext2D, or the
    //    associated OffscreenCanvas object for context otherwise.
    let canvas = state.canvas_handle();

    // 2. Set context's context lost to true.
    state.set_context_lost(true);

    // AD-HOC: Release the remote context of the lost storage.
    state.discard_backing_storage();
    // NB: The display list names the canvas that is destroyed now, so it has to be recorded again.
    canvas.did_create_backing_storage();

    // 3. Reset the rendering context to its default state given context.
    state.reset_to_default_state();

    // 4. Let shouldRestore be the result of firing an event named contextlost at canvas, with the cancelable attribute
    //    initialized to true.
    let event = Event::create("contextlost", false, true, false);
    let should_restore = canvas.event_target().dispatch_event(event);

    // 5. If shouldRestore is false, then abort these steps.
    if !should_restore {
        return;
    }

    restore_context(vm, context);
}

/// The context lost steps from where they restore the context.
fn restore_context(_: &Vm, context: ContextRef) {
    let state = context.state();

    // 6. Attempt to restore context by creating a backing storage using context's attributes and associating them with
    //    context. If this fails, then abort these steps.
    // NB: This fails while there is no Compositor. The steps go on from here once there is another.
    if !state.restore_backing_storage() {
        CONTEXTS_OF_THIS_THREAD.with_borrow_mut(|contexts| {
            contexts
                .waiting_for_compositor
                .get_or_insert_with(|| MarkedVec::new(Vm::of_this_thread()))
                .push(context);
        });
        return;
    }

    // 7. Set context's context lost to false.
    state.set_context_lost(false);
    state.record_drawing_states();

    // 8. Fire an event named contextrestored at canvas.
    let event = Event::create("contextrestored", false, false, false);
    state.canvas_handle().event_target().dispatch_event(event);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_canvas_2d_lose_contexts_of_this_thread() {
    let vm = Vm::of_this_thread();
    let contexts = live_contexts_of_this_thread(vm);
    for index in 0..contexts.len() {
        let context = contexts.get(index).expect("the index is in bounds");
        if context.state().lose_backing_storage() {
            queue_a_task_of_canvas(vm, context, run_context_lost_steps);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_canvas_2d_restore_contexts_of_this_thread() {
    let waiting = CONTEXTS_OF_THIS_THREAD.with_borrow_mut(|contexts| contexts.waiting_for_compositor.take());
    let Some(waiting) = waiting else {
        return;
    };
    let vm = Vm::of_this_thread();
    for index in 0..waiting.len() {
        let context = waiting.get(index).expect("the index is in bounds");
        queue_a_task_of_canvas(vm, context, restore_context);
    }
}
