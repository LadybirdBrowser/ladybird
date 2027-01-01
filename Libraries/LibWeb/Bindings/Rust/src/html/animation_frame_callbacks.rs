/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The animation frame callbacks of a Window or a DedicatedWorkerGlobalScope,
//! https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#animation-frames

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, Realm, Trace, Vm};
use libweb_rust::dom::event_target::EventTargetCell;
use libweb_rust::html::window_hooks::AnimationFrameSteps;

use crate::bindings::callback::CallbackFunction;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::global_object::CppWindow;
use crate::bindings::realm_data::{RealmData, realm_data};
use crate::bindings::world::on_main_thread;
use crate::bindings::wrapper::main_world_wrapper;
use crate::bindings::{Exception, WebIdlResult};
use crate::html::callback_map::CallbackMap;
use crate::html::dedicated_worker_global_scope::DedicatedWorkerGlobalScope;

unsafe extern "C" {
    fn web_html_run_animation_frame_steps(steps: *mut c_void, now: f64);
    fn web_html_window_did_request_animation_frame(window: *mut c_void, callback_count: usize);
    fn web_html_window_animation_frame_callback_count_changed(window: *mut c_void, callback_count: usize);
}

/// A callback that runs when the animation frame callbacks run.
#[derive(Trace)]
enum AnimationFrameCallback {
    /// The callback of requestAnimationFrame().
    Script(CallbackFunction),
    /// Steps of the browser for an element.
    Element(AnimationFrameSteps),
    /// Steps of WebDriver, a GC::Function<void(double)>.
    Steps(CppCell),
}

/// What a Window or a DedicatedWorkerGlobalScope keeps of its animation frame callbacks.
#[derive(Default, Trace)]
pub(crate) struct AnimationFrameCallbacks {
    /// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#animation-frame-callback-identifier
    animation_frame_callback_identifier: Cell<u32>,
    /// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#list-of-animation-frame-callbacks
    callbacks: GcRefCell<CallbackMap<AnimationFrameCallback>>,
    after_callbacks: GcRefCell<CallbackMap<CppCell>>,
    executing_after_callbacks: GcRefCell<CallbackMap<CppCell>>,
}

static ANIMATION_FRAME_CALLBACKS_CLASS: EmbedderClass<AnimationFrameCallbacks> =
    EmbedderClass::new("AnimationFrameCallbacks");

impl EmbedderValue for AnimationFrameCallbacks {
    const CLASS: &'static EmbedderClass<Self> = &ANIMATION_FRAME_CALLBACKS_CLASS;
}

pub(crate) type AnimationFrameCallbacksRef = Gc<EmbedderCell<AnimationFrameCallbacks>>;

impl AnimationFrameCallbacks {
    pub(super) fn callback_count(&self) -> usize {
        self.callbacks.borrow().len() + self.after_callbacks.borrow().len()
    }

    fn next_handle(&self) -> u32 {
        let handle = self.animation_frame_callback_identifier.get().wrapping_add(1);
        self.animation_frame_callback_identifier.set(handle);
        handle
    }

    fn remove(&self, vm: &Vm, handle: u32) {
        if self.callbacks.borrow_mut(vm).take(handle).is_some() {
            return;
        }
        if self.after_callbacks.borrow_mut(vm).take(handle).is_none() {
            self.executing_after_callbacks.borrow_mut(vm).take(handle);
        }
    }

    // https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#run-the-animation-frame-callbacks
    pub(super) fn run_the_animation_frame_callbacks(&self, vm: &Vm, now: f64) {
        // 1. Let callbacks be target's map of animation frame callbacks.
        let callbacks = &self.callbacks;

        // 2. Let callbackHandles be the result of getting the keys of callbacks.
        let callback_handles = callbacks.borrow().keys();

        // 3. For each handle in callbackHandles, if handle exists in callbacks:
        for handle in callback_handles {
            // 1. Let callback be callbacks[handle].
            // 2. Remove callbacks[handle].
            let Some(callback) = callbacks.borrow_mut(vm).take(handle) else {
                continue;
            };

            // 3. Invoke callback with « now » and "report".
            match callback {
                AnimationFrameCallback::Script(callback) => callback.invoke_and_report(vm, (), (now,)),
                AnimationFrameCallback::Element(steps) => steps.run(on_main_thread(vm)),
                // SAFETY: The callback keeps the steps alive for the call.
                AnimationFrameCallback::Steps(steps) => unsafe {
                    web_html_run_animation_frame_steps(steps.as_ptr(), now);
                },
            }
        }
    }
}

