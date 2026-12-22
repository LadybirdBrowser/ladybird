/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::browser::IdAllocator;
use crate::connection::Callback;
use crate::connection::Service;
use crate::ipc_types::hub_client::messages as events;
use crate::rust_panic::abort_on_panic;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(test), expect(dead_code, reason = "C++ constructs the variants"))]
pub enum PositionRequest {
    CurrentPosition,
    Watch,
}

pub(crate) struct Client {
    kind: PositionRequest,
    pub(crate) callbacks: Callback,
}

#[derive(Default)]
pub(crate) struct Geolocation {
    ids: IdAllocator,
    clients: RefCell<HashMap<u64, Rc<Client>>>,
}

impl Geolocation {
    fn start(&self, kind: PositionRequest, callbacks: Callback) -> u64 {
        let id = self.ids.next();
        self.clients
            .borrow_mut()
            .insert(id, Rc::new(Client { kind, callbacks }));
        id
    }

    fn stop(&self, id: u64) -> Option<PositionRequest> {
        let client = self.clients.borrow_mut().remove(&id)?;
        Some(client.kind)
    }

    // A client can stop its watch from either callback. Keep it alive until the call returns, even
    // for a one-shot request which must already be gone from the table at that point.
    pub(crate) fn for_delivery(&self, id: u64) -> Option<Rc<Client>> {
        let mut clients = self.clients.borrow_mut();
        let client = clients.get(&id)?;
        match client.kind {
            PositionRequest::CurrentPosition => clients.remove(&id),
            PositionRequest::Watch => Some(client.clone()),
        }
    }
}

/// # Safety
///
/// The provider must transfer its pair of success and error callbacks.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hub_start_position_request(
    service: &Service,
    kind: PositionRequest,
    callbacks: Callback,
) -> u64 {
    abort_on_panic(|| {
        let id = service.geolocation.start(kind, callbacks);
        match kind {
            PositionRequest::CurrentPosition => service.post(events::GeolocationRequestPosition { id }),
            PositionRequest::Watch => service.post(events::GeolocationStartWatching { id }),
        }
        id
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_stop_position_request(service: &Service, id: u64) {
    abort_on_panic(|| match service.geolocation.stop(id) {
        Some(PositionRequest::CurrentPosition) => service.post(events::GeolocationCancelPositionRequest { id }),
        Some(PositionRequest::Watch) => service.post(events::GeolocationStopWatching { id }),
        None => (),
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_clear_position_requests(service: &Service) {
    abort_on_panic(|| drop(service.geolocation.clients.take()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::counting_callback;
    use std::cell::Cell;

    #[test]
    fn current_position_is_removed_before_delivering_success_or_error() {
        let clients = Geolocation::default();
        let destroyed = Rc::new(Cell::new(0));
        let id = clients.start(PositionRequest::CurrentPosition, counting_callback(&destroyed));
        let delivery = clients.for_delivery(id).unwrap();
        assert!(clients.for_delivery(id).is_none());
        assert!(clients.stop(id).is_none());
        assert_eq!(destroyed.get(), 0);
        drop(delivery);
        assert_eq!(destroyed.get(), 1);
    }

    #[test]
    fn a_watch_can_be_stopped_while_delivering_an_update() {
        let clients = Geolocation::default();
        let destroyed = Rc::new(Cell::new(0));
        let watch = clients.start(PositionRequest::Watch, counting_callback(&destroyed));
        let once = clients.start(PositionRequest::CurrentPosition, counting_callback(&destroyed));
        assert!(clients.for_delivery(watch).is_some());
        let delivery = clients.for_delivery(watch).unwrap();
        assert!(matches!(clients.stop(watch), Some(PositionRequest::Watch)));
        assert!(clients.for_delivery(watch).is_none());
        assert_eq!(destroyed.get(), 0);
        drop(delivery);
        assert_eq!(destroyed.get(), 1);
        assert!(matches!(clients.stop(once), Some(PositionRequest::CurrentPosition)));
        assert!(clients.for_delivery(once).is_none());
        assert_eq!(destroyed.get(), 2);
    }
}
