/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The AbortSignals of a page, as long as all that they stop is that an event target has a listener.

use libjs_rust::api::GcWeak;
use libsnapshot_rust::{Loader, Refusal, Snapshot, SnapshotField, SnapshotInParts, Wire, Writer};
use libweb_rust::dom::page_snapshot::saved_listeners::event_listener_list;

use super::{PageLoader, PageWriter, Stage};
use crate::bindings::event_target::{CppEventTarget, WeakCppEventTarget};
use crate::bindings::world::{StoredValue, on_main_thread};
use crate::dom::abort_signal::{AbortAlgorithm, AbortSignal};
use crate::dom::dom_event_listener::{event_listener_of_ref, event_listener_ref};

#[derive(Snapshot)]
struct SavedAbortSignal {
    #[snapshot("event target")]
    event_target: CppEventTarget,
    #[snapshot("abort reason")]
    abort_reason: StoredValue,
    /// NB: A signal that is aborted has none any more.
    #[snapshot("event listeners to remove")]
    listeners_to_remove: Vec<ListenerToRemove>,
}

/// The listener at the index in the event listener list of the target.
#[derive(Snapshot)]
struct ListenerToRemove {
    #[snapshot("event target")]
    target: CppEventTarget,
    #[snapshot("index")]
    index: u32,
}

impl SnapshotField for AbortSignal {
    fn wire() -> Wire {
        SavedAbortSignal::wire()
    }

    fn write(&self, writer: &mut Writer<'_>) {
        self.refuse_what_files_lack(writer);
        let page = PageWriter::of(writer);
        let algorithms = self.abort_algorithms().borrow();
        let listeners_to_remove = algorithms
            .iter()
            .filter_map(|(_, algorithm)| ListenerToRemove::of(algorithm, page));
        let saved = SavedAbortSignal {
            event_target: self.event_target().clone(),
            abort_reason: self.reason(),
            listeners_to_remove: listeners_to_remove.collect(),
        };
        saved.write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let saved = SavedAbortSignal::read(loader)?;
        let page = PageLoader::of(loader);
        let signal = page.object_being_read::<Self>();
        page.in_stage(Stage::Listeners, move |page| {
            // NB: The targets have their listeners once the steps are over that the stage has now.
            page.in_stage(Stage::Listeners, move |page| {
                for listener in saved.listeners_to_remove {
                    Self::add_abort_algorithm(signal, page.vm, listener.algorithm(page)?);
                }
                Ok(())
            });
            Ok(())
        });
        Ok(Self::new(saved.event_target, saved.abort_reason))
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
            target,
            index: index as u32,
        })
    }

    fn algorithm(&self, page: &PageLoader<'_>) -> Result<AbortAlgorithm, Refusal> {
        let listeners = event_listener_list(on_main_thread(page.vm), self.target.cell());
        let listener = listeners.get(self.index as usize);
        let listener = listener.ok_or_else(|| Refusal::damaged("an event target has no such listener"))?;
        Ok(AbortAlgorithm::RemoveEventListener {
            event_target: WeakCppEventTarget::new(page.vm, &self.target),
            listener: GcWeak::new(page.vm.heap(), event_listener_of_ref(listener.listener)),
        })
    }
}
