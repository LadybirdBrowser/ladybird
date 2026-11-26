/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI through which Hub hosts a browsing session's IndexedDB backend. Requests arrive as the bytes an agent
//! encoded, and events leave as one buffer of encoded events per client.

use core::ffi::c_void;

use libipc_rust::wire::{Decoder, Encoder};

use crate::indexed_db::backend::inspection::Inspection;
use crate::indexed_db::backend::{Backend, ClientId, Error, ErrorKind, Event, Limits, Request};
use crate::rust_panic::abort_on_panic;

pub struct IndexedDbBackend(Backend);

#[unsafe(no_mangle)]
pub extern "C" fn rust_indexed_db_backend_create() -> *mut IndexedDbBackend {
    abort_on_panic(|| Box::into_raw(Box::new(IndexedDbBackend(Backend::new()))))
}

/// Bounds the bytes that every storage key's databases may take together, which the backend holds in memory.
///
/// # Safety
///
/// The backend must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_indexed_db_backend_set_session_limit(backend: *mut IndexedDbBackend, bytes: u64) {
    abort_on_panic(|| {
        // SAFETY: The caller lends a live backend.
        let backend = unsafe { &mut (*backend).0 };
        backend.set_limits(Limits {
            session: bytes,
            ..Limits::default()
        });
    });
}

/// # Safety
///
/// `backend` must come from `rust_indexed_db_backend_create()`, and not be used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_indexed_db_backend_destroy(backend: *mut IndexedDbBackend) {
    abort_on_panic(|| {
        // SAFETY: The caller hands over a backend it created.
        drop(unsafe { Box::from_raw(backend) });
    });
}

/// Binds a client the caller numbered to a storage key, which C++ derived from the agent's environment.
///
/// # Safety
///
/// `backend` must be live, and `storage_key` must lend `length` bytes of UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_indexed_db_backend_connect_client(
    backend: *mut IndexedDbBackend,
    client: ClientId,
    storage_key: *const u8,
    length: usize,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends a live backend and `length` bytes.
        let backend = unsafe { &mut *backend };
        let bytes = unsafe { ak::slice_from_raw_parts(storage_key, length) };
        backend
            .0
            .connect_client(client, String::from_utf8_lossy(bytes).into_owned());
    });
}

/// # Safety
///
/// `backend` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_indexed_db_backend_disconnect_client(backend: *mut IndexedDbBackend, client: ClientId) {
    abort_on_panic(|| {
        // SAFETY: The caller lends a live backend.
        unsafe { &mut *backend }.0.disconnect_client(client);
    });
}

/// Returns false if the request can't be decoded.
///
/// # Safety
///
/// `backend` must be live, and `bytes` must lend `length` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_indexed_db_backend_handle(
    backend: *mut IndexedDbBackend,
    client: ClientId,
    bytes: *const u8,
    length: usize,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends a live backend and `length` bytes.
        let backend = unsafe { &mut *backend };
        let bytes = unsafe { ak::slice_from_raw_parts(bytes, length) };
        let Ok(request) = Decoder::new(bytes, Vec::new()).decode::<Request>() else {
            return false;
        };
        backend.0.handle(client, request);
        true
    })
}

/// The most bytes that one message of events carries, unless a single event is larger.
const EVENTS_PER_MESSAGE_BUDGET: usize = 16 * 1024 * 1024;

/// The largest single event that goes out; a larger result fails its request instead, as LibIPC refuses a message
/// past 4 GiB.
const LARGEST_EVENT: usize = 1024 * 1024 * 1024;

fn encoded(event: &Event) -> Option<Vec<u8>> {
    let mut encoder = Encoder::new();
    encoder.encode(event).ok()?;
    Some(encoder.finish().0)
}

fn too_large(event: Event) -> Event {
    match event {
        Event::OperationSucceeded {
            transaction, request, ..
        } => Event::OperationFailed {
            transaction,
            request,
            error: Error::new(ErrorKind::Unknown, "The result is too large"),
        },
        event => event,
    }
}

/// Drains events in occurrence order, with one encoded list per client.
///
/// # Safety
///
/// `backend` must be live, and `callback` must not reenter the backend.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_indexed_db_backend_take_events(
    backend: *mut IndexedDbBackend,
    context: *mut c_void,
    callback: unsafe extern "C" fn(context: *mut c_void, client: ClientId, bytes: *const u8, length: usize),
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends a live backend.
        let backend = unsafe { &mut *backend };
        let mut per_client: Vec<(ClientId, Vec<Event>)> = Vec::new();
        for (client, event) in backend.0.take_events() {
            match per_client.iter_mut().find(|(entry, _)| *entry == client) {
                Some((_, events)) => events.push(event),
                None => per_client.push((client, vec![event])),
            }
        }
        let send = |client: ClientId, events: &[Vec<u8>]| {
            let mut encoder = Encoder::new();
            if encoder.encode_size(events.len()).is_err() {
                return;
            }
            let (mut bytes, _) = encoder.finish();
            for event in events {
                bytes.extend_from_slice(event);
            }
            // SAFETY: The callback borrows the bytes for the call.
            unsafe { callback(context, client, bytes.as_ptr(), bytes.len()) };
        };
        for (client, events) in per_client {
            let mut batch: Vec<Vec<u8>> = Vec::new();
            let mut batch_size = 0;
            for event in events {
                let Some(mut bytes) = encoded(&event) else {
                    continue;
                };
                if bytes.len() > LARGEST_EVENT {
                    let Some(replacement) = encoded(&too_large(event)) else {
                        continue;
                    };
                    bytes = replacement;
                }
                if !batch.is_empty() && batch_size + bytes.len() > EVENTS_PER_MESSAGE_BUDGET {
                    send(client, &batch);
                    batch.clear();
                    batch_size = 0;
                }
                batch_size += bytes.len();
                batch.push(bytes);
            }
            if !batch.is_empty() {
                send(client, &batch);
            }
        }
    });
}

/// Returns false if the inspection can't be decoded; the callback borrows the encoded result.
///
/// # Safety
///
/// `backend` must be live, `bytes` must lend `length` bytes, and `callback` must not reenter the backend.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_indexed_db_backend_inspect(
    backend: *mut IndexedDbBackend,
    client: ClientId,
    bytes: *const u8,
    length: usize,
    context: *mut c_void,
    callback: unsafe extern "C" fn(context: *mut c_void, bytes: *const u8, length: usize),
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends a live backend and `length` bytes.
        let backend = unsafe { &mut *backend };
        let bytes = unsafe { ak::slice_from_raw_parts(bytes, length) };
        let Ok(inspection) = Decoder::new(bytes, Vec::new()).decode::<Inspection>() else {
            return false;
        };
        let result = backend.0.inspect(client, inspection);
        let mut encoder = Encoder::new();
        if encoder.encode(&result).is_err() {
            return false;
        }
        let (bytes, _) = encoder.finish();
        // SAFETY: The callback borrows the bytes for the call.
        unsafe { callback(context, bytes.as_ptr(), bytes.len()) };
        true
    })
}
