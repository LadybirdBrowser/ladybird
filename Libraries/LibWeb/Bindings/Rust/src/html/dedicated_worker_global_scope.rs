/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! DedicatedWorkerGlobalScope, https://html.spec.whatwg.org/multipage/workers.html#dedicatedworkerglobalscope

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use ak::time::Duration;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, MarkedVec, RecordedOnceCell, Trace, Value, Vm};
use libweb_rust::html::dedicated_worker_global_scope::DedicatedWorkerGlobalScopeCore;

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_event_target::DomEventTarget;
use crate::bindings::promise::WaitingSteps;
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::html::animation_frame_callbacks::animation_frame_callbacks_if_any;
use crate::html::event_loop::responsible_event_loop;
use crate::html::message_port::{MessagePort, StructuredSerializeOptions};
use crate::html::structured_serialize::TransferListEntry;
pub(crate) use crate::html::window_or_worker_global_scope::{cancel_animation_frame, request_animation_frame};
use crate::html::worker_global_scope::{Owner, WorkerGlobalScope, WorkerGlobalScopeRef, worker_global_scope};
use crate::platform::timer::CppTimer;

// https://html.spec.whatwg.org/multipage/workers.html#dedicatedworkerglobalscope
#[derive(Trace)]
pub(crate) struct DedicatedWorkerGlobalScope {
    worker_global_scope: WorkerGlobalScopeRef,
    rendering_update_timer: RecordedOnceCell<CppTimer>,
    rendering_update_is_scheduled: Cell<bool>,
}

pub(crate) type DedicatedWorkerGlobalScopeRef = Gc<EmbedderCell<DedicatedWorkerGlobalScope>>;

static DEDICATED_WORKER_GLOBAL_SCOPE_CLASS: EmbedderClass<DedicatedWorkerGlobalScope> =
    EmbedderClass::new("DedicatedWorkerGlobalScopeState");

impl EmbedderValue for DedicatedWorkerGlobalScope {
    const CLASS: &'static EmbedderClass<Self> = &DEDICATED_WORKER_GLOBAL_SCOPE_CLASS;
}

impl DedicatedWorkerGlobalScope {
    /// The state of the DedicatedWorkerGlobalScope.
    ///
    /// # Safety
    ///
    /// `global_scope` must be the start of the cell of a live DedicatedWorkerGlobalScope.
    pub(crate) unsafe fn of(global_scope: *mut c_void) -> DedicatedWorkerGlobalScopeRef {
        // SAFETY: Guaranteed by the caller, and a DedicatedWorkerGlobalScope keeps its state alive.
        unsafe {
            let core = DedicatedWorkerGlobalScopeCore::of(NonNull::new_unchecked(global_scope));
            Gc::from_non_null(core.state().cast())
        }
    }

    // https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#concept-AnimationFrameProvider-supported
    pub(crate) fn is_supported(&self) -> bool {
        // An AnimationFrameProvider provider is considered supported if any of the following are true:
        self.worker_global_scope.owner_set().iter().any(|owner| match owner {
            // - provider is a Window.
            // NOTE: provider is this DedicatedWorkerGlobalScope.

            // - provider's owner set contains a Document object.
            Owner::Document(_) => true,

            // - Any of the DedicatedWorkerGlobalScope objects in provider's owner set are supported.
            Owner::WorkerGlobalScope(worker) => worker.is_supported_animation_frame_provider,
        })
    }

    // https://html.spec.whatwg.org/multipage/webappapis.html#event-loop-processing-model
    // The processing model only updates a dedicated worker's rendering when "the user agent
    // believes that it would benefit from having its rendering updated at this time", and notes
    // that "a user agent can determine the rate of rendering in the dedicated worker". That is
    // each tick of the display that shows the worker's owner while animation frame callbacks or
    // uncommitted OffscreenCanvas frames are pending, and a timer where no such tick comes.
    pub(crate) fn schedule_rendering_update(this: DedicatedWorkerGlobalScopeRef) {
        if this.rendering_update_is_scheduled.get() {
            return;
        }
        this.rendering_update_is_scheduled.set(true);
        if this.worker_global_scope.page().client().wait_for_display_tick() {
            return;
        }
        Self::start_rendering_update_timer(this);
    }

    fn start_rendering_update_timer(this: DedicatedWorkerGlobalScopeRef) {
        let timer = this
            .rendering_update_timer
            .get_or_init(|| CppTimer::create_restartable(WorkerAnimationFrame { global: this }));
        let maximum_frames_per_second = this.worker_global_scope.page().client().maximum_frames_per_second();
        let interval_ms = (1000.0 / maximum_frames_per_second.max(1.0)).ceil();
        timer.restart(Duration::from_milliseconds(interval_ms as i64));
    }

    fn run_scheduled_rendering_update(vm: &Vm, this: DedicatedWorkerGlobalScopeRef) {
        this.rendering_update_is_scheduled.set(false);
        if responsible_event_loop(&this.worker_global_scope.relevant_settings_object()).execution_paused() {
            Self::schedule_rendering_update(this);
            return;
        }
        Self::run_rendering_update(vm, this);
    }

