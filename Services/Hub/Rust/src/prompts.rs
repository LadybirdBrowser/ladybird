/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Several callers can await the same system prompt. Only the first asks the UI. An answer completes
//! the whole group, including when a callback immediately starts another request.

use crate::browser::Browser;
use crate::connection::{Callback, Service};
use crate::rust_panic::abort_on_panic;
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
}

#[derive(Default)]
struct Prompt(RefCell<Vec<Callback>>);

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
    generation: Cell<u64>,
}

impl Device {
    fn new(authorization: CaptureAuthorization) -> Self {
        Self {
            authorization: Cell::new(authorization),
            pending: Prompt::default(),
            generation: Cell::new(1),
        }
    }

    fn update(&self, authorization: CaptureAuthorization, invoke: impl FnMut(*mut c_void)) {
        self.authorization.set(authorization);
        if authorization != CaptureAuthorization::NotDetermined {
            self.generation.set(self.generation.get() + 1);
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
) -> u64 {
    abort_on_panic(|| {
        let device = service
            .browser
            .capture
            .get()
            .expect("Capture authorizer is initialized")
            .device(device);
        if device.pending.request(callback) {
            device.generation.get()
        } else {
            0
        }
    })
}

// A change reported independently can already have completed this group.
#[unsafe(no_mangle)]
pub extern "C" fn hub_finish_capture_authorization(
    service: &Service,
    device: CaptureDevice,
    generation: u64,
    authorization: CaptureAuthorization,
) {
    abort_on_panic(|| {
        if let Some(authorizer) = service.browser.capture.get()
            && authorizer.device(device).generation.get() == generation
        {
            service.update_capture_authorization(device, authorization);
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
