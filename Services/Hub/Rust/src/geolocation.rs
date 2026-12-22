/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::browser::IdAllocator;
use crate::connection::{Callback, Service};
use crate::ipc_types::hub_client::messages as events;
use crate::rust_panic::abort_on_panic;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub(crate) struct Client {
    pub(crate) callbacks: Callback,
}

#[derive(Default)]
pub(crate) struct Geolocation {
    ids: IdAllocator,
    requests: RefCell<HashSet<u64>>,
    watches: RefCell<HashMap<u64, Rc<Client>>>,
}

impl Geolocation {
    fn request(&self) -> u64 {
        let id = self.ids.next();
        self.requests.borrow_mut().insert(id);
        id
    }

    fn take_request(&self, id: u64) -> bool {
        self.requests.borrow_mut().remove(&id)
    }

    fn watch(&self, callbacks: Callback) -> u64 {
        let id = self.ids.next();
        self.watches.borrow_mut().insert(id, Rc::new(Client { callbacks }));
        id
    }

    // A client can stop its watch from either callback.
    pub(crate) fn for_delivery(&self, id: u64) -> Option<Rc<Client>> {
        self.watches.borrow().get(&id).cloned()
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_start_position_request(service: &Service) -> u64 {
    abort_on_panic(|| service.geolocation.request())
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_take_position_request(service: &Service, id: u64) -> bool {
    abort_on_panic(|| service.geolocation.take_request(id))
}

/// # Safety
///
/// The provider transfers the watch's success and error callbacks.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hub_start_position_watch(service: &Service, callbacks: Callback) -> u64 {
    abort_on_panic(|| {
        let id = service.geolocation.watch(callbacks);
        service.post(events::GeolocationStartWatching { id });
        id
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_stop_position_watch(service: &Service, id: u64) {
    abort_on_panic(|| {
        if service.geolocation.watches.borrow_mut().remove(&id).is_some() {
            service.post(events::GeolocationStopWatching { id });
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_clear_position_requests(service: &Service) {
    abort_on_panic(|| {
        service.geolocation.requests.borrow_mut().clear();
        drop(service.geolocation.watches.take());
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::counting_callback;
    use std::cell::Cell;

    #[test]
    fn current_position_is_removed_before_delivering_success_or_error() {
        let clients = Geolocation::default();
        let id = clients.request();
        assert!(clients.for_delivery(id).is_none());
        assert!(clients.take_request(id));
        assert!(!clients.take_request(id));
    }

    #[test]
    fn a_watch_can_be_stopped_while_delivering_an_update() {
        let clients = Geolocation::default();
        let destroyed = Rc::new(Cell::new(0));
        let watch = clients.watch(counting_callback(&destroyed));
        let once = clients.request();
        assert!(clients.for_delivery(watch).is_some());
        let delivery = clients.for_delivery(watch).unwrap();
        assert!(clients.watches.borrow_mut().remove(&watch).is_some());
        assert!(clients.for_delivery(watch).is_none());
        assert_eq!(destroyed.get(), 0);
        drop(delivery);
        assert_eq!(destroyed.get(), 1);
        assert!(clients.take_request(once));
        assert!(clients.for_delivery(once).is_none());
        assert!(!clients.take_request(once));
    }
}
