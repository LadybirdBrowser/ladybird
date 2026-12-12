/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The resize observers of a document, [[resizeObservers]], and the steps of the rendering update that gather and
//! broadcast their observations.

use crate::bindings::world::on_main_thread;
use core::ffi::c_void;
use core::ptr::NonNull;
use libweb_rust::dom::bindings::OnMainThread;

use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcWeak, MarkedVec, Trace, Vm};

use super::resize_observation::calculate_depth_for_node;
use super::resize_observer::{ResizeObserver, ResizeObserverBoxOptions};
use super::resize_observer_entry::ResizeObserverEntry;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{Ref, Wrapped};
use crate::dom::document::CppDocument;

unsafe extern "C" {
    /// The resize observers of the document, see below, or null.
    fn web_dom_document_resize_observers(document: *mut c_void) -> *mut c_void;
    /// Makes the document hold its resize observers, a cell of the class below.
    fn web_dom_document_set_resize_observers(document: *mut c_void, observers: *mut c_void);
}

type WeakResizeObserver = GcWeak<EmbedderCell<Wrapped<ResizeObserver>>>;

/// The resize observers of a document, [[resizeObservers]], as references that do not keep them alive: the targets of
/// an observer do that. The document holds this cell.
#[derive(Trace)]
pub(crate) struct DocumentResizeObservers {
    #[gc(untraced = "the references are weak")]
    observers: core::cell::RefCell<Vec<WeakResizeObserver>>,
}

static DOCUMENT_RESIZE_OBSERVERS_CLASS: EmbedderClass<DocumentResizeObservers> =
    EmbedderClass::new("DocumentResizeObservers");

impl EmbedderValue for DocumentResizeObservers {
    const CLASS: &'static EmbedderClass<Self> = &DOCUMENT_RESIZE_OBSERVERS_CLASS;
}

type DocumentResizeObserversRef = Gc<EmbedderCell<DocumentResizeObservers>>;

fn resize_observers_of(document: &CppDocument) -> Option<DocumentResizeObserversRef> {
    // SAFETY: The Document is live.
    let observers = unsafe { web_dom_document_resize_observers(document.as_ptr()) };
    // SAFETY: The document holds a live cell of the class, or none.
    NonNull::new(observers.cast()).map(|observers| unsafe { Gc::from_non_null(observers) })
}

pub(super) fn register_resize_observer(vm: &Vm, document: &CppDocument, observer: Ref<ResizeObserver>) {
    let resize_observers = resize_observers_of(document).unwrap_or_else(|| {
        let resize_observers = DOCUMENT_RESIZE_OBSERVERS_CLASS.allocate(vm, |_| DocumentResizeObservers {
            observers: core::cell::RefCell::default(),
        });
        // SAFETY: The Document is live, and the observers a live cell of the class.
        unsafe { web_dom_document_set_resize_observers(document.as_ptr(), resize_observers.as_ptr().cast()) };
        resize_observers
    });
    let mut observers = resize_observers.observers.borrow_mut();
    // NB: Drop the references to the observers that are gone, which a document that is not rendered never gathers.
    observers.retain(|registered| registered.get().is_some());
    if !observers.iter().any(|registered| registered.get() == Some(observer)) {
        observers.push(GcWeak::new(vm.heap(), observer));
    }
}

pub(super) fn unregister_resize_observer(document: &CppDocument, observer: Ref<ResizeObserver>) {
    let Some(resize_observers) = resize_observers_of(document) else {
        return;
    };
    resize_observers
        .observers
        .borrow_mut()
        .retain(|registered| registered.get().is_some_and(|registered| registered != observer));
}

/// The cell of the document's resize observers that C++ lends an export.
///
/// # Safety
///
/// `observers` must be a live cell of the class, which stays live for the call.
unsafe fn observers_from_abi(observers: *mut c_void) -> DocumentResizeObserversRef {
    // SAFETY: Guaranteed by the caller.
    unsafe { Gc::from_non_null(NonNull::new(observers.cast()).expect("C++ passes the resize observers")) }
}

impl DocumentResizeObservers {
    /// The live observers, rooted for steps that can run script, which can change the list.
    fn live_observers<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, Ref<ResizeObserver>> {
        let resize_observers = MarkedVec::new(vm);
        for observer in self.observers.borrow().iter() {
            if let Some(observer) = observer.get() {
                resize_observers.push(observer);
            }
        }
        resize_observers
    }

