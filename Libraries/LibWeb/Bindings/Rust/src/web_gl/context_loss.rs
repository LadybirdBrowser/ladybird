/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::RefCell;

use ak::Utf16String;
use ak::time::Duration;
use libjs_rust::api::{EmbedderCell, GcWeak, MarkedVec, Root, Trace, Vm};

use super::constants::GL_INVALID_OPERATION;
use super::exports::create_remote_context;
use super::state::{ContextRef, RenderingContext, WebGL1, WebGL2};
use super::web_gl_context_event::{WebGLContextEvent, WebGLContextEventInit};
use crate::bindings::interface::{Wrapped, with_temporary_execution_context_and_callbacks};
use crate::bindings::promise::{TaskSource, WaitingSteps, queue_a_task};
use crate::canvas_2d::canvas::Canvas;
use crate::dom::event::EventInit;
use crate::platform::timer::CppTimer;

const LONGEST_DELAY_AFTER_FAILED_RESTORE: Duration = Duration::from_seconds(10);

#[derive(Clone)]
enum WeakContext {
    WebGL1(GcWeak<EmbedderCell<Wrapped<RenderingContext<WebGL1>>>>),
    WebGL2(GcWeak<EmbedderCell<Wrapped<RenderingContext<WebGL2>>>>),
}

impl WeakContext {
    fn get(&self) -> Option<ContextRef> {
        match self {
            Self::WebGL1(context) => context.get().map(ContextRef::WebGL1),
            Self::WebGL2(context) => context.get().map(ContextRef::WebGL2),
        }
    }
}

struct ContextsOfThisThread {
    contexts: Vec<WeakContext>,
    live_after_pruning: usize,
    /// The page asked for these back, and may have nothing but their own listeners left that refers to them.
    waiting_for_restore_timer: Vec<Root<'static, ContextRef>>,
}

impl ContextsOfThisThread {
    const CONTEXTS_BEFORE_FIRST_PRUNING: usize = 128;

    fn add(&mut self, vm: &Vm, context: ContextRef) {
        if self.contexts.len() >= (2 * self.live_after_pruning).max(Self::CONTEXTS_BEFORE_FIRST_PRUNING) {
            self.contexts.retain(|context| context.get().is_some());
            self.live_after_pruning = self.contexts.len();
        }
        self.contexts.push(match context {
            ContextRef::WebGL1(context) => WeakContext::WebGL1(GcWeak::new(vm.heap(), context)),
            ContextRef::WebGL2(context) => WeakContext::WebGL2(GcWeak::new(vm.heap(), context)),
        });
    }
}

thread_local! {
    static CONTEXTS_OF_THIS_THREAD: RefCell<ContextsOfThisThread> = const {
        RefCell::new(ContextsOfThisThread {
            contexts: Vec::new(),
            live_after_pruning: 0,
            waiting_for_restore_timer: Vec::new(),
        })
    };
}

pub(crate) fn register_context(vm: &Vm, context: ContextRef) {
    CONTEXTS_OF_THIS_THREAD.with_borrow_mut(|contexts| contexts.add(vm, context));
}

pub(crate) fn forget_contexts_of_agent() {
    CONTEXTS_OF_THIS_THREAD.with_borrow_mut(|contexts| {
        contexts.contexts.clear();
        contexts.live_after_pruning = 0;
        contexts.waiting_for_restore_timer.clear();
    });
}

pub(super) fn has_contexts_on_this_thread() -> bool {
    CONTEXTS_OF_THIS_THREAD.with_borrow(|contexts| !contexts.contexts.is_empty())
}

pub(super) fn live_contexts_of_this_thread(vm: &Vm) -> MarkedVec<'_, ContextRef> {
    let live_contexts = MarkedVec::new(vm);
    CONTEXTS_OF_THIS_THREAD.with_borrow(|contexts| {
        for context in contexts.contexts.iter().filter_map(WeakContext::get) {
            live_contexts.push(context);
        }
    });
    live_contexts
}

// https://www.khronos.org/registry/webgl/specs/latest/1.0/#fire-a-webgl-context-event
pub(crate) fn fire_webgl_context_event(vm: &Vm, canvas: Canvas, event_type: &str) -> bool {
    // To fire a WebGL context event named e means that an event using the WebGLContextEvent interface, with its type attribute [DOM4] initialized to e, its cancelable attribute initialized to true, and its isTrusted attribute [DOM4] initialized to true, is to be dispatched at the given object.
    // FIXME: Consider setting a status message.
    let event_init = WebGLContextEventInit {
        parent: EventInit {
            bubbles: false,
            cancelable: true,
            composed: false,
        },
        status_message: Utf16String::from_utf8(""),
    };
    let event = WebGLContextEvent::create(vm, &Utf16String::from_utf8(event_type), &event_init);
    canvas.event_target().dispatch_event(event)
}

pub(crate) fn lose_contexts_of_this_thread(vm: &Vm) {
    let contexts = live_contexts_of_this_thread(vm);
    for index in 0..contexts.len() {
        let context = contexts.get(index).expect("the index is in bounds");
        if context.state().mark_lost() {
            queue_task_to_announce_loss(vm, context);
        }
    }
}

