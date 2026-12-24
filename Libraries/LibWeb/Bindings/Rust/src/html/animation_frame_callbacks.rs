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

use ak::Utf16String;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, Realm, Trace, Vm};

use crate::bindings::callback::CallbackFunction;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::interface::report_an_exception;
use crate::bindings::realm_data::{RealmData, realm_data};
use crate::bindings::wrapper::main_world_wrapper;
use crate::bindings::{Exception, WebIdlResult};
use crate::html::callback_map::CallbackMap;
use crate::html::dedicated_worker_global_scope::DedicatedWorkerGlobalScope;

unsafe extern "C" {
    fn web_html_run_animation_frame_steps(steps: *mut c_void, now: f64);
    fn web_html_window_did_request_animation_frame(window: *mut c_void, callback_count: usize);
    fn web_html_window_did_cancel_animation_frame(window: *mut c_void, callback_count: usize);
}

/// A callback that runs when the animation frame callbacks run.
#[derive(Trace)]
enum AnimationFrameCallback {
    /// The callback of requestAnimationFrame().
    Script(CallbackFunction),
    /// Steps of LibWeb's C++ code, a GC::Function<void(double)>.
    Steps(CppCell),
}

/// What a Window or a DedicatedWorkerGlobalScope keeps of its animation frame callbacks.
#[derive(Default, Trace)]
pub(crate) struct AnimationFrameCallbacks {
    /// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#animation-frame-callback-identifier
    animation_frame_callback_identifier: Cell<u32>,
    /// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#list-of-animation-frame-callbacks
    callbacks: GcRefCell<CallbackMap<AnimationFrameCallback>>,
    executing_callbacks: GcRefCell<CallbackMap<AnimationFrameCallback>>,
    /// AD-HOC: Steps of WebDriver that run after the animation frame callbacks, in the same rendering update.
    after_callbacks: GcRefCell<CallbackMap<AnimationFrameCallback>>,
    executing_after_callbacks: GcRefCell<CallbackMap<AnimationFrameCallback>>,
}

static ANIMATION_FRAME_CALLBACKS_CLASS: EmbedderClass<AnimationFrameCallbacks> =
    EmbedderClass::new("AnimationFrameCallbacks");

impl EmbedderValue for AnimationFrameCallbacks {
    const CLASS: &'static EmbedderClass<Self> = &ANIMATION_FRAME_CALLBACKS_CLASS;
}

pub(crate) type AnimationFrameCallbacksRef = Gc<EmbedderCell<AnimationFrameCallbacks>>;

impl AnimationFrameCallbacks {
    fn callback_count(&self) -> usize {
        self.callbacks.borrow().len() + self.after_callbacks.borrow().len()
    }

    fn add(&self, vm: &Vm, callback: AnimationFrameCallback, after_callbacks: bool) -> u32 {
        let handle = self.animation_frame_callback_identifier.get().wrapping_add(1);
        self.animation_frame_callback_identifier.set(handle);
        let map = if after_callbacks {
            &self.after_callbacks
        } else {
            &self.callbacks
        };
        map.borrow_mut(vm).push(handle, callback);
        handle
    }

    fn remove(&self, vm: &Vm, handle: u32) {
        for map in [
            &self.callbacks,
            &self.executing_callbacks,
            &self.after_callbacks,
            &self.executing_after_callbacks,
        ] {
            if map.borrow_mut(vm).take(handle).is_some() {
                return;
            }
        }
    }

