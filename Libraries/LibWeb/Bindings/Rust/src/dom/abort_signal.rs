/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{
    EmbedderCell, Gc, GcRefCell, GcWeak, MarkedVec, NativeFunction, OwnedExecutionContext, Realm, RecordedCell, Throw,
    Trace, Value, Vm, call,
};
use libsnapshot_rust::{SnapshotInParts, Writer};

use crate::bindings::event_target::{CppEventTarget, EventListenerListChanged, WeakCppEventTarget};
use crate::bindings::global_object::window_or_worker_global_scope_from_global_object;
use crate::bindings::interface::{Ref, Wrappable, Wrapped, allocate};
use crate::bindings::promise::{OnceSteps, TaskSource, WaitingSteps, exception_value, queue_a_global_task};
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::dom_event_listener::DomEventListener;
use crate::dom::event::Event;
use crate::dom::event_target::remove_an_event_listener_of_aborted_signal;
use crate::fetch::fetch_method::FetchedBodies;
use crate::html::close_watcher::CloseWatcher;

#[derive(Clone, Trace)]
pub(crate) enum AbortAlgorithm {
    Rust(Gc<NativeFunction>),
    /// Steps that run without an execution context of their own.
    Steps(OnceSteps),
    // NB: A signal often outlives what the algorithms below act on, by as much as the page lives. They hold it weakly,
    //     and have nothing to do once it died.
    /// The abort steps that adding an event listener adds.
    RemoveEventListener {
        event_target: WeakCppEventTarget,
        listener: GcWeak<EmbedderCell<DomEventListener>>,
    },
    /// The abort steps that the constructor of CloseWatcher adds.
    DestroyCloseWatcher(GcWeak<EmbedderCell<Wrapped<CloseWatcher>>>),
    /// What is left of the abort steps of a fetch() call once its fetch has ended.
    AbortFetchedBodies(Gc<EmbedderCell<FetchedBodies>>),
}

impl AbortAlgorithm {
    fn run(&self, vm: &Vm, reason: Value) {
        match self {
            Self::Rust(algorithm) => {
                // NB: The algorithm cannot fail, but it can run into the abort of the script that it calls.
                let result = call(vm, Value::from_object(*algorithm), Value::UNDEFINED, &[]);
                assert!(result.is_ok() || vm.interrupt_requested());
            }
            Self::Steps(steps) => steps.run(vm),
            Self::RemoveEventListener { event_target, listener } => {
                if let (Some(event_target), Some(listener)) = (event_target.get(), listener.get()) {
                    remove_an_event_listener_of_aborted_signal(vm, &event_target, listener);
                }
            }
            Self::DestroyCloseWatcher(close_watcher) => {
                if let Some(close_watcher) = close_watcher.get() {
                    close_watcher.destroy_for_aborted_signal(vm);
                }
            }
            Self::AbortFetchedBodies(bodies) => bodies.abort(vm, reason),
        }
    }

    /// Whether running the algorithm does nothing, as what it acts on died or is done.
    fn is_dead(&self) -> bool {
        match self {
            Self::Rust(_) | Self::Steps(_) => false,
            Self::RemoveEventListener { event_target, listener } => {
                event_target.get().is_none() || listener.get().is_none()
            }
            Self::DestroyCloseWatcher(close_watcher) => close_watcher.get().is_none(),
            Self::AbortFetchedBodies(bodies) => bodies.are_over(),
        }
    }
}

#[derive(Trace)]
pub(crate) struct AbortSignal {
    event_target: CppEventTarget,
    abort_reason: RecordedCell<StoredValue>,
    // NB: The identifiers increase, so the list stays sorted by them.
    abort_algorithms: GcRefCell<Vec<(u64, AbortAlgorithm)>>,
    live_abort_algorithms_after_pruning: Cell<usize>,
    next_abort_algorithm_id: Cell<u64>,
    // AD-HOC: The source signals are held strongly, which also keeps the other signals alive that they keep.
    source_signals: GcRefCell<Vec<Ref<AbortSignal>>>,
    #[gc(untraced)]
    dependent_signals: RefCell<Vec<GcWeak<EmbedderCell<Wrapped<AbortSignal>>>>>,
    live_dependent_signals_after_pruning: Cell<usize>,
    /// The dependent signals that must not be collected, see update_whether_source_signals_keep_this_alive().
    kept_dependent_signals: GcRefCell<Vec<Ref<AbortSignal>>>,
    /// Whether this is in the kept dependent signals of its source signals.
    kept_by_source_signals: Cell<bool>,
    dependent: Cell<bool>,
}