/// Loses the context that the Compositor keeps for the canvas, once GL has lost it there. The others go on.
pub(super) fn lose_context_of_canvas(canvas_id: u64) {
    if !has_contexts_on_this_thread() {
        return;
    }
    let vm = Vm::of_this_thread();
    let contexts = live_contexts_of_this_thread(vm);
    for index in 0..contexts.len() {
        let context = contexts.get(index).expect("the index is in bounds");
        let state = context.state();
        if state.proxy.canvas_id() == Some(canvas_id) && state.mark_lost_by_gl() {
            // NB: The display list names the canvas that is destroyed now, so it has to be recorded again.
            state.canvas().did_create_backing_storage();
            queue_task_to_announce_loss(vm, context);
        }
    }
}

fn queue_task_to_announce_loss(vm: &Vm, context: ContextRef) {
    queue_a_task(vm, TaskSource::WebGL, context, |vm, context| {
        with_temporary_execution_context_and_callbacks(context.state().realm(), || {
            let state = context.state();
            let page_wants_context_restored = !fire_webgl_context_event(vm, state.canvas(), "webglcontextlost");
            state.set_context_restore_requested(page_wants_context_restored);
            // NB: A Compositor that came back before the page asked for the context is not announced again.
            queue_task_to_restore_context(vm, context);
        });
    });
}

/// https://registry.khronos.org/webgl/extensions/WEBGL_lose_context/
pub(crate) fn lose_context_until_page_restores_it(vm: &Vm, context: ContextRef) {
    let state = context.state();
    if !state.mark_lost_by_page() {
        state.set_error_even_if_lost(GL_INVALID_OPERATION);
        return;
    }
    // NB: The display list names the canvas that is destroyed now, so it has to be recorded again.
    state.canvas().did_create_backing_storage();
    queue_task_to_announce_loss(vm, context);
}

/// https://registry.khronos.org/webgl/extensions/WEBGL_lose_context/
pub(crate) fn restore_context_lost_by_page(vm: &Vm, context: ContextRef) {
    let state = context.state();
    if !state.allow_restoring_context_lost_by_page() {
        state.set_error_even_if_lost(GL_INVALID_OPERATION);
        return;
    }
    queue_task_to_restore_context(vm, context);
}

fn queue_task_to_restore_context(vm: &Vm, context: ContextRef) {
    // NB: The context stays lost until the task that tells the page of the restore.
    queue_a_task(vm, TaskSource::WebGL, context, |vm, context| {
        with_temporary_execution_context_and_callbacks(context.state().realm(), || {
            if restore_drawing_buffer_if_wanted(vm, context) {
                fire_webgl_context_event(vm, context.state().canvas(), "webglcontextrestored");
            }
        });
    });
}

/// Returns whether the context was restored, which the page is yet to be told.
fn restore_drawing_buffer_if_wanted(vm: &Vm, context: ContextRef) -> bool {
    let state = context.state();
    if !state.wants_restoring() {
        return false;
    }
    let time_until_restoring = state.time_until_restoring();
    if time_until_restoring > Duration::zero() {
        restore_context_after(vm, context, time_until_restoring);
        return false;
    }
    let is_restored = create_remote_context(state.canvas(), state.is_webgl2(), &state.context_creation_parameters)
        .is_some_and(|(remote_context, extensions)| state.restore(vm, remote_context, extensions));
    if !is_restored {
        let delay = state.delay_after_failed_restore.get();
        restore_context_after(vm, context, delay);
        state
            .delay_after_failed_restore
            .set((delay + delay).min(LONGEST_DELAY_AFTER_FAILED_RESTORE));
        return false;
    }
    stop_keeping_alive(context);
    state.canvas().did_create_backing_storage();
    true
}

fn restore_context_after(vm: &Vm, context: ContextRef, delay: Duration) {
    let state = context.state();
    if state.restore_timer.borrow().is_some() {
        return;
    }
    let milliseconds = u64::try_from(delay.to_milliseconds()).unwrap_or(0);
    let timer = CppTimer::create_single_shot(vm, milliseconds, RestoreContext { context });
    *state.restore_timer.borrow_mut(vm) = Some(timer);
    CONTEXTS_OF_THIS_THREAD.with_borrow_mut(|contexts| {
        contexts
            .waiting_for_restore_timer
            .push(Root::new(Vm::of_this_thread(), context));
    });
}

fn stop_keeping_alive(context: ContextRef) {
    CONTEXTS_OF_THIS_THREAD.with_borrow_mut(|contexts| {
        contexts
            .waiting_for_restore_timer
            .retain(|waiting| !core::ptr::eq(waiting.get().state(), context.state()));
    });
}

pub(crate) fn restore_contexts_of_this_thread(vm: &Vm) {
    let contexts = live_contexts_of_this_thread(vm);
    for index in 0..contexts.len() {
        queue_task_to_restore_context(vm, contexts.get(index).expect("the index is in bounds"));
    }
}

/// Restore a lost context once it is time to try again.
#[derive(Clone, Copy, Trace)]
struct RestoreContext {
    context: ContextRef,
}

impl WaitingSteps for RestoreContext {
    fn run(self, vm: &Vm) {
        let Self { context } = self;
        *context.state().restore_timer.borrow_mut(vm) = None;
        queue_task_to_restore_context(vm, context);
        stop_keeping_alive(context);
    }
}