    // https://drafts.csswg.org/resize-observer-1/#gather-active-observations-h
    /// Says whether the document has resize observers left.
    fn gather_active_observations_at_depth(
        &self,
        cx: impl OnMainThread,
        depth: usize,
        rendering_update_serial: u64,
    ) -> bool {
        // NB: Removing the observations whose targets are gone can unregister an observer, which is done for all of them
        //     first, so the list does not change while the observations are gathered, which runs no script.
        self.observers.borrow_mut().retain(|observer| {
            let Some(observer) = observer.get() else {
                return false;
            };
            if observer.remove_dead_observations() && observer.is_registered() {
                observer.set_is_registered(false);
                observer.active_targets().borrow_mut().clear();
                observer.skipped_targets().borrow_mut().clear();
                return false;
            }
            true
        });

        // 1. Let depth be the depth passed in.

        // 2. For each observer in [[resizeObservers]] run these steps:
        for observer in self.observers.borrow().iter() {
            let Some(observer) = observer.get() else {
                continue;
            };

            // 1. Clear observer’s [[activeTargets]], and [[skippedTargets]].
            let mut active_targets = observer.active_targets().borrow_mut();
            let mut skipped_targets = observer.skipped_targets().borrow_mut();
            active_targets.clear();
            skipped_targets.clear();

            // 2. For each observation in observer.[[observationTargets]] run this step:
            for observation in observer.observation_targets().borrow().iter() {
                // NB: An observation made beside a rendering update in flight is gathered by the rendering updates after it.
                if observation.first_rendering_update_to_gather() > rendering_update_serial {
                    continue;
                }

                // 1. If observation.isActive() is true
                if observation.is_active(cx) {
                    let target = observation.target().expect("an active observation has a target");

                    // 1. Let targetDepth be result of calculate depth for node for observation.target.
                    let target_depth = calculate_depth_for_node(&target, cx);

                    // 2. If targetDepth is greater than depth then add observation to [[activeTargets]].
                    if target_depth > depth {
                        active_targets.push(observation.clone());
                    } else {
                        // 3. Else add observation to [[skippedTargets]].
                        skipped_targets.push(observation.clone());
                    }
                }
            }
        }

        !self.observers.borrow().is_empty()
    }

    // https://drafts.csswg.org/resize-observer-1/#broadcast-active-resize-observations
    fn broadcast_active_resize_observations(&self, vm: &Vm) -> usize {
        // 1. Let shallowestTargetDepth be ∞
        let mut shallowest_target_depth = usize::MAX;

        // 2. For each observer in document.[[resizeObservers]] run these steps:

        // NOTE: We make a copy of the resize observers list to avoid modifying it while iterating.
        let resize_observers = self.live_observers(vm);

        // Keep all gathered targets alive while resize observer callbacks run.
        let active_targets: MarkedVec<'_, CppCell> = MarkedVec::new(vm);
        for index in 0..resize_observers.len() {
            let observer = resize_observers.get(index).expect("the index is in bounds");
            for observation in observer.active_targets().borrow().iter() {
                if let Some(target) = observation.target() {
                    active_targets.push(target);
                }
            }
        }

        for index in 0..resize_observers.len() {
            let observer = resize_observers.get(index).expect("the index is in bounds");
            // 1. If observer.[[activeTargets]] slot is empty, continue.
            if observer.active_targets().borrow().is_empty() {
                continue;
            }

            // 2. Let entries be an empty list of ResizeObserverEntryies.
            let entries: MarkedVec<'_, Ref<ResizeObserverEntry>> = MarkedVec::new(vm);

            // 3. For each observation in [[activeTargets]] perform these steps:
            for observation in observer.active_targets().borrow().iter() {
                let Some(target) = observation.target() else {
                    continue;
                };

                // 1. Let entry be the result of running create and populate a ResizeObserverEntry given observation.target.
                let entry = ResizeObserverEntry::create_and_populate(vm, target.clone());

                // 2. Add entry to entries.
                entries.push(entry);

                // 3. Set observation.lastReportedSizes to matching entry sizes.
                let matching_size = match observation.observed_box() {
                    // Matching sizes are entry.borderBoxSize if observation.observedBox is "border-box"
                    ResizeObserverBoxOptions::BorderBox => entry.border_box_size_value(),
                    // Matching sizes are entry.contentBoxSize if observation.observedBox is "content-box"
                    ResizeObserverBoxOptions::ContentBox => entry.content_box_size_value(),
                    // Matching sizes are entry.devicePixelContentBoxSize if observation.observedBox is "device-pixel-content-box"
                    ResizeObserverBoxOptions::DevicePixelContentBox => entry.device_pixel_content_box_size_value(),
                };
                observation.set_last_reported_size(matching_size);

                // 4. Set targetDepth to the result of calculate depth for node for observation.target.
                let target_depth = calculate_depth_for_node(&target, on_main_thread(vm));

                // 5. Set shallowestTargetDepth to targetDepth if targetDepth < shallowestTargetDepth
                if target_depth < shallowest_target_depth {
                    shallowest_target_depth = target_depth;
                }
            }

            if entries.is_empty() {
                observer.active_targets().borrow_mut().clear();
                continue;
            }

            // 4. Invoke observer.[[callback]] with entries.
            ResizeObserver::invoke_callback(observer, vm, &entries);

            // 5. Clear observer.[[activeTargets]].
            observer.active_targets().borrow_mut().clear();
        }

        drop(active_targets);
        shallowest_target_depth
    }

