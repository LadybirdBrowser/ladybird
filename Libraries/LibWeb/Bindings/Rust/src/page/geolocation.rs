/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The requests of the documents of a page for the position of the device, https://w3c.github.io/geolocation/, which the
//! page client answers, and the position that a test has the page answer them with instead.

use core::cell::Cell;
use std::collections::BTreeMap;

use libjs_rust::api::{GcRefCell, MarkedVec, Trace, Vm};

use super::page_client::GeolocationClientRequest;
use super::state::{PageState, PageStateRef};
use crate::bindings::interface::Ref;
use crate::dom::document::CppDocument;
use crate::geolocation::geolocation::{Geolocation, GeolocationPositionResult, PositionRequest, PositionRequestRef};
use crate::geolocation::geolocation_coordinates::GeolocationCoordinates;
use crate::geolocation::geolocation_position_error_code::GeolocationPositionErrorCode;

/// https://w3c.github.io/geolocation/#dfn-emulated-position-data
#[derive(Clone, Copy, Trace)]
pub(crate) enum EmulatedPositionData {
    None,
    Coordinates(Ref<GeolocationCoordinates>),
    Error(#[gc(untraced = "it holds no GC cells")] GeolocationPositionErrorCode),
}

impl Default for EmulatedPositionData {
    fn default() -> Self {
        // AD-HOC: Denied until the UI process sends the browser-wide setting, so a request cannot observe the test
        //         position in the short window before that arrives.
        Self::Error(GeolocationPositionErrorCode::PermissionDenied)
    }
}

#[derive(Trace)]
struct PendingRequest {
    request: PositionRequestRef,
    document: CppDocument,
    is_watch: bool,
}

#[derive(Default, Trace)]
pub(super) struct GeolocationRequests {
    /// By ID, so in the order that they were made. The client answers one request that is not of a watch at a time.
    pending: GcRefCell<BTreeMap<u64, PendingRequest>>,
    next_id: Cell<u64>,
    active_id: Cell<Option<u64>>,
    /// NB: The top-level traversable's, which the UI process tells every page representing it.
    emulated_position_data: GcRefCell<EmulatedPositionData>,
    /// The watches that wait for a change of the emulated position data, by their IDs, which are unique among all the
    /// Geolocation objects.
    emulated_position_data_observers: GcRefCell<BTreeMap<u32, Ref<Geolocation>>>,
}

impl PageState {
    /// Asks for the position of the device, for a step "try to acquire position data from the underlying system". Answers
    /// the ID to cancel the request with. A watch is answered with every significant change until then.
    pub(crate) fn request_geolocation_position(
        &self,
        vm: &Vm,
        document: CppDocument,
        request: PositionRequestRef,
        is_watch: bool,
    ) -> u64 {
        let id = self.geolocation.next_id.replace(self.geolocation.next_id.get() + 1);
        if is_watch {
            self.client
                .request_geolocation(GeolocationClientRequest::StartWatch, id, &document);
        }
        let pending_request = PendingRequest {
            request,
            document,
            is_watch,
        };
        self.geolocation.pending.borrow_mut(vm).insert(id, pending_request);
        if !is_watch && self.geolocation.active_id.get().is_none() {
            self.start_next_geolocation_request();
        }
        id
    }

    pub(crate) fn cancel_geolocation_position_request(&self, vm: &Vm, id: u64) {
        let removed = self.geolocation.pending.borrow_mut(vm).remove(&id);
        let Some(PendingRequest { document, is_watch, .. }) = removed else {
            return;
        };
        if is_watch {
            self.client
                .request_geolocation(GeolocationClientRequest::StopWatch, id, &document);
        } else if self.geolocation.active_id.get() == Some(id) {
            self.client
                .request_geolocation(GeolocationClientRequest::CancelPosition, id, &document);
            self.start_next_geolocation_request();
        }
    }

    fn start_next_geolocation_request(&self) {
        let next = self
            .geolocation
            .pending
            .borrow()
            .iter()
            .find(|(_, request)| !request.is_watch)
            .map(|(id, request)| (*id, request.document.clone()));
        self.geolocation.active_id.set(next.as_ref().map(|(id, _)| *id));
        if let Some((id, document)) = next {
            self.client
                .request_geolocation(GeolocationClientRequest::Position, id, &document);
        }
    }

    pub(crate) fn emulated_position_data(&self) -> EmulatedPositionData {
        *self.geolocation.emulated_position_data.borrow()
    }

    /// https://w3c.github.io/geolocation/#dfn-set-emulated-position-data
    pub(crate) fn set_emulated_position_data(&self, vm: &Vm, data: EmulatedPositionData) {
        *self.geolocation.emulated_position_data.borrow_mut(vm) = data;

        let observers = MarkedVec::new(vm);
        for (watch_id, geolocation) in self.geolocation.emulated_position_data_observers.borrow().iter() {
            observers.push((*geolocation, *watch_id));
        }
        for (geolocation, watch_id) in (0..).map_while(|index| observers.get(index)) {
            Geolocation::emulated_position_data_changed(geolocation, vm, watch_id);
        }
    }

    /// Has the watch hear of changes of the emulated position data.
    pub(crate) fn observe_emulated_position_data(&self, vm: &Vm, geolocation: Ref<Geolocation>, watch_id: u32) {
        let mut observers = self.geolocation.emulated_position_data_observers.borrow_mut(vm);
        observers.insert(watch_id, geolocation);
    }

    pub(crate) fn stop_observing_emulated_position_data(&self, vm: &Vm, watch_id: u32) {
        let mut observers = self.geolocation.emulated_position_data_observers.borrow_mut(vm);
        observers.remove(&watch_id);
    }
}

/// The client answers the request with the ID, or tells the watch with it of a significant change.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_receive_geolocation_position(
    page: PageStateRef,
    id: u64,
    result: &GeolocationPositionResult,
) {
    let vm = Vm::of_this_thread();
    let is_denied = result.error_code() == Some(GeolocationPositionErrorCode::PermissionDenied);
    let geolocation = &page.geolocation;
    let completed = MarkedVec::new(vm);
    {
        let mut pending = geolocation.pending.borrow_mut(vm);
        let Some(request) = pending.get(&id) else {
            return;
        };
        if request.is_watch {
            completed.push(request.request);
            if is_denied {
                pending.remove(&id);
            }
        } else {
            if geolocation.active_id.get() != Some(id) {
                return;
            }
            // A position, or a failure to get one, is the same answer for every document on the page, so the queued
            // requests complete with it too. A denial is the answer for the requesting document alone, so the others stay
            // queued, and the next of them is sent.
            let document = request.document.as_ptr();
            pending.retain(|_, request| {
                let stays = request.is_watch || (is_denied && request.document.as_ptr() != document);
                if !stays {
                    completed.push(request.request);
                }
                stays
            });
            geolocation.active_id.set(None);
        }
    }
    if geolocation.active_id.get().is_none() {
        page.start_next_geolocation_request();
    }
    for request in (0..).map_while(|index| completed.get(index)) {
        PositionRequest::receive_position(request, vm, result);
    }
}

/// The UI process sets the emulated position data, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_set_emulated_position_data(page: PageStateRef, data: Option<&GeolocationPositionResult>) {
    let vm = Vm::of_this_thread();
    let data = match data {
        None => EmulatedPositionData::None,
        Some(data) => match data.error_code() {
            Some(code) => EmulatedPositionData::Error(code),
            None => EmulatedPositionData::Coordinates(GeolocationCoordinates::create(vm, &data.coordinates)),
        },
    };
    page.set_emulated_position_data(vm, data);
}
