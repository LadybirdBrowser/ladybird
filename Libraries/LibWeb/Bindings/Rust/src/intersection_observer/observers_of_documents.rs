/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The intersection observers that a document creates for itself.

use ak::Utf16String;
use libjs_rust::api::{
    GcRefCell, Must, NativeClosure, NativeFunction, PropertyKey, ThrowCompletionOr, Trace, Value, Vm,
    length_of_array_like,
};
use libweb_rust::dom::bindings::ScriptHook;
use libweb_rust::dom::intersection_observation::IntersectionObserverHooks;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::lazy_loading_element::process_lazy_load_intersection_observer_entry;

use super::document_intersection_observers::{
    DocumentIntersectionObservers, collect_observers, ensure_intersection_observers_of, intersection_observers_of,
};
use super::element_registrations::is_intersection_observation_target;
use super::intersection_observer::IntersectionObserver;
use super::intersection_observer_entry::IntersectionObserverEntry;
use crate::bindings::callback::CallbackFunction;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{Ref, implementation_if_wrapper};
use crate::bindings::world::on_main_thread;
use crate::dom::document::{CppDocument, document_of};
use crate::resize_observer::resize_observation::element_node_cell;

pub(crate) const HOOKS: IntersectionObserverHooks = IntersectionObserverHooks {
    observe_a_lazy_loading_element: ScriptHook::new(observe_a_lazy_loading_element),
    unobserve_a_lazy_loading_element,
    observe_a_video: ScriptHook::new(observe_a_video),
    unobserve_a_video,
    video_is_near_the_viewport,
    is_intersection_observation_target,
    has_observation_targets: |document| {
        any_observer(document, |observer| !observer.observation_targets().borrow().is_empty())
    },
    has_observers: |document| any_observer(document, |_| true),
    any_target: |document, predicate| {
        any_observer(document, |observer| {
            observer
                .observation_targets()
                .borrow()
                .iter()
                .filter_map(|observed_target| observed_target.target.get())
                .any(|target| predicate(element_node_cell(&target)))
        })
    },
    any_root_of_targets: |document, predicate| {
        any_observer(document, |observer| {
            !observer.observation_targets().borrow().is_empty()
                && observer.with_view(|view| view.root.is_some_and(predicate))
        })
    },
    collect_observers,
};

fn any_observer(document: &NodeCell, predicate: impl Fn(&IntersectionObserver) -> bool) -> bool {
    intersection_observers_of(&document_of(Vm::of_this_thread(), document))
        .is_some_and(|observers| observers.any_observer(predicate))
}

/// Which of its own observers a document observes with.
type OwnObserver = fn(&DocumentIntersectionObservers) -> &GcRefCell<Option<Ref<IntersectionObserver>>>;

fn own_observer(document: &CppDocument, which: OwnObserver) -> Option<Ref<IntersectionObserver>> {
    intersection_observers_of(document).and_then(|observers| *which(&observers).borrow())
}