/// Whether a list that weak references are added to is due to have the dead ones removed, which is when it has grown to
/// twice what was live after the last time.
fn is_due_for_pruning(length: usize, live_after_pruning: usize) -> bool {
    const LENGTH_BEFORE_FIRST_PRUNING: usize = 32;
    length >= live_after_pruning.saturating_mul(2).max(LENGTH_BEFORE_FIRST_PRUNING)
}

impl Wrappable for AbortSignal {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }

    const OWNS_EXTERNAL_MEMORY: bool = true;
    const RECORDS_EXTERNAL_MEMORY_SIZE: bool = true;

    fn external_memory_size(&self) -> usize {
        self.abort_algorithms
            .borrow()
            .capacity()
            .saturating_mul(size_of::<(u64, AbortAlgorithm)>())
            .saturating_add(
                self.source_signals
                    .borrow()
                    .capacity()
                    .saturating_mul(size_of::<Ref<Self>>()),
            )
            .saturating_add(
                self.dependent_signals
                    .borrow()
                    .capacity()
                    .saturating_mul(size_of::<GcWeak<EmbedderCell<Wrapped<Self>>>>()),
            )
            .saturating_add(
                self.kept_dependent_signals
                    .borrow()
                    .capacity()
                    .saturating_mul(size_of::<Ref<Self>>()),
            )
    }
}

impl EventListenerListChanged for AbortSignal {
    fn event_listener_list_changed(this: Ref<Self>) {
        Self::update_whether_source_signals_keep_this_alive(this, Vm::of_this_thread());
    }
}

/// The record of the signal has the rest, see SavedAbortSignal.
impl SnapshotInParts for AbortSignal {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        let Self {
            event_target: _,
            abort_reason: _,
            abort_algorithms,
            live_abort_algorithms_after_pruning: _,
            next_abort_algorithm_id: _,
            source_signals,
            dependent_signals,
            live_dependent_signals_after_pruning: _,
            kept_dependent_signals: _,
            kept_by_source_signals: _,
            dependent,
        } = self;
        let only_removes_event_listeners = abort_algorithms.borrow().iter().all(|(_, algorithm)| {
            matches!(algorithm, AbortAlgorithm::RemoveEventListener { .. }) || algorithm.is_dead()
        });
        if !only_removes_event_listeners {
            writer.refuse("something that an AbortSignal can stop");
        }
        if dependent.get() || !source_signals.borrow().is_empty() {
            writer.refuse("an AbortSignal that other signals abort");
        }
        if dependent_signals.borrow().iter().any(|signal| signal.get().is_some()) {
            writer.refuse("an AbortSignal that aborts other signals");
        }
    }
}

impl AbortSignal {
    pub(crate) fn event_target(&self) -> &CppEventTarget {
        &self.event_target
    }

    pub(crate) fn abort_algorithms(&self) -> &GcRefCell<Vec<(u64, AbortAlgorithm)>> {
        &self.abort_algorithms
    }

    pub(crate) fn create(vm: &Vm) -> Ref<Self> {
        allocate(vm, |_| Self::new(CppEventTarget::new(), StoredValue::UNDEFINED))
    }

