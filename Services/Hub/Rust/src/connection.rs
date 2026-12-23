/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::browser::Browser;
use crate::geolocation::Geolocation;
use crate::ipc_types::{hub_client, hub_server};
use crate::requests::Requests;
use crate::rust_panic::abort_on_panic;
use crate::ui::UiStartup;
use ak::Span;
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::{LoopBoundWeak, ThreadBound};
use libipc_rust::cpp_connection::RawAttachment;
use libipc_rust::transport::{OutgoingPayload, Transport};
use libipc_rust::{AsyncMessage, Attachment, CallError, CallId, Connection, DispatcherSlot, EndpointMessage};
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

#[repr(C)]
pub struct Callback {
    object: *mut c_void,
    destroy: unsafe extern "C" fn(*mut c_void),
}

impl Callback {
    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.object
    }
}

impl Drop for Callback {
    fn drop(&mut self) {
        // SAFETY: The generated registration function supplies the destructor of the function it transfers.
        unsafe { (self.destroy)(self.object) };
    }
}

#[cfg(test)]
pub(crate) fn counting_callback(destroyed: &std::rc::Rc<Cell<u64>>) -> Callback {
    unsafe extern "C" fn destroy(context: *mut c_void) {
        // SAFETY: Each callback stores its own reference to the counter.
        let destroyed = unsafe { std::rc::Rc::from_raw(context.cast::<Cell<u64>>()) };
        destroyed.set(destroyed.get() + 1);
    }
    Callback {
        object: std::rc::Rc::into_raw(destroyed.clone()).cast_mut().cast(),
        destroy,
    }
}

pub struct Service {
    pub(crate) browser: Rc<Browser>,
    pub(crate) requests: Requests,
    pub(crate) geolocation: Geolocation,
    pub(crate) ui_startup: UiStartup,
    last_applied_settings_change_id: Cell<u64>,
    connection: Arc<Connection<hub_server::Endpoint, hub_client::Endpoint>>,
    dispatcher: DispatcherSlot<hub_server::Endpoint, hub_client::Endpoint>,
    pub(crate) prepared_closes: RefCell<HashMap<u64, PreparedClose>>,
}

impl Service {
    /// # Safety
    ///
    /// The application thread must lend its reference from hub_create_browser.
    pub(crate) unsafe fn connect(browser: *const Browser, transport: Transport) -> Rc<Self> {
        // SAFETY: The application still owns a reference. Give the connection one of its own.
        let browser = unsafe {
            Rc::increment_strong_count(browser);
            Rc::from_raw(browser)
        };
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
                requests: Requests::default(),
                geolocation: Geolocation::default(),
                ui_startup: UiStartup::default(),
                last_applied_settings_change_id: Cell::new(0),
                connection,
                dispatcher,
                prepared_closes: RefCell::default(),
            }
        })
    }

    /// Answers with the number that `hub_cancel_call()` takes, or 0 if the request was not sent.
    pub(crate) fn call_encoded<M: AsyncMessage<Endpoint = hub_client::Endpoint>>(
        &self,
        bytes: &[u8],
        attachments: Vec<Attachment>,
        view_id: Option<u64>,
        push_state: bool,
        callback: Callback,
        deliver: impl Fn(*mut c_void, Result<M::Response, CallError>) + 'static,
    ) -> u64 {
        let browser = Rc::downgrade(&self.browser);
        let complete = ThreadBound::new(move |response| {
            let Some(browser) = browser.upgrade() else { return };
            // A callback can close its own view. Keep it alive until the callback returns.
            let _view = if let Some(id) = view_id {
                let Some(view) = browser.find(id) else { return };
                Some(view)
            } else {
                None
            };
            deliver(callback.as_ptr(), response);
            if push_state && let Some(id) = view_id {
                browser.push_state(id);
            }
        });
        let result = self
            .connection
            .call_encoded::<M>(bytes.to_vec(), attachments, move |response| {
                complete.into_inner()(response);
            });
        match result {
            Ok(CallId(call_id)) => call_id,
            Err(unsent) => {
                CoreEventLoop::current().deferred_invoke_local(move || unsent.fail());
                0
            }
        }
    }

    pub(crate) fn post_encoded(&self, bytes: &[u8], attachments: Vec<Attachment>) {
        // The C++ encoder lends its buffer for this call. Copy only if the transport needs to keep it.
        let payload = OutgoingPayload::Lent {
            bytes,
            hand_over: &mut || Box::new(bytes.to_vec()),
        };
        let _ = self.connection.post_encoded(payload, attachments);
    }

    pub(crate) fn post(&self, message: impl EndpointMessage<Endpoint = hub_client::Endpoint>) {
        let _ = self.connection.post(message);
    }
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
pub extern "C" fn hub_cancel_call(service: &Service, call_id: u64) {
    abort_on_panic(|| service.connection.cancel_call(CallId(call_id)));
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