/// Runs the unobserve a target Element algorithm with the observer.
fn unobserve(observer: &Ref<IntersectionObserver>, element: &NodeCell) {
    IntersectionObserver::unobserve_element(observer, Vm::of_this_thread(), &CppCell::of_node(element));
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#start-intersection-observing-a-lazy-loading-element
fn observe_a_lazy_loading_element(document: &NodeCell, element: &NodeCell) {
    let vm = Vm::of_this_thread();

    // 1. Let doc be element's node document.
    let doc = document_of(vm, document);

    // 2. If doc's lazy load intersection observer is null, set it to a new IntersectionObserver instance, initialized
    //    as follows:
    let observer = own_observer(&doc, |observers| &observers.lazy_load_intersection_observer).unwrap_or_else(|| {
        // The options is an IntersectionObserverInit dictionary with the following dictionary members:
        // «[ "scrollMargin" → lazy load scroll margin ]»
        let observer = IntersectionObserver::create_internal(
            vm,
            doc.clone(),
            create_lazy_load_callback(vm, &doc),
            Utf16String::from_ascii(b"0px"),
            Utf16String::from_ascii(b"1250px 625px"),
        );
        let observers = ensure_intersection_observers_of(vm, &doc);
        *observers.lazy_load_intersection_observer.borrow_mut(vm) = Some(observer);
        observer
    });

    // 3. Call doc's lazy load intersection observer's observe method with element as the argument.
    IntersectionObserver::observe_element(&observer, vm, &CppCell::of_node(element));
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#stop-intersection-observing-a-lazy-loading-element
fn unobserve_a_lazy_loading_element(document: &NodeCell, element: &NodeCell) {
    // 1. Let doc be element's node document.
    let doc = document_of(Vm::of_this_thread(), document);

    // 2. Assert: doc's lazy load intersection observer is not null.
    let observer = own_observer(&doc, |observers| &observers.lazy_load_intersection_observer)
        .expect("a document that observed a lazy loading element has the observer");

    // 3. Call doc's lazy load intersection observer unobserve method with element as the argument.
    unobserve(&observer, element);
}

/// The callback of the lazy load intersection observer of the document.
/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#lazy-load-intersection-observer
fn create_lazy_load_callback(vm: &Vm, document: &CppDocument) -> CallbackFunction {
    let settings_object = document.relevant_settings_object();
    // The callback is these steps, with arguments entries and observer:
    let function = NativeFunction::create_with_name(
        vm,
        settings_object.realm(),
        &Default::default(),
        LazyLoadObserver {
            document: document.clone(),
        },
    );
    CallbackFunction::create(vm, function.upcast(), &settings_object)
}

/// Run the lazy load resumption steps for intersecting targets, https://html.spec.whatwg.org/multipage/urls-and-fetching.html#lazy-load-intersection-observer
#[derive(Trace)]
struct LazyLoadObserver {
    document: CppDocument,
}

impl NativeClosure for LazyLoadObserver {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        let entries = vm.argument(0).as_object();
        let length = u32::try_from(length_of_array_like(vm, &entries).must()).expect("the entries fit an array");

        // 1. For each entry in entries:
        for index in 0..length {
            let entry = entries
                .get_without_side_effects(vm, &PropertyKey::from(index))
                .as_object();
            let entry = implementation_if_wrapper::<IntersectionObserverEntry>(entry)
                .expect("the callback is invoked with IntersectionObserverEntry objects");
            // SAFETY: The function keeps the document alive, and the entry keeps its target alive.
            unsafe {
                process_lazy_load_intersection_observer_entry(
                    on_main_thread(vm),
                    self.document.cell(),
                    element_node_cell(&entry.target),
                    entry.is_intersecting,
                );
            }
        }
        Ok(Value::UNDEFINED)
    }
}

/// The callback of the observer of videos. Their sinks read the observations themselves, in the rendering update that
/// made them.
#[derive(Trace)]
struct VideoObserver;

impl NativeClosure for VideoObserver {
    fn call(&self, _: &Vm) -> ThrowCompletionOr<Value> {
        Ok(Value::UNDEFINED)
    }
}

fn observe_a_video(document: &NodeCell, video: &NodeCell) {
    let vm = Vm::of_this_thread();
    let document = document_of(vm, document);
    let observer = own_observer(&document, |observers| &observers.video_intersection_observer).unwrap_or_else(|| {
        let settings_object = document.relevant_settings_object();
        let callback =
            NativeFunction::create_with_name(vm, settings_object.realm(), &Default::default(), VideoObserver);
        // Videos start decoding a little before they scroll into view, so that their frames are ready when they do.
        let observer = IntersectionObserver::create_internal(
            vm,
            document.clone(),
            CallbackFunction::create(vm, callback.upcast(), &settings_object),
            Utf16String::from_ascii(b"250px"),
            Utf16String::from_ascii(b"0px"),
        );
        let observers = ensure_intersection_observers_of(vm, &document);
        *observers.video_intersection_observer.borrow_mut(vm) = Some(observer);
        observer
    });
    IntersectionObserver::observe_element(&observer, vm, &CppCell::of_node(video));
}

fn unobserve_a_video(document: &NodeCell, video: &NodeCell) {
    let document = document_of(Vm::of_this_thread(), document);
    if let Some(observer) = own_observer(&document, |observers| &observers.video_intersection_observer) {
        unobserve(&observer, video);
    }
}

fn video_is_near_the_viewport(document: &NodeCell, video: &NodeCell) -> Option<bool> {
    let document = document_of(Vm::of_this_thread(), document);
    let Some(observer) = own_observer(&document, |observers| &observers.video_intersection_observer) else {
        return Some(false);
    };
    observer.target_is_intersecting(CppCell::of_node(video).as_ptr())
}