    #[cfg_attr(
        ladybird_gc_lints,
        expect(
            gc_container_on_stack,
            reason = "a new signal has no algorithms and no other signals"
        )
    )]
    pub(crate) fn new(event_target: CppEventTarget, abort_reason: StoredValue) -> Self {
        Self {
            event_target,
            abort_reason: RecordedCell::new(abort_reason),
            abort_algorithms: GcRefCell::default(),
            live_abort_algorithms_after_pruning: Cell::new(0),
            next_abort_algorithm_id: Cell::new(0),
            source_signals: GcRefCell::default(),
            dependent_signals: RefCell::default(),
            live_dependent_signals_after_pruning: Cell::new(0),
            kept_dependent_signals: GcRefCell::default(),
            kept_by_source_signals: Cell::new(false),
            dependent: Cell::new(false),
        }
    }

    pub(crate) fn aborted(&self) -> bool {
        !self.abort_reason.get().is_undefined()
    }

    pub(crate) fn reason(&self) -> StoredValue {
        self.abort_reason.get()
    }

    // https://dom.spec.whatwg.org/#abort-signal-garbage-collection
    // An AbortSignal object must not be garbage collected while its source signals is non-empty and it has registered
    // event listeners for its abort event or its abort algorithms is non-empty.
    // NB: Only its source signals can abort such a signal, so they keep it alive, rather than anything that outlives
    //     them. The spec's case of a non-null timeout is that the steps after the timeout hold the signal.
    fn update_whether_source_signals_keep_this_alive(this: Ref<Self>, vm: &Vm) {
        let must_be_kept = this.dependent.get()
            && !this.aborted()
            && (!this.abort_algorithms.borrow().is_empty() || this.event_target.has_event_listener("abort"));
        if this.kept_by_source_signals.replace(must_be_kept) == must_be_kept {
            return;
        }
        for source_signal in this.source_signals.borrow().iter() {
            let mut kept_dependent_signals = source_signal.kept_dependent_signals.borrow_mut(vm);
            if must_be_kept {
                kept_dependent_signals.push(this);
            } else if let Some(position) = kept_dependent_signals.iter().rposition(|signal| *signal == this) {
                // NB: The order of these signals is not observable, dependent_signals has the one they abort in.
                kept_dependent_signals.swap_remove(position);
            }
        }
    }

    fn remove_dead_abort_algorithms(&self, vm: &Vm) {
        let mut algorithms = self.abort_algorithms.borrow_mut(vm);
        algorithms.retain(|(_, algorithm)| !algorithm.is_dead());
        self.live_abort_algorithms_after_pruning.set(algorithms.len());
    }

    fn append_dependent_signal(&self, vm: &Vm, dependent_signal: Ref<Self>) {
        if is_due_for_pruning(
            self.dependent_signals.borrow().len(),
            self.live_dependent_signals_after_pruning.get(),
        ) {
            // NB: A dependent signal that is kept only for algorithms that are dead does not have to be. The signals
            //     are visited from the last to the first, as removing one moves the last one to its position.
            let mut index = self.kept_dependent_signals.borrow().len();
            while index > 0 {
                index -= 1;
                let kept_dependent_signal = self.kept_dependent_signals.borrow().get(index).copied();
                if let Some(kept_dependent_signal) = kept_dependent_signal {
                    kept_dependent_signal.remove_dead_abort_algorithms(vm);
                    Self::update_whether_source_signals_keep_this_alive(kept_dependent_signal, vm);
                }
            }

            let mut dependent_signals = self.dependent_signals.borrow_mut();
            dependent_signals.retain(|signal| signal.get().is_some());
            self.live_dependent_signals_after_pruning.set(dependent_signals.len());
        }
        self.dependent_signals
            .borrow_mut()
            .push(GcWeak::new(vm.heap(), dependent_signal));
        // NB: The capacity of the list counts towards the external memory of the signal.
        // SAFETY: The signal is a live cell.
        unsafe { libgc_api::member::remember(self) };
    }

    // https://dom.spec.whatwg.org/#abortsignal-add
    pub(crate) fn add_abort_algorithm(this: Ref<Self>, vm: &Vm, abort_algorithm: AbortAlgorithm) -> Option<u64> {
        // 1. If signal is aborted, then return.
        if this.aborted() {
            return None;
        }

        if is_due_for_pruning(
            this.abort_algorithms.borrow().len(),
            this.live_abort_algorithms_after_pruning.get(),
        ) {
            this.remove_dead_abort_algorithms(vm);
        }

        // 2. Append algorithm to signal’s abort algorithms.
        let id = this.next_abort_algorithm_id.get().wrapping_add(1);
        this.next_abort_algorithm_id.set(id);
        this.abort_algorithms.borrow_mut(vm).push((id, abort_algorithm));
        Self::update_whether_source_signals_keep_this_alive(this, vm);
        Some(id)
    }

    // https://dom.spec.whatwg.org/#abortsignal-remove
    pub(crate) fn remove_abort_algorithm(this: Ref<Self>, vm: &Vm, id: u64) {
        // To remove an algorithm algorithm from an AbortSignal signal, remove algorithm from signal’s abort algorithms.
        {
            let mut algorithms = this.abort_algorithms.borrow_mut(vm);
            let Ok(index) = algorithms.binary_search_by_key(&id, |(algorithm_id, _)| *algorithm_id) else {
                return;
            };
            algorithms.remove(index);
        }
        Self::update_whether_source_signals_keep_this_alive(this, vm);
    }

    /// Has another algorithm run in the place of the one with the identifier, if the signal still has that one.
    pub(crate) fn replace_abort_algorithm(&self, vm: &Vm, id: u64, abort_algorithm: AbortAlgorithm) {
        let mut algorithms = self.abort_algorithms.borrow_mut(vm);
        if let Ok(index) = algorithms.binary_search_by_key(&id, |(algorithm_id, _)| *algorithm_id) {
            algorithms[index].1 = abort_algorithm;
        }
    }

    // https://dom.spec.whatwg.org/#abortsignal-signal-abort
    pub(crate) fn signal_abort(&self, vm: &Vm, reason: Option<Value>, realm: Gc<Realm>) {
        // 1. If signal is aborted, then return.
        if self.aborted() {
            return;
        }

        // 2. Set signal’s abort reason to reason if it is given; otherwise to a new "AbortError" DOMException.
        let reason = match reason {
            Some(reason) if !reason.is_undefined() => reason,
            _ => exception_value(vm, realm, Exception::dom("AbortError", "Aborted without reason")),
        };
        self.abort_reason.set(reason.into());

        // 3. Let dependentSignalsToAbort be a new list.
        let dependent_signals_to_abort = MarkedVec::new(vm);

        // 4. For each dependentSignal of signal’s dependent signals:
        // NB: The dependent signals that died had nothing to run.
        for dependent_signal in self.dependent_signals.borrow().iter().filter_map(GcWeak::get) {
            // 1. If dependentSignal is not aborted:
            if !dependent_signal.aborted() {
                // 1. Set dependentSignal’s abort reason to signal’s abort reason.
                dependent_signal.abort_reason.set(self.abort_reason.get());

                // 2. Append dependentSignal to dependentSignalsToAbort.
                dependent_signals_to_abort.push(dependent_signal);
            }
        }

        // NB: This never aborts another signal, and the signals to abort no longer have to be kept.
        self.dependent_signals.take();
        // SAFETY: The signal is a live cell, whose external memory shrinks.
        unsafe { libgc_api::member::remember(self) };
        *self.kept_dependent_signals.borrow_mut(vm) = Vec::new();
        // NB: Their other sources mostly kept them in the same order, and find the one that was kept last at once.
        for dependent_signal in dependent_signals_to_abort.values().iter().rev() {
            Self::update_whether_source_signals_keep_this_alive(*dependent_signal, vm);
        }

        // 5. Run the abort steps for signal.
        self.run_the_abort_steps(vm, realm);

        // 6. For each dependentSignal of dependentSignalsToAbort, run the abort steps for dependentSignal.
        for dependent_signal in dependent_signals_to_abort.values().iter() {
            dependent_signal.run_the_abort_steps(vm, realm);
        }
    }

    // https://dom.spec.whatwg.org/#run-the-abort-steps
    fn run_the_abort_steps(&self, vm: &Vm, realm: Gc<Realm>) {
        // 1. For each algorithm of signal’s abort algorithms: run algorithm.
        // NB: An algorithm can reject a promise, which needs an execution context to run in, and a timeout's task has
        //     none. Popping this one runs no microtask checkpoint, so the event fires before the promise's reactions.
        let context = OwnedExecutionContext::create(0, 0, 0);
        context.set_realm(Some(realm));
        vm.push_execution_context(context.as_non_null());

        // NB: An algorithm can remove algorithms, including itself, so this looks up the next one after each runs.
        let mut previous = None;
        loop {
            let next = {
                let algorithms = self.abort_algorithms.borrow();
                let index = algorithms.partition_point(|(id, _)| previous.is_some_and(|previous| *id <= previous));
                algorithms.get(index).cloned()
            };
            let Some((id, algorithm)) = next else {
                break;
            };
            algorithm.run(vm, self.abort_reason.get().raw());
            previous = Some(id);
        }
        assert_eq!(vm.pop_execution_context(), context.as_non_null());

        // 2. Empty signal’s abort algorithms.
        self.abort_algorithms.borrow_mut(vm).clear();

        // 3. Fire an event named abort at signal.
        self.event_target
            .dispatch_event(Event::create("abort", false, false, false));
    }

    // https://dom.spec.whatwg.org/#dom-abortsignal-throwifaborted
    pub(crate) fn throw_if_aborted(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // The throwIfAborted() method steps are to throw this’s abort reason, if this is aborted.
        if self.aborted() {
            return Err(Exception::from(Throw::new(self.abort_reason.get().raw())));
        }
        Ok(())
    }

    // https://dom.spec.whatwg.org/#dom-abortsignal-abort
    pub(crate) fn abort<'w>(
        cx: &mut BrandedCallContext<'w>,
        maybe_reason: Option<world::Value<'w>>,
    ) -> WebIdlResult<Ref<Self>> {
        // 1. Let signal be a new AbortSignal object.
        let signal = Self::create(cx.vm());

        // 2. Set signal’s abort reason to reason if it is given; otherwise to a new "AbortError" DOMException.
        let reason = match maybe_reason {
            Some(reason) if !reason.is_undefined() => StoredValue::store(reason),
            _ => exception_value(
                cx.vm(),
                cx.realm(),
                Exception::dom("AbortError", "Aborted without reason"),
            )
            .into(),
        };
        signal.abort_reason.set(reason);

        // 3. Return signal.
        Ok(signal)
    }

    // https://dom.spec.whatwg.org/#dom-abortsignal-timeout
    pub(crate) fn timeout(cx: &BrandedCallContext<'_>, milliseconds: u64) -> WebIdlResult<Ref<Self>> {
        // 1. Let signal be a new AbortSignal object.
        let signal = Self::create(cx.vm());

        // 2. Let global be signal’s relevant global object.
        let realm = cx.realm();
        let global = realm.global_object();

        // 3. Run steps after a timeout given global, "AbortSignal-timeout", milliseconds, and the following step:
        let global_scope = window_or_worker_global_scope_from_global_object(global)
            .expect("AbortSignal.timeout() is only exposed on a Window or WorkerGlobalScope");
        global_scope.run_steps_after_a_timeout(cx.vm(), milliseconds, TimeoutOfSignal { realm, signal });

        // 4. Return signal.
        Ok(signal)
    }

    // https://dom.spec.whatwg.org/#dom-abortsignal-any
    pub(crate) fn any(cx: &BrandedCallContext<'_>, signals: MarkedVec<'_, Ref<Self>>) -> WebIdlResult<Ref<Self>> {
        // The static any(signals) method steps are to return the result of creating a dependent abort signal from signals using AbortSignal and the current realm.
        Ok(Self::create_dependent_abort_signal(cx.vm(), &signals.values()))
    }

    // https://dom.spec.whatwg.org/#dom-abortsignal-aborted
    pub(crate) fn get_aborted(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The aborted getter steps are to return true if this is aborted; otherwise false.
        Ok(self.aborted())
    }

    // https://dom.spec.whatwg.org/#dom-abortsignal-reason
    pub(crate) fn get_reason<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        // The reason getter steps are to return this’s abort reason.
        Ok(self.reason().load(cx))
    }

    // https://dom.spec.whatwg.org/#create-a-dependent-abort-signal
    pub(crate) fn create_dependent_abort_signal(vm: &Vm, signals: &[Ref<Self>]) -> Ref<Self> {
        // 1. Let resultSignal be a new object implementing signalInterface using realm.
        let result_signal = Self::create(vm);

        // 2. For each signal of signals: if signal is aborted, then set resultSignal’s abort reason to signal’s abort reason and return resultSignal.
        for signal in signals {
            if signal.aborted() {
                result_signal.abort_reason.set(signal.reason());
                return result_signal;
            }
        }

        // 3. Set resultSignal’s dependent to true.
        result_signal.dependent.set(true);
        result_signal
            .event_target
            .set_event_listener_list_changed_steps::<Self>();

        // 4. For each signal of signals:
        for signal in signals {
            // 1. If signal’s dependent is false:
            if !signal.dependent.get() {
                // 1. Append signal to resultSignal’s source signals.
                result_signal.source_signals.borrow_mut(vm).push(*signal);

                // 2. Append resultSignal to signal’s dependent signals.
                signal.append_dependent_signal(vm, result_signal);
            }
            // 2. Otherwise, for each sourceSignal of signal’s source signals:
            else {
                for source_signal in signal.source_signals.borrow().iter() {
                    // 1. Assert: sourceSignal is not aborted and not dependent.
                    assert!(!source_signal.aborted());
                    assert!(!source_signal.dependent.get());

                    // 2. Append sourceSignal to resultSignal’s source signals.
                    result_signal.source_signals.borrow_mut(vm).push(*source_signal);

                    // 3. Append resultSignal to sourceSignal’s dependent signals.
                    source_signal.append_dependent_signal(vm, result_signal);
                }
            }
        }

        // 5. Return resultSignal.
        result_signal
    }
}

/// Signal abort with a TimeoutError after the timeout, https://dom.spec.whatwg.org/#dom-abortsignal-timeout
#[derive(Clone, Trace)]
struct TimeoutOfSignal {
    realm: Gc<Realm>,
    signal: Ref<AbortSignal>,
}

impl WaitingSteps for TimeoutOfSignal {
    fn run(self, vm: &Vm) {
        let Self { realm, signal } = self;
        // 1. Queue a global task on the timer task source given global to signal abort given signal and a new "TimeoutError" DOMException.
        queue_a_global_task(
            vm,
            realm.global_object(),
            TaskSource::TimerTask,
            (realm, signal),
            |vm, (realm, signal)| {
                let reason = exception_value(vm, realm, Exception::dom("TimeoutError", "Signal timed out"));
                signal.signal_abort(vm, Some(reason), realm);
            },
        );
    }
}