    // https://drafts.csswg.org/resize-observer-1/#has-active-observations-h
    fn has_active_observations(&self) -> bool {
        // 1. For each observer in [[resizeObservers]] run this step:
        // 1. If observer.[[activeTargets]] is not empty, return true.
        // 2. Return false.
        self.observers.borrow().iter().any(|observer| {
            observer
                .get()
                .is_some_and(|observer| !observer.active_targets().borrow().is_empty())
        })
    }

    // https://drafts.csswg.org/resize-observer-1/#has-skipped-observations-h
    fn has_skipped_observations(&self) -> bool {
        // 1. For each observer in [[resizeObservers]] run this step:
        // 1. If observer.[[skippedTargets]] is not empty, return true.
        // 2. Return false.
        self.observers.borrow().iter().any(|observer| {
            observer
                .get()
                .is_some_and(|observer| !observer.skipped_targets().borrow().is_empty())
        })
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_document_resize_observers_is_empty(observers: *mut c_void) -> bool {
    // SAFETY: The document lends its live resize observers.
    !unsafe { observers_from_abi(observers) }
        .observers
        .borrow()
        .iter()
        .any(|observer| observer.get().is_some())
}

/// Gathers the active observations, and says whether the document has resize observers left. A document that has none
/// lets go of the cell, so that its rendering updates make no call here.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_document_resize_observers_gather_active_observations_at_depth(
    observers: *mut c_void,
    depth: usize,
    rendering_update_serial: u64,
) -> bool {
    // SAFETY: The document lends its live resize observers.
    unsafe { observers_from_abi(observers) }.gather_active_observations_at_depth(
        on_main_thread(Vm::of_this_thread()),
        depth,
        rendering_update_serial,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_document_resize_observers_has_active_observations(observers: *mut c_void) -> bool {
    // SAFETY: The document lends its live resize observers.
    unsafe { observers_from_abi(observers) }.has_active_observations()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_document_resize_observers_has_skipped_observations(observers: *mut c_void) -> bool {
    // SAFETY: The document lends its live resize observers.
    unsafe { observers_from_abi(observers) }.has_skipped_observations()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_document_resize_observers_broadcast_active_observations(observers: *mut c_void) -> usize {
    let vm = Vm::of_this_thread();
    // SAFETY: The document lends its live resize observers.
    unsafe { observers_from_abi(observers) }.broadcast_active_resize_observations(vm)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_document_resize_observers_document_was_destroyed(observers: *mut c_void) {
    let vm = Vm::of_this_thread();
    // SAFETY: The document lends its live resize observers.
    let resize_observers = unsafe { observers_from_abi(observers) };
    let observers = resize_observers.live_observers(vm);
    for index in 0..observers.len() {
        let observer = observers.get(index).expect("the index is in bounds");
        ResizeObserver::document_was_destroyed(&observer, vm);
    }
    resize_observers.observers.borrow_mut().clear();
}
