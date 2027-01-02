/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The AbortSignals of a page, as long as all that they stop is that an event target has a listener.

use core::ptr::NonNull;

use libjs_rust::api::snapshot::{KindWithHead, header, next_cell};
use libjs_rust::api::{CellHeader, Gc, GcWeak};
use libsnapshot_rust::{AnyCell, Kind, Loader, Refusal, Rule, Snapshot, SnapshotField, SnapshotInParts, Wire, Writer};
use libweb_rust::dom::page_snapshot::saved_listeners::event_listener_list;

use super::listeners::SavedListeners;
use super::window::WINDOW;
use super::wrappers::ReferenceToWrapper;
use super::{PageLoader, PageWriter, SavedCell, Stage, kind_of, nodes, write_reference};
use crate::bindings::event_target::{CppEventTarget, WeakCppEventTarget};
use crate::bindings::interface::{Interface, InterfaceCell, Ref};
use crate::bindings::world::{StoredValue, on_main_thread};
use crate::dom::abort_signal::{AbortAlgorithm, AbortSignal};
use crate::dom::dom_event_listener::{event_listener_of_ref, event_listener_ref};

/// NB: The cell has to be of a class of Rust.
pub(super) fn as_abort_signal(cell: Gc<CellHeader>) -> Option<Ref<AbortSignal>> {
    // SAFETY: The cell is live, and its block says its class.
    unsafe { AbortSignal::CELL_CLASS.downcast(cell.as_non_null().cast()) }
}

pub(super) fn rule_of(page: &PageWriter<'_>, signal: Ref<AbortSignal>) -> Rule {
    page.abort_signals.add(signal.upcast());
    Rule::Written(&ABORT_SIGNAL)
}

static ABORT_SIGNAL: Kind = kind_of::<SavedAbortSignal>();

/// NB: There is nothing to say about a signal before it can refer to other cells, but each head has a byte.
pub(super) const ABORT_SIGNAL_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &ABORT_SIGNAL,
    write_head: |_, _, output| output.byte(0),
    make: |loader, input| {
        input.byte()?;
        let page = PageLoader::of_realm_loader(loader);
        let signal = AbortSignal::create(page.vm).upcast();
        page.abort_signals.add(signal);
        Ok(signal)
    },
};

#[derive(Snapshot)]
struct SavedAbortSignal {
    #[snapshot("abort reason")]
    abort_reason: StoredValue,
    #[snapshot("event listeners to remove")]
    listeners_to_remove: Vec<ListenerToRemove>,
    #[snapshot("wrapper")]
    wrapper: Option<ReferenceToWrapper>,
    #[snapshot("listeners")]
    listeners: SavedListeners,
}

/// The listener at the index in the event listener list of the target.
#[derive(Snapshot)]
struct ListenerToRemove {
    #[snapshot("event target")]
    target: ReferenceToEventTarget,
    #[snapshot("index")]
    index: u32,
}

impl SavedCell for SavedAbortSignal {
    const NAME: &'static str = "AbortSignal";
    type Cell = Ref<AbortSignal>;

    fn cell_from(cell: AnyCell) -> Ref<AbortSignal> {
        as_abort_signal(header(cell)).expect("rule_of() gives this kind to signals")
    }

    fn refuse_what_files_lack(signal: Ref<AbortSignal>, _: &PageWriter<'_>, writer: &mut Writer<'_>) {
        signal.event_target().refuse_what_files_with_listeners_lack(writer);
        (***signal).refuse_what_files_lack(writer);
    }

    fn of(signal: Ref<AbortSignal>, page: &PageWriter<'_>) -> Self {
        // SAFETY: The signal is a live object of an interface that the bindings implement.
        let interface_cell = unsafe { InterfaceCell::from_raw(signal.as_ptr().cast()) };
        let algorithms = signal.abort_algorithms().borrow();
        Self {
            abort_reason: signal.reason(),
            listeners_to_remove: algorithms
                .iter()
                .filter_map(|(_, algorithm)| ListenerToRemove::of(algorithm, page))
                .collect(),
            wrapper: ReferenceToWrapper::of_interface_cell(interface_cell),
            listeners: SavedListeners::of(NonNull::from(signal.event_target().cell()).cast()),
        }
    }

    fn make(loader: &mut Loader<'_>) -> Result<AnyCell, Refusal> {
        next_cell(loader, &ABORT_SIGNAL)
    }

    fn restore(self, signal: Ref<AbortSignal>, page: &PageLoader<'_>) -> Result<(), Refusal> {
        self.listeners
            .restore(page, NonNull::from(signal.event_target().cell()).cast());
        let Self {
            abort_reason,
            listeners_to_remove,
            ..
        } = self;
        page.in_stage(Stage::Listeners, move |page| {
            // NB: The targets have their listeners once the steps are over that the stage has now.
            page.in_stage(Stage::Listeners, move |page| {
                for listener in listeners_to_remove {
                    AbortSignal::add_abort_algorithm(signal, page.vm, listener.algorithm(page)?);
                }
                signal.restore_abort_reason(abort_reason);
                Ok(())
            });
            Ok(())
        });
        Ok(())
    }
}

impl ListenerToRemove {
    /// None for a listener that is gone already, or any other algorithm, which refuses the page.
    fn of(algorithm: &AbortAlgorithm, page: &PageWriter<'_>) -> Option<Self> {
        let AbortAlgorithm::RemoveEventListener { event_target, listener } = algorithm else {
            return None;
        };
        let (target, listener) = (event_target.get()?, event_listener_ref(listener.get()?));
        let listeners = event_listener_list(on_main_thread(page.vm), target.cell());
        let index = listeners.iter().position(|in_list| in_list.listener == listener)?;
        Some(Self {
            target: ReferenceToEventTarget(target),
            index: index as u32,
        })
    }

    fn algorithm(&self, page: &PageLoader<'_>) -> Result<AbortAlgorithm, Refusal> {
        let ReferenceToEventTarget(target) = &self.target;
        let listeners = event_listener_list(on_main_thread(page.vm), target.cell());
        let listener = listeners.get(self.index as usize);
        let listener = listener.ok_or_else(|| Refusal::damaged("an event target has no such listener"))?;
        Ok(AbortAlgorithm::RemoveEventListener {
            event_target: WeakCppEventTarget::new(page.vm, target),
            listener: GcWeak::new(page.vm.heap(), event_listener_of_ref(listener.listener)),
        })
    }
}

/// An event target whose record has its listeners.
struct ReferenceToEventTarget(CppEventTarget);

impl SnapshotField for ReferenceToEventTarget {
    fn wire() -> Wire {
        Wire::Reference
    }

    fn write(&self, writer: &mut Writer<'_>) {
        // NB: The EventTarget that an object of an interface owns has no record. The object does.
        let cell = self.0.owner().unwrap_or_else(|| NonNull::from(self.0.cell()).cast());
        write_reference(header(cell), writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let (cell, kind) = loader.read_reference()?;
        if let Some(signal) = (*kind == ABORT_SIGNAL).then(|| as_abort_signal(header(cell))).flatten() {
            return Ok(Self(signal.event_target().clone()));
        }
        match *kind == WINDOW || nodes::as_node(header(cell)).is_some() {
            // SAFETY: Windows and nodes are event targets, and the loader has just made this one.
            true => Ok(Self(unsafe { CppEventTarget::from_raw(cell.as_ptr()) })),
            false => Err(Refusal::damaged("an event target is of another kind")),
        }
    }
}