/// The relevant realm of the Window or the DedicatedWorkerGlobalScope, that of its wrapper in the main world, which it
/// has unless it is being finalized along with that wrapper.
///
/// # Safety
///
/// `global_scope` must be the start of the cell of a Window or a DedicatedWorkerGlobalScope that is not swept yet.
unsafe fn relevant_realm(global_scope: NonNull<c_void>) -> Option<Gc<Realm>> {
    // SAFETY: Guaranteed by the caller.
    unsafe { main_world_wrapper(global_scope) }.map(|wrapper| wrapper.shape().realm())
}

/// The animation frame callbacks of the global scope, if it was ever asked for one. This allocates nothing, so that a
/// C++ finalizer can cancel a callback.
///
/// # Safety
///
/// `global_scope` must be the start of the cell of a Window or a DedicatedWorkerGlobalScope that is not swept yet.
pub(super) unsafe fn animation_frame_callbacks_if_any(
    global_scope: NonNull<c_void>,
) -> Option<AnimationFrameCallbacksRef> {
    // SAFETY: Guaranteed by the caller.
    unsafe { relevant_realm(global_scope) }?
        .embedder_data::<RealmData>()?
        .animation_frame_callbacks
        .get()
}

/// # Safety
///
/// `global_scope` must be the start of the cell of a live Window or DedicatedWorkerGlobalScope.
unsafe fn animation_frame_callbacks_of(vm: &Vm, global_scope: NonNull<c_void>) -> AnimationFrameCallbacksRef {
    // SAFETY: Guaranteed by the caller.
    let realm = unsafe { relevant_realm(global_scope) }.expect("a global scope has a wrapper in its relevant realm");
    let data = realm_data(vm, realm);
    if let Some(animation_frame_callbacks) = data.animation_frame_callbacks.get() {
        return animation_frame_callbacks;
    }
    let animation_frame_callbacks =
        ANIMATION_FRAME_CALLBACKS_CLASS.allocate(vm, |_| AnimationFrameCallbacks::default());
    data.animation_frame_callbacks.set(Some(animation_frame_callbacks));
    animation_frame_callbacks
}

fn not_supported_error(method: &str) -> Exception {
    Exception::dom(
        "NotSupportedError",
        &format!("{method}() is not supported in a dedicated worker whose owner set does not reach a Document"),
    )
}

/// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#dom-animationframeprovider-requestanimationframe
///
/// # Safety
///
/// `window` must be the start of the cell of a live Window.
unsafe fn request_window_animation_frame(vm: &Vm, window: NonNull<c_void>, callback: AnimationFrameCallback) -> u32 {
    // FIXME: Make this fully spec compliant. Currently implements a mix of 'requestAnimationFrame()' and 'run the
    //        animation frame callbacks'.
    // SAFETY: Guaranteed by the caller.
    let animation_frame_callbacks = unsafe { animation_frame_callbacks_of(vm, window) };
    let handle = animation_frame_callbacks.next_handle();
    animation_frame_callbacks
        .callbacks
        .borrow_mut(vm)
        .push(handle, callback);
    // SAFETY: Guaranteed by the caller.
    unsafe { web_html_window_did_request_animation_frame(window.as_ptr(), animation_frame_callbacks.callback_count()) };
    handle
}

/// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#animationframeprovider-cancelanimationframe
///
/// # Safety
///
/// `window` must be the start of the cell of a Window that is not swept yet.
unsafe fn cancel_window_animation_frame(vm: &Vm, window: NonNull<c_void>, handle: u32) {
    // 1. If this is not supported, then throw a "NotSupportedError" DOMException.
    // NB: A Window is always supported.

    // 2. Let callbacks be this's target object's map of animation frame callbacks.
    // 3. Remove callbacks[handle].
    // SAFETY: Guaranteed by the caller.
    if let Some(animation_frame_callbacks) = unsafe { animation_frame_callbacks_if_any(window) } {
        animation_frame_callbacks.remove(vm, handle);
        // SAFETY: Guaranteed by the caller.
        unsafe {
            web_html_window_animation_frame_callback_count_changed(
                window.as_ptr(),
                animation_frame_callbacks.callback_count(),
            );
        };
    }
}

/// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#dom-animationframeprovider-requestanimationframe
///
/// # Safety
///
/// `global_scope` must be the start of the cell of a live Window, if `is_window`, or else of a live
/// DedicatedWorkerGlobalScope.
pub(crate) unsafe fn request_animation_frame(
    vm: &Vm,
    global_scope: NonNull<c_void>,
    is_window: bool,
    callback: CallbackFunction,
) -> WebIdlResult<u32> {
    if is_window {
        // SAFETY: Guaranteed by the caller.
        return Ok(unsafe {
            request_window_animation_frame(vm, global_scope, AnimationFrameCallback::Script(callback))
        });
    }

    // FIXME: Make this fully spec compliant. Currently implements a mix of 'requestAnimationFrame()' and 'run the
    //        animation frame callbacks'.

    // 1. If this is not supported, then throw a "NotSupportedError" DOMException.
    // SAFETY: Guaranteed by the caller.
    let dedicated_worker_global_scope = unsafe { DedicatedWorkerGlobalScope::of(global_scope.as_ptr()) };
    if !dedicated_worker_global_scope.is_supported() {
        return Err(not_supported_error("requestAnimationFrame"));
    }

    // NB: The rendering update comes later, and runs the callback that is added below.
    DedicatedWorkerGlobalScope::schedule_rendering_update(dedicated_worker_global_scope);

    // 2. Let target be this's target object.
    // NB: For a DedicatedWorkerGlobalScope, the target object is the DedicatedWorkerGlobalScope itself.

    // 3. Increment target's animation frame callback identifier by one, and let handle be the result.
    // 4. Let callbacks be target's map of animation frame callbacks.
    // 5. Set callbacks[handle] to callback.
    // SAFETY: Guaranteed by the caller.
    let animation_frame_callbacks = unsafe { animation_frame_callbacks_of(vm, global_scope) };
    let handle = animation_frame_callbacks.next_handle();
    animation_frame_callbacks
        .callbacks
        .borrow_mut(vm)
        .push(handle, AnimationFrameCallback::Script(callback));

    // 6. Return handle.
    Ok(handle)
}

/// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#animationframeprovider-cancelanimationframe
///
/// # Safety
///
/// `global_scope` must be the start of the cell of a live Window, if `is_window`, or else of a live
/// DedicatedWorkerGlobalScope.
pub(crate) unsafe fn cancel_animation_frame(
    vm: &Vm,
    global_scope: NonNull<c_void>,
    is_window: bool,
    handle: u32,
) -> WebIdlResult<()> {
    if is_window {
        // SAFETY: Guaranteed by the caller.
        unsafe { cancel_window_animation_frame(vm, global_scope, handle) };
        return Ok(());
    }

    // 1. If this is not supported, then throw a "NotSupportedError" DOMException.
    // SAFETY: Guaranteed by the caller.
    if !unsafe { DedicatedWorkerGlobalScope::of(global_scope.as_ptr()) }.is_supported() {
        return Err(not_supported_error("cancelAnimationFrame"));
    }

    // 2. Let callbacks be this's target object's map of animation frame callbacks.
    // 3. Remove callbacks[handle].
    // SAFETY: Guaranteed by the caller.
    if let Some(animation_frame_callbacks) = unsafe { animation_frame_callbacks_if_any(global_scope) } {
        animation_frame_callbacks.remove(vm, handle);
    }
    Ok(())
}

