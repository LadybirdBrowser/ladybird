/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ResizeObserver, https://drafts.csswg.org/resize-observer-1/#resize-observer-interface

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use std::rc::Rc;

use libjs_rust::api::{MarkedVec, Trace, Value, Vm};
use libweb_rust::dom::node_class::NodeClassId;

use super::document_resize_observers::{register_resize_observer, unregister_resize_observer};
use super::element_registrations;
use super::resize_observation::ResizeObservation;
use super::resize_observer_entry::ResizeObserverEntry;
use crate::bindings::callback::CallbackFunction;
use crate::bindings::conversions::{CppInterface, ToJs, sequence_to_js};
use crate::bindings::cpp_cell::{CppCell, WeakCppCell};
use crate::bindings::dom_node::DomNode;
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::interface::{Ref, Wrappable, wrap};
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::document::{CppDocument, WeakCppDocument};

unsafe extern "C" {
    /// The serial number of the first rendering update that gathers the resize observations that are made now.
    fn web_resize_observer_first_rendering_update_to_gather(document: *mut c_void) -> u64;
    /// Makes the document's next rendering update run, and requests a frame for it.
    fn web_resize_observer_request_rendering_update(document: *mut c_void);
}

// https://drafts.csswg.org/resize-observer-1/#enumdef-resizeobserverboxoptions
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
#[allow(
    clippy::enum_variant_names,
    reason = "the variants are named after the values of the enumeration"
)]
pub(crate) enum ResizeObserverBoxOptions {
    BorderBox,
    ContentBox,
    DevicePixelContentBox,
}

// https://drafts.csswg.org/resize-observer-1/#dictdef-resizeobserveroptions
#[derive(Clone, Copy)]
pub(crate) struct ResizeObserverOptions {
    pub(crate) r#box: ResizeObserverBoxOptions,
}

impl Default for ResizeObserverOptions {
    fn default() -> Self {
        Self {
            r#box: ResizeObserverBoxOptions::ContentBox,
        }
    }
}

pub(crate) type Observations = RefCell<Vec<Rc<ResizeObservation>>>;

// https://drafts.csswg.org/resize-observer-1/#resize-observer-interface
#[derive(Trace)]
pub(crate) struct ResizeObserver {
    callback: CallbackFunction,
    #[gc(untraced = "an observation references its target weakly")]
    observation_targets: Observations,
    #[gc(untraced = "an observation references its target weakly")]
    active_targets: Observations,
    #[gc(untraced = "an observation references its target weakly")]
    skipped_targets: Observations,

    // AD-HOC: This is the document where we've registered the observer.
    #[gc(untraced = "a weak reference holds no cell")]
    document: RefCell<Option<WeakCppDocument>>,
    #[gc(untraced)]
    is_registered: Cell<bool>,
}

impl Wrappable for ResizeObserver {}

fn element_of(target: CppInterface) -> CppCell {
    let element = DomNode::of_wrapper(&target.wrapper(), NodeClassId::Element)
        .expect("the bindings converted the value to an Element");
    // SAFETY: The wrapper keeps the element alive.
    unsafe { CppCell::from_raw(core::ptr::from_ref(element.cell()).cast_mut().cast()) }
}

impl ResizeObserver {
    // https://drafts.csswg.org/resize-observer/#dom-resizeobserver-resizeobserver
    pub(crate) fn construct(cx: &mut CallContext, callback: CallbackFunction) -> WebIdlResult<Self> {
        let window =
            window_from_global_object(cx.realm().global_object()).expect("ResizeObserver is exposed to Window");
        let document = window.associated_document();
        Ok(Self {
            callback,
            observation_targets: RefCell::default(),
            active_targets: RefCell::default(),
            skipped_targets: RefCell::default(),
            document: RefCell::new(Some(document.downgrade(cx.vm()))),
            is_registered: Cell::new(false),
        })
    }

    fn document(&self) -> Option<CppDocument> {
        self.document.borrow().as_ref().and_then(WeakCppDocument::get)
    }

    pub(crate) fn observation_targets(&self) -> &Observations {
        &self.observation_targets
    }

    pub(crate) fn active_targets(&self) -> &Observations {
        &self.active_targets
    }

    pub(crate) fn skipped_targets(&self) -> &Observations {
        &self.skipped_targets
    }

    pub(crate) fn is_registered(&self) -> bool {
        self.is_registered.get()
    }

    pub(crate) fn set_is_registered(&self, is_registered: bool) {
        self.is_registered.set(is_registered);
    }

    // https://drafts.csswg.org/resize-observer-1/#dom-resizeobserver-observe
    pub(crate) fn observe(
        this: &Ref<Self>,
        cx: &mut CallContext,
        target: CppInterface,
        options: ResizeObserverOptions,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();
        let target = element_of(target);

        // 1. If target is in [[observationTargets]] slot, call unobserve() with argument target.
        let observed_box = this
            .observation_targets
            .borrow()
            .iter()
            .find(|observation| observation.is_target(target.as_ptr()))
            .map(|observation| observation.observed_box());
        if let Some(observed_box) = observed_box {
            // INTEROP: Other engines keep an observation of the same box as it is. Replacing it would forget the size it
            //          last reported, and notify the observer again about a size that has not changed, so a page that
            //          re-observes its targets from its callback would be notified on every frame.
            //          https://github.com/web-platform-tests/wpt/issues/30708
            if observed_box == options.r#box {
                return Ok(());
            }
            Self::unobserve_element(this, vm, &target);
        }

