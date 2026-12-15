/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::browser::Browser;
use crate::geolocation::Geolocation;
use crate::ipc_types::{hub_client, hub_server};
use crate::prompts::Prompt;
use crate::replies::Replies;
use crate::requests::Requests;
use crate::rust_panic::abort_on_panic;
use crate::ui::UiStartup;
use ak::Span;
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::LoopBoundWeak;
use libipc_rust::cpp_connection::RawAttachment;
use libipc_rust::transport::Transport;
use libipc_rust::transport_handle_ffi::{FfiTransportHandle, transport_from_ffi};
use libipc_rust::{Attachment, Connection, DispatcherSlot, EndpointMessage};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::{Rc, Weak};
use std::sync::Arc;

#[repr(C)]
pub struct PreparedClose {
    context: *mut c_void,
    finish: unsafe extern "C" fn(*mut c_void),
    destroy: unsafe extern "C" fn(*mut c_void),
}

impl PreparedClose {
    pub(crate) fn finish(self) {
        // SAFETY: The operation is called once with the context it was prepared with.
        unsafe { (self.finish)(self.context) }
    }
}

impl Drop for PreparedClose {
    fn drop(&mut self) {
        // SAFETY: This owns the context even if the UI never finished the close.
        unsafe { (self.destroy)(self.context) }
    }
}

pub struct Service {
    pub(crate) browser: Rc<Browser>,
    pub(crate) replies: Replies,
    pub(crate) requests: Requests,
    pub(crate) geolocation: Geolocation,
    pub(crate) default_browser: Prompt,
    pub(crate) ui_startup: UiStartup,
    last_applied_settings_change_id: Cell<u64>,
    connection: Arc<Connection<hub_server::Endpoint, hub_client::Endpoint>>,
    dispatcher: DispatcherSlot<hub_server::Endpoint, hub_client::Endpoint>,
    pub(crate) prepared_closes: RefCell<HashMap<u64, PreparedClose>>,
}

impl Service {
    fn connect(browser: Rc<Browser>, transport: Transport) -> Rc<Self> {
        Rc::new_cyclic(|weak_self: &Weak<Service>| {
            let service = LoopBoundWeak::new(CoreEventLoop::current(), weak_self.clone());
            let (connection, dispatcher) = DispatcherSlot::connect(transport, move || {
                service.post(|mut service| {
                    let owner = service.clone();
                    owner.dispatcher.dispatch_arrived(&mut service);
                });
            });
            Self {
                browser,
                replies: Replies::default(),
                requests: Requests::default(),
                geolocation: Geolocation::default(),
                default_browser: Prompt::default(),
                ui_startup: UiStartup::default(),
                last_applied_settings_change_id: Cell::new(0),
                connection,
                dispatcher,
                prepared_closes: RefCell::default(),
            }
        })
    }

    pub(crate) fn post_encoded(&self, bytes: &[u8], attachments: Vec<Attachment>) {
        let _ = self.connection.post_encoded((bytes.to_vec(), attachments));
    }

    pub(crate) fn post(&self, message: impl EndpointMessage<Endpoint = hub_client::Endpoint>) {
        let _ = self.connection.post(message);
    }
}

/// # Safety
///
/// The main thread lends its reference from hub_create_browser and hands over the transport, with any
/// buffered bytes valid for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hub_connect(browser: *const Browser, handle: FfiTransportHandle) -> *const Service {
    abort_on_panic(|| {
        // SAFETY: The owner transfers the handle exactly once.
        match unsafe { transport_from_ffi(handle) } {
            Ok(transport) => {
                // SAFETY: The application still owns a reference. Give the connection one of its own.
                let browser = unsafe {
                    Rc::increment_strong_count(browser);
                    Rc::from_raw(browser)
                };
                Rc::into_raw(Service::connect(browser, transport))
            }
            Err(error) => {
                ak::warnln!("Could not connect to the UI: {}", error);
                std::ptr::null()
            }
        }
    })
}

/// # Safety
///
/// The caller gives back the reference returned by hub_connect on the application thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hub_disconnect(service: *const Service) {
    abort_on_panic(|| {
        // SAFETY: This is the one reference that was handed to C++ with Rc::into_raw.
        let service = unsafe { Rc::from_raw(service) };
        service.dispatcher.close();
    });
}

/// # Safety
///
/// The application thread borrows its live connection and the encoded event. All attachments are transferred.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hub_post_event(service: &Service, bytes: Span<'_, u8>, attachments: Span<'_, RawAttachment>) {
    abort_on_panic(|| {
        // SAFETY: The C++ encoder released each attachment to this call.
        let attachments = unsafe { RawAttachment::take_all(attachments.as_slice()) };
        service.post_encoded(bytes.as_slice(), attachments);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_applying_settings(service: &Service, change_id: u64) {
    service.last_applied_settings_change_id.set(change_id);
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_settings_changed(service: &Service, json: Span<'_, u8>) {
    abort_on_panic(|| {
        service.post(hub_client::messages::SettingsChanged {
            settings_json: libipc_rust::wire::ByteString(json.as_slice().to_vec()),
            last_applied_change_id: service.last_applied_settings_change_id.get(),
        });
    });
}
