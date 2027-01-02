/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The requests of the documents of a page for the position of the device, https://w3c.github.io/geolocation/, which the
//! page client answers, and the position that a test has the page answer them with instead.

use core::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use libjs_rust::api::{CellRoot, GcRefCell, MarkedVec, Trace, Vm};
use libsnapshot_rust::field::AtRest;

use super::page_client::RequestScope;
use super::state::{PageState, PageStateRef};
use crate::bindings::interface::{Ref, allocate};
use crate::dom::document::CppDocument;
use crate::geolocation::geolocation::{Geolocation, GeolocationPositionResult, PositionRequest, PositionRequestRef};
use crate::geolocation::geolocation_coordinates::GeolocationCoordinates;
use crate::geolocation::geolocation_position_error_code::GeolocationPositionErrorCode;
use crate::ipc_types::WebView_GeolocationPositionData;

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
    /// Cancels the request that the client has not answered yet, if any, as it is dropped.
    #[gc(untraced)]
    active_request: RefCell<Option<RequestScope>>,
    /// NB: The top-level traversable's, which the UI process tells every page representing it.
    emulated_position_data: GcRefCell<EmulatedPositionData>,
    /// The watches that wait for a change of the emulated position data, by their IDs, which are unique among all the
    /// Geolocation objects.
    emulated_position_data_observers: GcRefCell<BTreeMap<u32, Ref<Geolocation>>>,
}

impl AtRest for GeolocationRequests {
    fn is_at_rest(&self) -> bool {
        self.pending.borrow().is_empty() && self.emulated_position_data_observers.borrow().is_empty()
    }
}

impl PageState {
    /// Asks for the position of the device, for a step "try to acquire position data from the underlying system". Answers
    /// the ID to cancel the request with. A watch is answered with every significant change until then.
    pub(crate) fn request_geolocation_position(
        page: PageStateRef,
        vm: &Vm,
        document: CppDocument,
        request: PositionRequestRef,
        is_watch: bool,
    ) -> u64 {
        let id = page.geolocation.next_id.replace(page.geolocation.next_id.get() + 1);
        if is_watch {
            page.client.start_geolocation_position_watch(id, &document);
        }
        let pending_request = PendingRequest {
            request,
            document,
            is_watch,
        };
        page.geolocation.pending.borrow_mut(vm).insert(id, pending_request);
        if !is_watch && page.geolocation.active_id.get().is_none() {
            Self::start_next_geolocation_request(page);
        }
        id
    }

    pub(crate) fn cancel_geolocation_position_request(page: PageStateRef, vm: &Vm, id: u64) {
        let removed = page.geolocation.pending.borrow_mut(vm).remove(&id);
        let Some(PendingRequest { is_watch, .. }) = removed else {
            return;
        };
        if is_watch {
            page.client.stop_geolocation_position_watch(id);
        } else if page.geolocation.active_id.get() == Some(id) {
            page.geolocation.active_request.take();
            Self::start_next_geolocation_request(page);
        }
    }

    fn start_next_geolocation_request(page: PageStateRef) {
        let next = page
            .geolocation
            .pending
            .borrow()
            .iter()
            .find(|(_, request)| !request.is_watch)
            .map(|(id, request)| (*id, request.document.clone()));
        page.geolocation.active_id.set(next.as_ref().map(|(id, _)| *id));
        if let Some((id, document)) = next {
            let scope = RequestScope::new();
            let root = CellRoot::new(page);
            page.client
                .request_geolocation_position(id, &document, &scope, move |answer| {
                    let result = answer.and_then(|answer| position_result(answer.position, answer.error_code));
                    let result = result.unwrap_or(Err(GeolocationPositionErrorCode::PositionUnavailable));
                    receive_geolocation_position(root.cell(), id, &result);
                });
            page.geolocation.active_request.replace(Some(scope));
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

/// None if there is neither an error nor a position.
pub(super) fn position_result(
    position: WebView_GeolocationPositionData,
    error_code: Option<u16>,
) -> Option<GeolocationPositionResult> {
    if let Some(code) = error_code {
        return Some(Err(GeolocationPositionErrorCode::from_u16(code)));
    }
    Some(Ok(GeolocationCoordinates {
        accuracy: position.accuracy?,
        latitude: position.latitude?,
        longitude: position.longitude?,
        altitude: position.altitude,
        altitude_accuracy: position.altitude_accuracy,
        heading: position.heading,
        speed: position.speed,
    }))
}

/// The client answers the request with the ID, or tells the watch with it of a significant change.
pub(super) fn receive_geolocation_position(page: PageStateRef, id: u64, result: &GeolocationPositionResult) {
    let vm = Vm::of_this_thread();
    let is_denied = matches!(result, Err(GeolocationPositionErrorCode::PermissionDenied));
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
        PageState::start_next_geolocation_request(page);
    }
    for request in (0..).map_while(|index| completed.get(index)) {
        PositionRequest::receive_position(request, vm, result);
    }
}

/// The UI process sets the emulated position data, or null.
pub(super) fn set_emulated_position_data(page: PageStateRef, data: Option<GeolocationPositionResult>) {
    let vm = Vm::of_this_thread();
    let data = match data {
        None => EmulatedPositionData::None,
        Some(Err(code)) => EmulatedPositionData::Error(code),
        Some(Ok(coordinates)) => EmulatedPositionData::Coordinates(allocate(vm, |_| coordinates)),
    };
    page.set_emulated_position_data(vm, data);
}

/// The page closes, so nothing waits for the position that it has asked for.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_cancel_geolocation_position_request(page: PageStateRef) {
    page.geolocation.active_request.take();
}