        // 2. Let observedBox be the value of the box dictionary member of options.
        let observed_box = options.r#box;

        // NB: The observer of a document that was destroyed never fires again, so it observes nothing.
        let Some(document) = this.document() else {
            return Ok(());
        };

        // 3. Let resizeObservation be new ResizeObservation(target, observedBox).
        let resize_observation = ResizeObservation::new(WeakCppCell::new(vm, &target), observed_box);
        // SAFETY: The Document is live.
        resize_observation.set_first_rendering_update_to_gather(unsafe {
            web_resize_observer_first_rendering_update_to_gather(document.as_ptr())
        });

        // 4. Add the resizeObservation to the [[observationTargets]] slot.
        this.observation_targets.borrow_mut().push(Rc::new(resize_observation));
        element_registrations::register_resize_observer(vm, &target, *this);

        register_resize_observer(vm, &document, *this);
        this.is_registered.set(true);

        // SAFETY: The Document is live.
        unsafe { web_resize_observer_request_rendering_update(document.as_ptr()) };
        Ok(())
    }

    // https://drafts.csswg.org/resize-observer-1/#dom-resizeobserver-unobserve
    pub(crate) fn unobserve(this: &Ref<Self>, cx: &mut CallContext, target: CppInterface) -> WebIdlResult<()> {
        Self::unobserve_element(this, cx.vm(), &element_of(target));
        Ok(())
    }

    fn unobserve_element(this: &Ref<Self>, vm: &Vm, target: &CppCell) {
        // 1. Let observation be ResizeObservation in [[observationTargets]] whose target slot is target.
        let mut observation_targets = this.observation_targets.borrow_mut();
        let index = observation_targets
            .iter()
            .position(|observation| observation.is_target(target.as_ptr()));

        // 2. If observation is not found, return.
        let Some(index) = index else {
            return;
        };

        // 3. Remove observation from [[observationTargets]].
        observation_targets.remove(index);
        drop(observation_targets);
        element_registrations::unregister_resize_observer(vm, target, *this);

        Self::unregister_observer_if_needed(this);
    }

    // https://drafts.csswg.org/resize-observer-1/#dom-resizeobserver-disconnect
    pub(crate) fn disconnect(this: &Ref<Self>, cx: &mut CallContext) -> WebIdlResult<()> {
        Self::disconnect_observer(this, cx.vm());
        Ok(())
    }

    fn disconnect_observer(this: &Ref<Self>, vm: &Vm) {
        // 1. Clear the [[observationTargets]] list.
        let observation_targets = core::mem::take(&mut *this.observation_targets.borrow_mut());
        for observation in &observation_targets {
            if let Some(target) = observation.target() {
                element_registrations::unregister_resize_observer(vm, &target, *this);
            }
        }

        // 2. Clear the [[activeTargets]] list.
        this.active_targets.borrow_mut().clear();

        Self::unregister_observer_if_needed(this);
    }

    pub(crate) fn document_was_destroyed(this: &Ref<Self>, vm: &Vm) {
        this.is_registered.set(false);
        *this.document.borrow_mut() = None;

        // NB: The observer never fires again, so targets in other documents must stop keeping it alive.
        Self::disconnect_observer(this, vm);
    }

    /// Removes the observations whose targets are gone, and says whether the observer has no observations left.
    pub(crate) fn remove_dead_observations(&self) -> bool {
        self.observation_targets
            .borrow_mut()
            .retain(|observation| observation.has_target());
        self.active_targets
            .borrow_mut()
            .retain(|observation| observation.has_target());
        self.skipped_targets
            .borrow_mut()
            .retain(|observation| observation.has_target());
        self.observation_targets.borrow().is_empty()
    }

    fn unregister_observer_if_needed(this: &Ref<Self>) {
        if !this.observation_targets.borrow().is_empty() {
            return;
        }
        if let Some(document) = this.document()
            && this.is_registered.get()
        {
            unregister_resize_observer(&document, *this);
            this.is_registered.set(false);
        }
    }

    // https://drafts.csswg.org/resize-observer-1/#resize-observer-callback
    pub(crate) fn invoke_callback(this: Ref<Self>, vm: &Vm, entries: &MarkedVec<'_, Ref<ResizeObserverEntry>>) {
        let cx = &CallContext::new(vm, this.callback.callback_context_realm());
        let Ok(wrapped_entries) = sequence_to_js(cx, entries.to_vec(), |entry| entry.to_js(cx)) else {
            unreachable!("creating an array of wrappers throws nothing");
        };
        let wrapped_observer = Value::from_object(wrap(cx, this));
        this.callback
            .invoke_with_this_and_report(vm, wrapped_observer, &[wrapped_entries, wrapped_observer]);
    }
}
