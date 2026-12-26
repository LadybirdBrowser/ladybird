/*
 * Copyright (c) 2024-present, the Ladybird developers.
 * Copyright (c) 2024, Felipe Muñoz Mazur <felipe.munoz.mazur@protonmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CloseWatcher, https://html.spec.whatwg.org/multipage/interaction.html#the-closewatcher-interface
//!
//! The internal close watcher of a CloseWatcher object lives in the close watcher manager of its window, which
//! libweb_rust keeps, see Rust/src/html/close_watcher.rs. The object holds its id, and libweb_rust fires the cancel and
//! close events at the object through the functions here, which it cannot name otherwise.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Gc, GcWeak, Realm, Trace, Vm};
use libweb_rust::dom::bindings::{
    self as dom_bindings, CloseWatcherException, CloseWatcherId, CloseWatcherScriptOps, InterfaceObjectRef,
    register_close_watcher_script_ops,
};

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::dom_exception;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::global_object::{CppWindow, window_from_global_object};
use crate::bindings::interface::{Ref, Wrappable, allocate, interface_cell, interface_object_ref};
use crate::bindings::world::{BrandedCallContext, on_main_thread};
use crate::dom::abort_signal::{AbortAlgorithm, AbortSignal};
use crate::dom::event::Event;

#[derive(Default)]
pub(crate) struct CloseWatcherOptions {
    pub(crate) signal: Option<Ref<AbortSignal>>,
}

// https://html.spec.whatwg.org/multipage/interaction.html#closewatcher
#[derive(Trace)]
pub(crate) struct CloseWatcher {
    event_target: CppEventTarget,
    realm: Gc<Realm>,
    /// The window of the internal close watcher, this's relevant global object.
    window: CppWindow,
    /// The id of the internal close watcher in the close watcher manager of the window, which the constructor sets.
    /// https://html.spec.whatwg.org/multipage/interaction.html#internal-close-watcher
    #[gc(untraced)]
    internal_close_watcher: Cell<Option<CloseWatcherId>>,
}

impl Wrappable for CloseWatcher {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for CloseWatcher {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

/// Registers how libweb_rust fires the cancel and close events at a CloseWatcher object, which each agent does as it
/// starts.
pub(crate) fn register() {
    register_close_watcher_script_ops(CloseWatcherScriptOps {
        fire_cancel_event,
        fire_close_event,
    });
}

/// Fires an event named cancel at `object`, a CloseWatcher object, with the cancelable attribute initialized to
/// `cancelable`, and answers the result.
fn fire_cancel_event(object: InterfaceObjectRef, cancelable: bool) -> bool {
    let object = interface_cell(&object).object::<CloseWatcher>();
    object
        .event_target
        .dispatch_event(Event::create(object.realm, "cancel", false, cancelable, false))
}

/// Fires an event named close at `object`, a CloseWatcher object.
fn fire_close_event(object: InterfaceObjectRef) {
    let object = interface_cell(&object).object::<CloseWatcher>();
    object
        .event_target
        .dispatch_event(Event::create(object.realm, "close", false, false, false));
}

fn close_watcher_exception(exception: CloseWatcherException) -> crate::bindings::Exception {
    let message = match exception {
        CloseWatcherException::NavigableDestroyed => "The iframe has been detached",
        CloseWatcherException::DocumentNotFullyActive => "The document is not fully active.",
    };
    dom_exception("InvalidStateError", message)
}

impl CloseWatcher {
    // https://html.spec.whatwg.org/multipage/interaction.html#dom-closewatcher
    pub(crate) fn construct(cx: &BrandedCallContext<'_>, options: CloseWatcherOptions) -> WebIdlResult<Ref<Self>> {
        let vm = cx.vm();
        let realm = cx.realm();
        let window = window_from_global_object(realm.global_object()).expect("CloseWatcher is exposed only in windows");
        let this = allocate(vm, |_| Self {
            event_target: CppEventTarget::new(),
            realm,
            window,
            internal_close_watcher: Cell::new(None),
        });
        this.event_target.set_owner(this);

        // 1. If this's relevant global object's associated Document is not fully active, then throw an
        //    "InvalidStateError" DOMException.
        // 2. Let closeWatcher be the result of establishing a close watcher given this's relevant global object, with:
        //    - cancelAction given canPreventClose being to return the result of firing an event named cancel at this,
        //      with the cancelable attribute initialized to canPreventClose.
        //    - closeAction being to fire an event named close at this.
        //    - getEnabledState being to return true.
        let close_watcher =
            dom_bindings::close_watcher_establish(cx, this.window.event_target_cell(), interface_object_ref(this))
                .map_err(close_watcher_exception)?;

        // 3. If options["signal"] exists, then:
        if let Some(signal) = options.signal {
            // 1. If options["signal"] is aborted, then destroy closeWatcher.
            if signal.aborted() {
                dom_bindings::close_watcher_destroy(cx, this.window.event_target_cell(), close_watcher);
            }

            // 2. Add the following steps to options["signal"]:
            // 1. Destroy closeWatcher.
            // NB: These are destroy_for_aborted_signal(). The window's close watcher manager holds this for as long as
            //     closeWatcher is active, so a signal that outlives it has nothing left to destroy.
            AbortSignal::add_abort_algorithm(
                signal,
                vm,
                AbortAlgorithm::DestroyCloseWatcher(GcWeak::new(vm.heap(), this)),
            );
        }

        // 4. Set this's internal close watcher to closeWatcher.
        this.internal_close_watcher.set(Some(close_watcher));
        Ok(this)
    }

    /// The steps that the constructor adds to its signal,
    /// https://html.spec.whatwg.org/multipage/interaction.html#dom-closewatcher
    pub(crate) fn destroy_for_aborted_signal(&self, vm: &Vm) {
        // 1. Destroy closeWatcher.
        // NB: The signal runs its abort algorithms only after the constructor returns, once this's internal close
        //     watcher is set.
        dom_bindings::close_watcher_destroy(
            on_main_thread(vm),
            self.window.event_target_cell(),
            self.internal_close_watcher(),
        );
    }

    fn internal_close_watcher(&self) -> CloseWatcherId {
        self.internal_close_watcher
            .get()
            .expect("the constructor sets the internal close watcher")
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#dom-closewatcher-requestclose
    pub(crate) fn request_close(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // The requestClose() method steps are to request to close this's internal close watcher with false.
        dom_bindings::close_watcher_request_close(cx, self.window.event_target_cell(), self.internal_close_watcher());
        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#dom-closewatcher-close
    pub(crate) fn close(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // The close() method steps are to close this's internal close watcher.
        dom_bindings::close_watcher_close(cx, self.window.event_target_cell(), self.internal_close_watcher());
        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#dom-closewatcher-destroy
    pub(crate) fn destroy(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // The destroy() method steps are to destroy this's internal close watcher.
        dom_bindings::close_watcher_destroy(cx, self.window.event_target_cell(), self.internal_close_watcher());
        Ok(())
    }
}