    /// Runs the callbacks of the map that are executing, one at a time, as a callback may cancel one that comes after it.
    fn run_executing(vm: &Vm, map: &GcRefCell<CallbackMap<AnimationFrameCallback>>, now: f64) {
        loop {
            let Some(callback) = map.borrow_mut(vm).take_first() else {
                return;
            };
            match callback {
                AnimationFrameCallback::Script(callback) => {
                    // Invoke callback with « now » and "report".
                    // NB: What the callback throws is reported to the console of the realm of the callback function.
                    if let Err(Exception::Thrown(error)) = callback.invoke_detached(vm, (), (now,)) {
                        report_an_exception(callback.callback_realm(), error.value());
                    }
                }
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
unsafe fn animation_frame_callbacks_if_any(global_scope: NonNull<c_void>) -> Option<AnimationFrameCallbacksRef> {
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
    Exception::Dom(
        "NotSupportedError",
        Utf16String::from_utf8(&format!(
            "{method}() is not supported in a dedicated worker whose owner set does not reach a Document"
        )),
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
    let handle = animation_frame_callbacks.add(vm, callback, false);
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
            web_html_window_did_cancel_animation_frame(window.as_ptr(), animation_frame_callbacks.callback_count());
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
    let handle = animation_frame_callbacks.add(vm, AnimationFrameCallback::Script(callback), false);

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

/// Runs the animation frame callbacks of the Window or the DedicatedWorkerGlobalScope with the timestamp, and then the
/// steps of WebDriver that run after them. Returns the number of callbacks and steps that are left once the callbacks
/// ran, which were added while they ran.
///
/// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#run-the-animation-frame-callbacks
#[unsafe(no_mangle)]
pub extern "C" fn web_html_global_scope_run_the_animation_frame_callbacks(
    global_scope: &LentCppCell<cpp_class::EventTarget>,
    now: f64,
) -> usize {
    // SAFETY: C++ lends a live Window or DedicatedWorkerGlobalScope.
    unsafe { run_the_animation_frame_callbacks(global_scope.vm(), NonNull::from(global_scope).cast(), now) }
}

/// See web_html_global_scope_run_the_animation_frame_callbacks().
///
/// # Safety
///
/// `global_scope` must be the start of the cell of a live Window or DedicatedWorkerGlobalScope.
pub(crate) unsafe fn run_the_animation_frame_callbacks(vm: &Vm, global_scope: NonNull<c_void>, now: f64) -> usize {
    // SAFETY: Guaranteed by the caller.
    let Some(animation_frame_callbacks) = (unsafe { animation_frame_callbacks_if_any(global_scope) }) else {
        return 0;
    };

    // FIXME: Bring this closer to the spec.
    *animation_frame_callbacks.executing_callbacks.borrow_mut(vm) =
        core::mem::take(&mut *animation_frame_callbacks.callbacks.borrow_mut(vm));
    // NB: Work added while callbacks run waits for the next invocation of the algorithm.
    *animation_frame_callbacks.executing_after_callbacks.borrow_mut(vm) =
        core::mem::take(&mut *animation_frame_callbacks.after_callbacks.borrow_mut(vm));

    AnimationFrameCallbacks::run_executing(vm, &animation_frame_callbacks.executing_callbacks, now);
    let callback_count = animation_frame_callbacks.callback_count();
    AnimationFrameCallbacks::run_executing(vm, &animation_frame_callbacks.executing_after_callbacks, now);
    callback_count
}

/// Requests an animation frame of the Window, as requestAnimationFrame() does, for steps of LibWeb's C++ code, and
/// returns their handle.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_request_animation_frame(
    window: &LentCppCell<cpp_class::Window>,
    steps: &LentCppCell<cpp_class::AnimationFrameSteps>,
) -> u32 {
    // SAFETY: C++ lends a live Window.
    unsafe {
        request_window_animation_frame(
            window.vm(),
            NonNull::from(window).cast(),
            AnimationFrameCallback::Steps(CppCell::from_lent(steps)),
        )
    }
}

/// Cancels the animation frame request of the Window with the handle, as cancelAnimationFrame() does, which a C++
/// finalizer may do.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_cancel_animation_frame(window: &LentCppCell<cpp_class::Window>, handle: u32) {
    // SAFETY: C++ lends a Window that is not swept yet.
    unsafe { cancel_window_animation_frame(window.vm(), NonNull::from(window).cast(), handle) };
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
    animation_frame_callbacks.add(
        vm,
        AnimationFrameCallback::Steps(CppCell::from_lent(steps)),
        after_callbacks,
    )
}

/// Removes the steps of WebDriver with the handle from those the Window runs with its animation frame callbacks.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_remove_animation_frame_steps(window: &LentCppCell<cpp_class::Window>, handle: u32) {
    // SAFETY: C++ lends a live Window.
    if let Some(animation_frame_callbacks) = unsafe { animation_frame_callbacks_if_any(NonNull::from(window).cast()) } {
        animation_frame_callbacks.remove(window.vm(), handle);
    }
}