    // https://html.spec.whatwg.org/multipage/webappapis.html#event-loop-processing-model
    fn run_rendering_update(vm: &Vm, this: DedicatedWorkerGlobalScopeRef) {
        // If this event loop's agent's single realm's global object is a supported
        // DedicatedWorkerGlobalScope and the user agent believes that it would benefit from having
        // its rendering updated at this time:

        // 1. Let now be the current high resolution time given the DedicatedWorkerGlobalScope.
        let now = this
            .worker_global_scope
            .relevant_settings_object()
            .current_high_resolution_time();

        // 2. Run the animation frame callbacks for that DedicatedWorkerGlobalScope, passing in now
        //    as the timestamp.
        let global_scope = this.worker_global_scope.event_target().as_ptr();
        let global_scope = NonNull::new(global_scope).expect("a CppEventTarget holds a cell");
        // SAFETY: The global scope is live.
        let callback_count = if let Some(target) = unsafe { animation_frame_callbacks_if_any(global_scope) } {
            target.run_the_animation_frame_callbacks(vm, now);
            target.callback_count()
        } else {
            0
        };

        // 3. Update the rendering of that dedicated worker to reflect the current state.
        // NOTE: This presents the frames of placeholder-linked OffscreenCanvases that were drawn to.
        //       It runs whether or not animation frame callbacks were used, so canvases driven by
        //       timers or messages commit too.
        this.worker_global_scope
            .page()
            .prepare_canvas_contexts_for_compositing();

        if callback_count != 0 {
            Self::schedule_rendering_update(this);
        }
    }
}

/// Enables the port message queue of the inside port of `global_scope`, a DedicatedWorkerGlobalScope, as its onmessage
/// setter does.
pub(crate) fn enable_internal_port(vm: &Vm, global_scope: *mut c_void) {
    // SAFETY: The global scope is live.
    MessagePort::enable(unsafe { WorkerGlobalScope::of(global_scope) }.internal_port(), vm);
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-dedicatedworkerglobalscope-name
pub(crate) fn name(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // The name getter steps are to return this's name.
    Ok(worker_global_scope(this).name())
}

/// The postMessage(message, transfer) and postMessage(message, options) methods on DedicatedWorkerGlobalScope objects
/// act as if, when invoked, it immediately invoked the respective postMessage(message, transfer) and
/// postMessage(message, options) on the port, with the same arguments, and returned the same return value.
fn post_message_steps(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    message: Value,
    transfer: &[impl TransferListEntry],
) -> WebIdlResult<()> {
    MessagePort::post_message_steps(worker_global_scope(this).internal_port(), cx, message, transfer)
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-dedicatedworkerglobalscope-postmessage
pub(crate) fn post_message_with_transfer<'w>(
    this: &DomEventTarget,
    cx: &mut BrandedCallContext<'w>,
    message: world::Value<'w>,
    transfer: MarkedVec<'_, StoredValue>,
) -> WebIdlResult<()> {
    post_message_steps(this, cx, message.raw(), &transfer.values())
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-dedicatedworkerglobalscope-postmessage-options
pub(crate) fn post_message<'w>(
    this: &DomEventTarget,
    cx: &mut BrandedCallContext<'w>,
    message: world::Value<'w>,
    options: StructuredSerializeOptions<'_>,
) -> WebIdlResult<()> {
    post_message_steps(this, cx, message.raw(), &options.transfer.values())
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-dedicatedworkerglobalscope-close
pub(crate) fn close(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // The close() method steps are to close a worker given this.
    worker_global_scope(this).close_a_worker();
    Ok(())
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_dedicated_worker_global_scope_create(
    global_scope: &LentCppCell<cpp_class::EventTarget>,
    worker_global_scope: WorkerGlobalScopeRef,
) -> DedicatedWorkerGlobalScopeRef {
    DEDICATED_WORKER_GLOBAL_SCOPE_CLASS.allocate(global_scope.vm(), |_| DedicatedWorkerGlobalScope {
        worker_global_scope,
        rendering_update_timer: RecordedOnceCell::new(),
        rendering_update_is_scheduled: Cell::new(false),
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_dedicated_worker_global_scope_is_supported(
    global_scope: DedicatedWorkerGlobalScopeRef,
) -> bool {
    global_scope.is_supported()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_dedicated_worker_global_scope_display_ticked(global_scope: DedicatedWorkerGlobalScopeRef) {
    DedicatedWorkerGlobalScope::run_scheduled_rendering_update(Vm::of_this_thread(), global_scope);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_dedicated_worker_global_scope_display_tick_was_refused(
    global_scope: DedicatedWorkerGlobalScopeRef,
) {
    DedicatedWorkerGlobalScope::start_rendering_update_timer(global_scope);
}

/// Run the animation frame callbacks of the worker, https://html.spec.whatwg.org/multipage/webappapis.html#event-loop-processing-model
#[derive(Clone, Copy, Trace)]
struct WorkerAnimationFrame {
    global: DedicatedWorkerGlobalScopeRef,
}

impl WaitingSteps for WorkerAnimationFrame {
    fn run(self, vm: &Vm) {
        DedicatedWorkerGlobalScope::run_scheduled_rendering_update(vm, self.global);
    }
}