/// Whether the Window or the DedicatedWorkerGlobalScope has animation frame callbacks, or steps of WebDriver, to run.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_global_scope_has_animation_frame_callbacks(
    global_scope: &LentCppCell<cpp_class::EventTarget>,
) -> bool {
    // SAFETY: C++ lends a live Window or DedicatedWorkerGlobalScope.
    unsafe { animation_frame_callbacks_if_any(NonNull::from(global_scope).cast()) }
        .is_some_and(|animation_frame_callbacks| animation_frame_callbacks.callback_count() != 0)
}

pub(crate) fn has_animation_frame_callbacks(window: &CppWindow) -> bool {
    let window = NonNull::new(window.as_ptr()).expect("a CppWindow is never null");
    // SAFETY: The window is live.
    web_html_global_scope_has_animation_frame_callbacks(unsafe { window.cast().as_ref() })
}

/// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#run-the-animation-frame-callbacks
pub(crate) fn run_the_animation_frame_callbacks(vm: &Vm, window: &CppWindow, now: f64) {
    let window = NonNull::new(window.as_ptr()).expect("a CppWindow is never null");
    // SAFETY: The window is live.
    let Some(target) = (unsafe { animation_frame_callbacks_if_any(window) }) else {
        return;
    };

    // FIXME: Bring this closer to the spec.
    // SAFETY: The window is live.
    unsafe { web_html_window_animation_frame_callback_count_changed(window.as_ptr(), 0) };

    // NB: WebDriver steps registered during this frame wait for the next rendering update.
    *target.executing_after_callbacks.borrow_mut(vm) = core::mem::take(&mut *target.after_callbacks.borrow_mut(vm));
    target.run_the_animation_frame_callbacks(vm, now);
    let callback_count = target.callback_count();

    loop {
        let Some(steps) = target.executing_after_callbacks.borrow_mut(vm).take_first() else {
            break;
        };
        // SAFETY: The callback keeps the steps alive for the call.
        unsafe { web_html_run_animation_frame_steps(steps.as_ptr(), now) };
    }

    // SAFETY: The window is live.
    unsafe { web_html_window_animation_frame_callback_count_changed(window.as_ptr(), callback_count) };
}

/// Requests an animation frame of the Window, as requestAnimationFrame() does, for steps of the browser.
pub(crate) fn request_animation_frame_for_steps(window: &EventTargetCell, steps: AnimationFrameSteps) {
    let vm = Vm::of_this_thread();
    // SAFETY: The event target is a live Window.
    unsafe {
        request_window_animation_frame(vm, NonNull::from(window).cast(), AnimationFrameCallback::Element(steps));
    }
}

/// Adds the steps of WebDriver to run with the timestamp when the Window next runs its animation frame callbacks, along
/// with them or after them, and returns their handle.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_add_animation_frame_steps(
    window: &LentCppCell<cpp_class::Window>,
    steps: &LentCppCell<cpp_class::AnimationFrameSteps>,
    after_callbacks: bool,
) -> u32 {
    let vm = window.vm();
    // SAFETY: C++ lends a live Window.
    let animation_frame_callbacks = unsafe { animation_frame_callbacks_of(vm, NonNull::from(window).cast()) };
    let handle = animation_frame_callbacks.next_handle();
    let steps = CppCell::from_lent(steps);
    if after_callbacks {
        animation_frame_callbacks
            .after_callbacks
            .borrow_mut(vm)
            .push(handle, steps);
    } else {
        animation_frame_callbacks
            .callbacks
            .borrow_mut(vm)
            .push(handle, AnimationFrameCallback::Steps(steps));
    }
    handle
}

/// Removes the steps of WebDriver with the handle from those the Window runs with its animation frame callbacks.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_remove_animation_frame_steps(window: &LentCppCell<cpp_class::Window>, handle: u32) {
    // SAFETY: C++ lends a live Window.
    if let Some(animation_frame_callbacks) = unsafe { animation_frame_callbacks_if_any(NonNull::from(window).cast()) } {
        animation_frame_callbacks.remove(window.vm(), handle);
    }
}
