/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Several callers can await the same system prompt. Only the first asks the UI. An answer completes
//! the whole group, including when a callback immediately starts another request.

use crate::browser::Browser;
use crate::connection::Callback;
use crate::connection::Service;
use crate::ipc_types::hub_client::messages as events;
use crate::ipc_types::hub_server::messages::DefaultBrowserMakeDefaultFinished;
use crate::rust_panic::abort_on_panic;
use ak::Span;
use libipc_rust::{Decode, Encode};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;

/// cbindgen:ignore
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Encode, Decode)]
pub enum CaptureDevice {
    Microphone,
    Camera,
}

/// cbindgen:ignore
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum CaptureAuthorization {
    NotDetermined,
    Authorized,
    Denied,
}

unsafe extern "C" {
    pub fn hub_ensure_capture_authorizer();
    pub fn hub_complete_capture_request(callback: *mut c_void, authorization: CaptureAuthorization);
    pub fn hub_complete_default_browser_request(
        callback: *mut c_void,
        failed: bool,
        has_message: bool,
        message: Span<'_, u8>,
    );
}

#[derive(Default)]
pub(crate) struct Prompt(RefCell<Vec<Callback>>);

impl Prompt {
    fn request(&self, callback: Callback) -> bool {
        let mut pending = self.0.borrow_mut();
        pending.push(callback);
        pending.len() == 1
    }

    fn complete(&self, mut invoke: impl FnMut(*mut c_void)) {
        for callback in self.0.take() {
            invoke(callback.as_ptr());
        }
    }
}

struct Device {
    authorization: Cell<CaptureAuthorization>,
    pending: Prompt,
}

impl Device {
    fn new(authorization: CaptureAuthorization) -> Self {
        Self {
            authorization: Cell::new(authorization),
            pending: Prompt::default(),
        }
    }

    fn update(&self, authorization: CaptureAuthorization, invoke: impl FnMut(*mut c_void)) {
        self.authorization.set(authorization);
        if authorization != CaptureAuthorization::NotDetermined {
            self.pending.complete(invoke);
        }
    }
}

pub(crate) struct CaptureAuthorizer {
    microphone: Device,
    camera: Device,
}

impl CaptureAuthorizer {
    fn device(&self, device: CaptureDevice) -> &Device {
        match device {
            CaptureDevice::Microphone => &self.microphone,
            CaptureDevice::Camera => &self.camera,
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_initialize_capture_authorizer(
    browser: &Browser,
    microphone: CaptureAuthorization,
    camera: CaptureAuthorization,
) {
    abort_on_panic(|| {
        let authorizer = CaptureAuthorizer {
            microphone: Device::new(microphone),
            camera: Device::new(camera),
        };
        assert!(browser.capture.set(authorizer).is_ok());
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_capture_authorization(browser: &Browser, device: CaptureDevice) -> CaptureAuthorization {
    abort_on_panic(|| {
        browser
            .capture
            .get()
            .expect("Capture authorizer is initialized")
            .device(device)
            .authorization
            .get()
    })
}

/// # Safety
///
/// The capture authorizer must supply an owned authorization callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hub_request_capture_authorization(
    service: &Service,
    device: CaptureDevice,
    callback: Callback,
) {
    abort_on_panic(|| {
        let authorizer = service
            .browser
            .capture
            .get()
            .expect("Capture authorizer is initialized");
        if authorizer.device(device).pending.request(callback) {
            service.post(events::CaptureRequestAuthorization { device });
        }
    });
}

/// # Safety
///
/// The default browser proxy must supply an owned result callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hub_make_default_browser(service: &Service, callback: Callback) {
    abort_on_panic(|| {
        if service.default_browser.request(callback) {
            service.post(events::DefaultBrowserMakeDefault);
        }
    });
}

impl Service {
    pub(crate) fn update_capture_authorization(&self, device: CaptureDevice, authorization: CaptureAuthorization) {
        // The authorizer starts from what the UI reported at startup. Create it before applying a change.
        // SAFETY: The application owns the browser and runs on this thread.
        unsafe { hub_ensure_capture_authorizer() };
        if let Some(authorizer) = self.browser.capture.get() {
            authorizer.device(device).update(authorization, |callback| {
                // SAFETY: Only hub_request_capture_authorization registers callbacks here.
                unsafe { hub_complete_capture_request(callback, authorization) };
            });
        }
    }

    pub(crate) fn finish_making_default(&self, result: DefaultBrowserMakeDefaultFinished) {
        let message = result.system_message.as_ref().map(|message| message.as_bytes());
        self.default_browser.complete(|callback| {
            // SAFETY: Only hub_make_default_browser registers these callbacks. The message lives through the call.
            unsafe {
                hub_complete_default_browser_request(
                    callback,
                    result.failed,
                    message.is_some(),
                    Span::new(message.unwrap_or_default()),
                );
            };
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::counting_callback;
    use std::rc::Rc;

    #[test]
    fn capture_devices_share_answers_only_with_requests_for_the_same_device() {
        let browser = Browser::default();
        hub_initialize_capture_authorizer(
            &browser,
            CaptureAuthorization::NotDetermined,
            CaptureAuthorization::Denied,
        );
        let capture = browser.capture.get().unwrap();
        let microphone = capture.device(CaptureDevice::Microphone);
        let camera = capture.device(CaptureDevice::Camera);
        let destroyed = Rc::new(Cell::new(0));
        assert!(microphone.pending.request(counting_callback(&destroyed)));
        assert!(!microphone.pending.request(counting_callback(&destroyed)));
        assert!(camera.pending.request(counting_callback(&destroyed)));
        microphone.update(CaptureAuthorization::NotDetermined, |_| panic!("still waiting"));
        assert_eq!(destroyed.get(), 0);

        let mut completed = 0;
        microphone.update(CaptureAuthorization::Authorized, |_| {
            assert_eq!(
                hub_capture_authorization(&browser, CaptureDevice::Microphone),
                CaptureAuthorization::Authorized
            );
            completed += 1;
        });
        assert_eq!(completed, 2);
        assert_eq!(destroyed.get(), 2);
        assert_eq!(
            hub_capture_authorization(&browser, CaptureDevice::Camera),
            CaptureAuthorization::Denied
        );
        camera.update(CaptureAuthorization::Denied, |_| completed += 1);
        assert_eq!(completed, 3);
        assert_eq!(destroyed.get(), 3);
    }

    #[test]
    fn a_request_from_a_completion_callback_starts_another_prompt() {
        let prompt = Prompt::default();
        let destroyed = Rc::new(Cell::new(0));
        assert!(prompt.request(counting_callback(&destroyed)));
        prompt.complete(|_| assert!(prompt.request(counting_callback(&destroyed))));
        assert_eq!(destroyed.get(), 1);
        prompt.complete(|_| {});
        assert_eq!(destroyed.get(), 2);
    }
}
