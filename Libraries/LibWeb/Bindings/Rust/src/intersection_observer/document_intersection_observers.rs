/*
 * Copyright (c) 2021, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The intersection observers of a document, the steps of the rendering update that update their observations, and
//! the task that notifies them.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, GcWeak, MarkedVec, Trace, Vm};

use super::intersection_observer::{IntersectionObserver, ObserverView};
use super::intersection_observer_entry::IntersectionObserverEntry;
use crate::bindings::callback::CallbackFunction;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{InterfaceCell, Ref, Wrapped, allocate, cell_into_abi};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::dom::document::CppDocument;
use crate::geometry::dom_rect_read_only::DOMRectReadOnly;

unsafe extern "C" {
    /// The intersection observers of the document, see below, or null.
    fn web_dom_document_intersection_observers(document: *mut c_void) -> *mut c_void;
    /// Makes the document hold its intersection observers, a cell of the class below.
    fn web_dom_document_set_intersection_observers(document: *mut c_void, observers: *mut c_void);
    /// The relevant settings object of the document's Window, or null if it has none.
    fn web_intersection_observer_document_settings_object(document: *mut c_void) -> *mut c_void;
    /// Computes the root intersection rectangle of the observer, and the geometry of each of the targets, with the
    /// visual animations sampled at the time. Says false if the document of the intersection root has no paint state,
    /// which skips the observer. See IntersectionObserver/IntersectionObserver.cpp.
    fn web_intersection_observer_compute_geometry(
        observer: *const ObserverView,
        visual_animation_sample_time: *const c_void,
        targets: *mut TargetGeometry,
        target_count: usize,
        root_bounds: *mut Rect,
    ) -> bool;
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// The geometry of a target that the C++ hook computes, steps 2 to 10 of the update.
#[repr(C)]
struct TargetGeometry {
    /// The Element, which the scratch list of the document's observers keeps alive.
    target: *mut c_void,
    target_rect: Rect,
    intersection_rect: Rect,
    intersection_ratio: f64,
    /// Whether the target's document has no paint state, which skips the target.
    skipped: bool,
    /// Whether steps 4 to 10 ran, which they do not when steps 2 and 3 skip to step 11.
    computed: bool,
    /// Whether what is left of the target after the clips of its ancestors intersects rootBounds.
    intersects: bool,
    /// The index of the target in [[ObservationTargets]], which the hook does not read.
    observation_index: usize,
}

type WeakIntersectionObserver = GcWeak<EmbedderCell<Wrapped<IntersectionObserver>>>;

/// The intersection observers whose root is in the DOM tree of a document, as references that do not keep them
/// alive: their targets do that. The document holds this cell.
#[derive(Trace)]
pub(crate) struct DocumentIntersectionObservers {
    // NOTE: Not in the spec per se, but Document must be able to access all IntersectionObservers whose root is in the document.
    #[gc(untraced = "the references are weak")]
    observers: RefCell<Vec<WeakIntersectionObserver>>,

    // https://www.w3.org/TR/intersection-observer/#document-intersectionobservertaskqueued
    // Each document has an IntersectionObserverTaskQueued flag which is initialized to false.
    #[gc(untraced)]
    intersection_observer_task_queued: Cell<bool>,

    // NB: The update reuses these lists, so that an update in which nothing changed allocates nothing. The observers
    //     and the targets of the observer whose geometry is computed are kept alive in them for the update.
    scratch_observers: GcRefCell<Vec<Ref<IntersectionObserver>>>,
    scratch_targets: GcRefCell<Vec<CppCell>>,
    #[gc(untraced = "the targets are kept alive in scratch_targets")]
    scratch_geometry: RefCell<Vec<TargetGeometry>>,
}

static DOCUMENT_INTERSECTION_OBSERVERS_CLASS: EmbedderClass<DocumentIntersectionObservers> =
    EmbedderClass::new("DocumentIntersectionObservers");

impl EmbedderValue for DocumentIntersectionObservers {
    const CLASS: &'static EmbedderClass<Self> = &DOCUMENT_INTERSECTION_OBSERVERS_CLASS;
}

type DocumentIntersectionObserversRef = Gc<EmbedderCell<DocumentIntersectionObservers>>;

fn intersection_observers_of(document: &CppDocument) -> Option<DocumentIntersectionObserversRef> {
    // SAFETY: The Document is live.
    let observers = unsafe { web_dom_document_intersection_observers(document.as_ptr()) };
    // SAFETY: The document holds a live cell of the class, or none.
    NonNull::new(observers.cast()).map(|observers| unsafe { Gc::from_non_null(observers) })
}

pub(super) fn register_intersection_observer(vm: &Vm, document: &CppDocument, observer: Ref<IntersectionObserver>) {
    let intersection_observers = intersection_observers_of(document).unwrap_or_else(|| {
        let intersection_observers =
            DOCUMENT_INTERSECTION_OBSERVERS_CLASS.allocate(vm, |_| DocumentIntersectionObservers {
                observers: RefCell::default(),
                intersection_observer_task_queued: Cell::new(false),
                scratch_observers: GcRefCell::default(),
                scratch_targets: GcRefCell::default(),
                scratch_geometry: RefCell::default(),
            });
        // SAFETY: The Document is live, and the observers a live cell of the class.
        unsafe {
            web_dom_document_set_intersection_observers(document.as_ptr(), intersection_observers.as_ptr().cast());
        }
        intersection_observers
    });
    let mut observers = intersection_observers.observers.borrow_mut();
    // NB: Drop the references to the observers that are gone, as a weak set does. Doing so only when the list is
    //     about to grow keeps registering an observer cheap.
    if observers.len() == observers.capacity() {
        observers.retain(|registered| registered.get().is_some());
    }
    observers.push(GcWeak::new(vm.heap(), observer));
}

/// The cell of the document's intersection observers that C++ lends an export.
///
/// # Safety
///
/// `observers` must be a live cell of the class, which stays live for the call.
unsafe fn observers_from_abi(observers: *mut c_void) -> DocumentIntersectionObserversRef {
    // SAFETY: Guaranteed by the caller.
    unsafe { Gc::from_non_null(NonNull::new(observers.cast()).expect("C++ passes the intersection observers")) }
}

fn dom_rect(vm: &Vm, rect: Rect) -> Ref<DOMRectReadOnly> {
    allocate(vm, |_| DOMRectReadOnly::new(rect.x, rect.y, rect.width, rect.height))
}

impl DocumentIntersectionObservers {
    fn has_observers(&self) -> bool {
        self.observers.borrow().iter().any(|observer| observer.get().is_some())
    }

    fn has_observation_targets(&self) -> bool {
        self.observers.borrow().iter().any(|observer| {
            observer
                .get()
                .is_some_and(|observer| !observer.observation_targets().borrow().is_empty())
        })
    }

    // https://www.w3.org/TR/intersection-observer/#queue-an-intersection-observer-task
    fn queue_intersection_observer_task(&self, vm: &Vm, document: &CppDocument) {
        // SAFETY: The Document is live.
        let settings_object = unsafe { web_intersection_observer_document_settings_object(document.as_ptr()) };
        if settings_object.is_null() {
            return;
        }
        // SAFETY: The hook returns a live settings object.
        let global = unsafe { CppEnvironmentSettingsObject::from_raw(settings_object) }.global_object();

        // 1. If document’s IntersectionObserverTaskQueued flag is set to true, return.
        if self.intersection_observer_task_queued.get() {
            return;
        }

        // 2. Set document’s IntersectionObserverTaskQueued flag to true.
        self.intersection_observer_task_queued.set(true);

        // 3. Queue a task on the IntersectionObserver task source associated with the document's event loop to notify intersection observers.
        queue_a_global_task(
            vm,
            global,
            TaskSource::IntersectionObserver,
            document.clone(),
            notify_intersection_observers,
        );
    }

    // https://www.w3.org/TR/intersection-observer/#queue-an-intersectionobserverentry
    #[allow(clippy::too_many_arguments, reason = "the algorithm takes these arguments")]
    fn queue_an_intersection_observer_entry(
        &self,
        vm: &Vm,
        document: &CppDocument,
        observer: Ref<IntersectionObserver>,
        time: f64,
        root_bounds: Rect,
        bounding_client_rect: Rect,
        intersection_rect: Rect,
        is_intersecting: bool,
        intersection_ratio: f64,
        target: CppCell,
    ) {
        // 1. Construct an IntersectionObserverEntry, passing in time, rootBounds, boundingClientRect, intersectionRect, isIntersecting, and target.
        let root_bounds = dom_rect(vm, root_bounds);
        let bounding_client_rect = dom_rect(vm, bounding_client_rect);
        let intersection_rect = dom_rect(vm, intersection_rect);
        let entry = allocate(vm, |_| {
            IntersectionObserverEntry::new(
                time,
                Some(root_bounds),
                bounding_client_rect,
                intersection_rect,
                is_intersecting,
                intersection_ratio,
                target,
            )
        });

        // 2. Append it to observer’s internal [[QueuedEntries]] slot.
        observer.queue_entry(vm, entry);

        // 3. Queue an intersection observer task for document.
        self.queue_intersection_observer_task(vm, document);
    }

    // https://www.w3.org/TR/intersection-observer/#run-the-update-intersection-observations-steps
    /// Says whether the document still needs the cell: it has intersection observers, or a task that notifies them is
    /// queued.
    fn run_the_update_intersection_observations_steps(
        &self,
        vm: &Vm,
        document: &CppDocument,
        time: f64,
        visual_animation_sample_time: *const c_void,
    ) -> bool {
        // 1. Let observer list be a list of all IntersectionObservers whose root is in the DOM tree of document.
        //    For the top-level browsing context, this includes implicit root observers.
        // 2. For each observer in observer list:

        // NOTE: We make a copy of the intersection observers list to avoid modifying it while iterating.
        {
            let mut scratch_observers = self.scratch_observers.borrow_mut(vm);
            scratch_observers.clear();
            self.observers.borrow_mut().retain(|observer| {
                let Some(observer) = observer.get() else {
                    return false;
                };
                scratch_observers.push(observer);
                true
            });
        }

        let observer_count = self.scratch_observers.borrow().len();
        for observer_index in 0..observer_count {
            let observer = self.scratch_observers.borrow()[observer_index];
            self.update_observations_of(vm, document, observer, time, visual_animation_sample_time);
        }

        self.scratch_observers.borrow_mut(vm).clear();

        !self.observers.borrow().is_empty() || self.intersection_observer_task_queued.get()
    }

    fn update_observations_of(
        &self,
        vm: &Vm,
        document: &CppDocument,
        observer: Ref<IntersectionObserver>,
        time: f64,
        visual_animation_sample_time: *const c_void,
    ) {
        observer.remove_dead_observation_targets();

        let mut geometry = self.scratch_geometry.borrow_mut();
        geometry.clear();
        {
            let mut scratch_targets = self.scratch_targets.borrow_mut(vm);
            scratch_targets.clear();
            for (index, observed_target) in observer.observation_targets().borrow().iter().enumerate() {
                let Some(target) = observed_target.target.get() else {
                    continue;
                };
                geometry.push(TargetGeometry {
                    target: target.as_ptr(),
                    target_rect: Rect::default(),
                    intersection_rect: Rect::default(),
                    intersection_ratio: 0.0,
                    skipped: false,
                    computed: false,
                    intersects: false,
                    observation_index: index,
                });
                scratch_targets.push(target);
            }
        }

        // NB: An observer with no targets has nothing to update.
        if geometry.is_empty() {
            return;
        }

        // 1. Let rootBounds be observer’s root intersection rectangle.
        // NB: The C++ hook computes it, and steps 2 to 10 for each target, which read from layout.
        let view = observer.view();
        let mut root_bounds = Rect::default();
        // SAFETY: The view, the geometry and the root bounds outlive the call, and the targets are kept alive in the
        //         scratch list.
        let has_paint_state = unsafe {
            web_intersection_observer_compute_geometry(
                &raw const view,
                visual_animation_sample_time,
                geometry.as_mut_ptr(),
                geometry.len(),
                &raw mut root_bounds,
            )
        };
        if !has_paint_state {
            self.scratch_targets.borrow_mut(vm).clear();
            return;
        }

        // 2. For each target in observer’s internal [[ObservationTargets]] slot, processed in the same order that
        //    observe() was called on each target:
        let thresholds = observer.thresholds_list();
        for (target_index, target_geometry) in geometry.iter().enumerate() {
            let index = target_geometry.observation_index;
            if target_geometry.skipped {
                continue;
            }

            // 1. Let:
            // thresholdIndex be 0.
            let mut threshold_index = 0;

            // isIntersecting be false.
            let mut is_intersecting = false;

            // SPEC ISSUE: It doesn’t pass in intersection ratio to "queue an IntersectionObserverEntry" despite needing it.
            //             This is default 0, as isIntersecting is default false, see step 9.
            let intersection_ratio = target_geometry.intersection_ratio;

            if target_geometry.computed {
                // 10. Set thresholdIndex to the index of the first entry in observer.thresholds whose value is greater
                //     than intersectionRatio, or the length of observer.thresholds if intersectionRatio is greater than
                //     or equal to the last entry in observer.thresholds.
                // NB: Thresholds are sorted in ascending order, so we use binary search.
                if target_geometry.intersects {
                    threshold_index = thresholds.partition_point(|threshold| *threshold <= intersection_ratio);
                }

                // INTEROP: All other engines report isIntersecting as false when the intersection ratio is below the
                //          first threshold. See https://github.com/w3c/IntersectionObserver/issues/432.
                is_intersecting = threshold_index > 0;
            }

            // 11. Let intersectionObserverRegistration be the IntersectionObserverRegistration record in target’s
            //     internal [[RegisteredIntersectionObservers]] slot whose observer property is equal to observer.
            // NB: This implementation deviates from the spec's storage model. intersectionObserverRegistration here
            //     aliases the observer-side observation target state, since target's registered observers only keep
            //     the observer reference. This avoids an extra lookup through target on every update.
            let (previous_threshold_index, previous_is_intersecting) = {
                let observation_targets = observer.observation_targets().borrow();
                let intersection_observer_registration = &observation_targets[index];

                // 12. Let previousThresholdIndex be the intersectionObserverRegistration’s previousThresholdIndex property.
                // 13. Let previousIsIntersecting be the intersectionObserverRegistration’s previousIsIntersecting property.
                (
                    intersection_observer_registration.previous_threshold_index,
                    intersection_observer_registration.previous_is_intersecting,
                )
            };

            // 14. If thresholdIndex does not equal previousThresholdIndex or if isIntersecting does not equal
            //     previousIsIntersecting, queue an IntersectionObserverEntry, passing in observer, time,
            //     rootBounds, targetRect, intersectionRect, isIntersecting, and target.
            if previous_threshold_index != Some(threshold_index) || is_intersecting != previous_is_intersecting {
                // SPEC ISSUE: It doesn't pass in intersectionRatio, but it's required.
                let target = self.scratch_targets.borrow()[target_index].clone();
                self.queue_an_intersection_observer_entry(
                    vm,
                    document,
                    observer,
                    time,
                    root_bounds,
                    target_geometry.target_rect,
                    target_geometry.intersection_rect,
                    is_intersecting,
                    intersection_ratio,
                    target,
                );
            }

            let mut observation_targets = observer.observation_targets().borrow_mut();
            let intersection_observer_registration = &mut observation_targets[index];

            // 15. Assign thresholdIndex to intersectionObserverRegistration’s previousThresholdIndex property.
            intersection_observer_registration.previous_threshold_index = Some(threshold_index);

            // 16. Assign isIntersecting to intersectionObserverRegistration’s previousIsIntersecting property.
            intersection_observer_registration.previous_is_intersecting = is_intersecting;
        }

        geometry.clear();
        self.scratch_targets.borrow_mut(vm).clear();
    }
}

// https://www.w3.org/TR/intersection-observer/#notify-intersection-observers
fn notify_intersection_observers(vm: &Vm, document: CppDocument) {
    let Some(intersection_observers) = intersection_observers_of(&document) else {
        return;
    };

    // 1. Set document’s IntersectionObserverTaskQueued flag to false.
    intersection_observers.intersection_observer_task_queued.set(false);

    // 2. Let notify list be a list of all IntersectionObservers whose root is in the DOM tree of document.
    let notify_list: MarkedVec<'_, Ref<IntersectionObserver>> = MarkedVec::new(vm);
    for observer in intersection_observers.observers.borrow().iter() {
        if let Some(observer) = observer.get() {
            notify_list.push(observer);
        }
    }

    // 3. For each IntersectionObserver object observer in notify list, run these steps:
    for index in 0..notify_list.len() {
        let observer = notify_list.get(index).expect("the index is in bounds");

        // 2. Let queue be a copy of observer’s internal [[QueuedEntries]] slot.
        // 3. Clear observer’s internal [[QueuedEntries]] slot.
        let queue = observer.take_queued_entries(vm);

        // 1. If observer’s internal [[QueuedEntries]] slot is empty, continue.
        if queue.is_empty() {
            continue;
        }

        // 4. Let callback be the value of observer’s internal [[callback]] slot.

        // 5. Invoke callback with queue as the first argument, observer as the second argument, and observer as the callback this value. If this throws an exception, report the exception.
        IntersectionObserver::invoke_callback(observer, vm, &queue);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_document_intersection_observers_has_observers(observers: *mut c_void) -> bool {
    // SAFETY: The document lends its live intersection observers.
    unsafe { observers_from_abi(observers) }.has_observers()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_document_intersection_observers_has_observation_targets(observers: *mut c_void) -> bool {
    // SAFETY: The document lends its live intersection observers.
    unsafe { observers_from_abi(observers) }.has_observation_targets()
}

/// Runs the update intersection observations steps for the document, which lends its intersection observers, and says
/// whether the document still needs them. A document that does not lets go of the cell, so that its rendering updates
/// make no call here.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_document_intersection_observers_run_update_steps(
    document: &LentCppCell<cpp_class::Document>,
    observers: *mut c_void,
    time: f64,
    visual_animation_sample_time: *const c_void,
) -> bool {
    let vm = document.vm();
    let document = CppDocument::from_lent(document);
    // SAFETY: The document lends its live intersection observers.
    unsafe { observers_from_abi(observers) }.run_the_update_intersection_observations_steps(
        vm,
        &document,
        time,
        visual_animation_sample_time,
    )
}

/// Calls `on_observer` with each observer that has observation targets, and then `on_target` with each of its live
/// targets. Neither may run script.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_document_intersection_observers_visit(
    observers: *mut c_void,
    context: *mut c_void,
    on_observer: unsafe extern "C" fn(*mut c_void, *const ObserverView),
    on_target: unsafe extern "C" fn(*mut c_void, *mut c_void),
) {
    // SAFETY: The document lends its live intersection observers.
    let intersection_observers = unsafe { observers_from_abi(observers) };
    for observer in intersection_observers.observers.borrow().iter() {
        let Some(observer) = observer.get() else {
            continue;
        };
        let observation_targets = observer.observation_targets().borrow();
        if observation_targets.is_empty() {
            continue;
        }
        let view = observer.view();
        // SAFETY: The view outlives the call.
        unsafe { on_observer(context, &raw const view) };
        for observed_target in observation_targets.iter() {
            if let Some(target) = observed_target.target.get() {
                // SAFETY: The target is a live Element.
                unsafe { on_target(context, target.as_ptr()) };
            }
        }
    }
}

/// A new IntersectionObserver of the document with an implicit root and the margins, which the export takes, whose
/// callback is the WebIDL::CallbackType.
#[unsafe(no_mangle)]
pub extern "C" fn web_intersection_observer_create_internal(
    document: &LentCppCell<cpp_class::Document>,
    callback: *mut c_void,
    root_margin: usize,
    scroll_margin: usize,
) -> *mut c_void {
    let vm = document.vm();
    let document = CppDocument::from_lent(document);
    // SAFETY: C++ passes a live WebIDL::CallbackType, and the strings, which the export takes.
    let (callback, root_margin, scroll_margin) = unsafe {
        (
            CallbackFunction::from_raw(callback),
            Utf16String::from_raw_owned(root_margin),
            Utf16String::from_raw_owned(scroll_margin),
        )
    };
    cell_into_abi(IntersectionObserver::create_internal(
        vm,
        document,
        callback,
        root_margin,
        scroll_margin,
    ))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_intersection_observer_observe(
    observer: &InterfaceCell,
    target: &LentCppCell<cpp_class::Element>,
) {
    let vm = observer.vm();
    IntersectionObserver::observe_element(
        &observer.object::<IntersectionObserver>(),
        vm,
        &CppCell::from_lent(target),
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn web_intersection_observer_unobserve(
    observer: &InterfaceCell,
    target: &LentCppCell<cpp_class::Element>,
) {
    IntersectionObserver::unobserve_element(&observer.object::<IntersectionObserver>(), &CppCell::from_lent(target));
}

#[unsafe(no_mangle)]
pub extern "C" fn web_intersection_observer_target_is_intersecting(
    observer: &InterfaceCell,
    target: &LentCppCell<cpp_class::Element>,
) -> bool {
    observer
        .implementation::<IntersectionObserver>()
        .target_is_intersecting(CppCell::from_lent(target).as_ptr())
}
