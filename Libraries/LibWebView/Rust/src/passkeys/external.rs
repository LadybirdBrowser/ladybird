/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The requests to the authenticators that are not built in: one to the security keys, on a thread of its own, and one
//! to a phone, which comes through Bluetooth and a WebSocket.

use super::host::Host;
use super::prompts::PhonePromptState;
use super::{Passkeys, RequestId, WaitId};
use crate::hybrid::advert::TUNNEL_SUBPROTOCOL;
use crate::hybrid::session::{self as phone_session, Discovery, Session as PhoneSession, Step};
use crate::qr_code::QrCode;
use crate::rust_panic::abort_on_panic;
use crate::security_key::ctap::{Assertion, Attestation, Request, SecurityKeyError};
use crate::security_key::session::{self, Pin, Session};
use crate::security_key::{self, DeviceError, HidDevice, REPORT_SIZE, Report};
use ak::time::UnixDateTime;
use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// What an authenticator gave for a request.
pub enum Credentials {
    New(Attestation),
    /// The assertions of all the credentials that fit the request.
    Assertions(Vec<Assertion>),
}

struct Device {
    device: *mut c_void,
    id: u64,
    host: Host,
}

impl HidDevice for Device {
    fn id(&self) -> u64 {
        self.id
    }

    fn write_report(&mut self, report: &Report) -> Result<(), DeviceError> {
        // SAFETY: The device is open until this is dropped, and the report has REPORT_SIZE bytes.
        let was_written = unsafe { (self.host.write_report)(self.device, report.as_ptr()) };
        was_written.then_some(()).ok_or(DeviceError)
    }

    fn read_report(&mut self, timeout_in_milliseconds: u32) -> Result<Option<Report>, DeviceError> {
        let mut report = [0; REPORT_SIZE];
        // SAFETY: The device is open until this is dropped, and the report has room for REPORT_SIZE bytes.
        match unsafe { (self.host.read_report)(self.device, timeout_in_milliseconds, report.as_mut_ptr()) } {
            1 => Ok(Some(report)),
            0 => Ok(None),
            _ => Err(DeviceError),
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: The device came from `open_new_devices` and is not used again.
        unsafe { (self.host.close_device)(self.device) };
    }
}

unsafe extern "C" fn add_device(devices: *mut c_void, device: *mut c_void, id: u64) {
    // SAFETY: `devices` is the list that `open_new_devices()` below gave for the call.
    unsafe { (*devices.cast::<Vec<(*mut c_void, u64)>>()).push((device, id)) };
}

/// The security keys of the machine, on the thread of a session.
struct SecurityKeyHost {
    host: Host,
    epoch: Instant,
    is_cancelled: Arc<AtomicBool>,
}

impl security_key::Host for SecurityKeyHost {
    fn open_new_devices(&mut self, known_device_ids: &HashSet<u64>) -> Vec<Box<dyn HidDevice>> {
        let known_device_ids: Vec<u64> = known_device_ids.iter().copied().collect();
        let mut devices: Vec<(*mut c_void, u64)> = Vec::new();
        // SAFETY: The ids and the list live for the call, and `add_device` takes that list.
        unsafe {
            (self.host.open_new_devices)(
                known_device_ids.as_ptr(),
                known_device_ids.len(),
                (&raw mut devices).cast(),
                add_device,
            );
        }
        let host = self.host;
        let open = |(device, id)| Box::new(Device { device, id, host }) as Box<dyn HidDevice>;
        devices.into_iter().map(open).collect()
    }

    fn now_in_milliseconds(&mut self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn sleep(&mut self, milliseconds: u32) {
        std::thread::sleep(Duration::from_millis(u64::from(milliseconds)));
    }

    fn is_cancelled(&mut self) -> bool {
        self.is_cancelled.load(Ordering::SeqCst)
    }

    fn fill_with_random(&mut self, bytes: &mut [u8]) {
        libcrypto_rust::fill_with_random(bytes).expect("the system gives random bytes");
    }
}

struct SecurityKeyJob {
    /// NB: This is for the event loop that started the job only.
    passkeys: *const Passkeys,
    wait: WaitId,
    host: SecurityKeyHost,
    request: Request,
    /// NB: The PIN does not stay in memory after its use.
    pin: Option<Pin>,
    is_beside_another_authenticator: bool,
    outcome: Option<session::Outcome>,
}

unsafe extern "C" fn run_security_key_job(job: *mut c_void) {
    abort_on_panic(|| {
        // SAFETY: The job is that of `start_security_key_session()`, and only the thread uses it now.
        let job = unsafe { &mut *job.cast::<SecurityKeyJob>() };
        let pin = job.pin.take();
        let session = Session::new(&job.request, pin.as_ref(), &mut job.host)
            .beside_another_authenticator(job.is_beside_another_authenticator);
        job.outcome = Some(session.run());
    });
}

unsafe extern "C" fn security_key_job_is_done(job: *mut c_void) {
    abort_on_panic(|| {
        // SAFETY: The job is that of `start_security_key_session()`, and the thread is done with it.
        let job = unsafe { Box::from_raw(job.cast::<SecurityKeyJob>()) };
        // SAFETY: This is the event loop that the manager lives on, for as long as the process does.
        let passkeys = unsafe { &*job.passkeys };
        let (result, device_that_wants_pin) = match job.outcome {
            Some(session::Outcome::Attestation(attestation)) => (Ok(Credentials::New(attestation)), None),
            Some(session::Outcome::Assertions(assertions)) => (Ok(Credentials::Assertions(assertions)), None),
            Some(session::Outcome::Failed {
                error,
                device_that_wants_pin,
            }) => (Err(error), device_that_wants_pin),
            Some(session::Outcome::Cancelled) | None => return,
        };
        passkeys.security_key_answered(job.wait, result, device_that_wants_pin);
    });
}

/// One request to the security keys that are connected, or that the user connects while it waits. The keys no longer
/// wait for the user when this is dropped, and the request then gives no result.
pub struct SecurityKeyRequest {
    is_cancelled: Arc<AtomicBool>,
}

impl SecurityKeyRequest {
    pub fn start(
        passkeys: &Passkeys,
        wait: WaitId,
        request: Request,
        pin: Option<Pin>,
        is_beside_another_authenticator: bool,
    ) -> Self {
        let is_cancelled = Arc::new(AtomicBool::new(false));
        let job = Box::new(SecurityKeyJob {
            passkeys,
            wait,
            host: SecurityKeyHost {
                host: passkeys.host,
                epoch: Instant::now(),
                is_cancelled: is_cancelled.clone(),
            },
            request,
            pin,
            is_beside_another_authenticator,
            outcome: None,
        });
        // SAFETY: Both functions take the job, one after the other, and the second one takes it back.
        unsafe {
            (passkeys.host.run_on_thread)(
                Box::into_raw(job).cast(),
                run_security_key_job,
                security_key_job_is_done,
            );
        }
        Self { is_cancelled }
    }
}

impl Drop for SecurityKeyRequest {
    fn drop(&mut self) {
        self.is_cancelled.store(true, Ordering::SeqCst);
    }
}

enum PhoneState {
    /// The user has a QR code to scan, and no phone answered yet.
    Discovering(Box<Discovery>),
    Connected(Box<PhoneSession>),
    Done,
}

/// What came in for a request to a phone.
pub enum PhoneEvent<'a> {
    /// What the machine can do with Bluetooth changed.
    BluetoothChanged(PhonePromptState),
    /// The service data of an advert. Every device near the machine can send one.
    Advert(&'a [u8]),
    TunnelOpened,
    /// NB: Every message of the protocol is a binary one.
    Message(&'a [u8]),
    TunnelFailed,
}

/// One request to a phone, over the hybrid transport of CTAP 2.2. The phone is told when this is dropped before the
/// request is over.
pub struct Phone {
    host: Host,
    request: RequestId,
    wait: WaitId,
    state: PhoneState,
}

impl Phone {
    /// Starts the request, and gives the QR code for the user to scan: a byte for each module, row by row, that is one
    /// for a dark module. There is nothing where the machine cannot listen for the phone.
    pub fn start(host: Host, request_id: RequestId, wait: WaitId, request: Request) -> Option<(Box<Self>, Vec<u8>)> {
        let discovery = Discovery::new(request).ok()?;
        let time = u64::try_from(UnixDateTime::now().seconds_since_epoch()).unwrap_or(0);
        let code = QrCode::encode(&discovery.qr_url(time).ok()?)?;
        let size = code.size();
        let modules = (0..size * size)
            .map(|index| u8::from(code.is_dark(index % size, index / size)))
            .collect();
        let phone = Box::new(Self {
            host,
            request: request_id,
            wait,
            state: PhoneState::Discovering(Box::new(discovery)),
        });
        host.listen_for_phone(wait).then_some((phone, modules))
    }

    /// Goes on after the event, and gives the result when that is the last one.
    pub fn handle(&mut self, event: &PhoneEvent) -> Option<Result<Credentials, SecurityKeyError>> {
        let show = |state| self.host.show_phone_prompt_state(self.request, state);
        let step = match (event, &mut self.state) {
            // NB: After a phone answered, the adapter has no part in the ceremony.
            (PhoneEvent::BluetoothChanged(state), PhoneState::Discovering(_)) => {
                show(*state);
                return None;
            }
            (PhoneEvent::Advert(service_data), PhoneState::Discovering(discovery)) => {
                // NB: Only the advert of a phone that scanned the QR code gives a tunnel to open.
                let advert = discovery.read_advert(service_data)?;
                let PhoneState::Discovering(discovery) = std::mem::replace(&mut self.state, PhoneState::Done) else {
                    return None;
                };
                let Ok(session) = discovery.connect(&advert) else {
                    return Some(Err(SecurityKeyError::Failed));
                };
                show(PhonePromptState::Connecting);
                if !self
                    .host
                    .open_tunnel(self.wait, session.tunnel_url(), TUNNEL_SUBPROTOCOL)
                {
                    return Some(Err(SecurityKeyError::Failed));
                }
                self.state = PhoneState::Connected(Box::new(session));
                return None;
            }
            (PhoneEvent::TunnelOpened, PhoneState::Connected(session)) => session.tunnel_opened(),
            (PhoneEvent::Message(message), PhoneState::Connected(session)) => session.receive(message),
            (PhoneEvent::TunnelFailed, PhoneState::Connected(_)) => {
                self.state = PhoneState::Done;
                return Some(Err(SecurityKeyError::Failed));
            }
            _ => return None,
        };

        let (outcome, last_message) = match step {
            Step::Wait => (None, None),
            Step::Send(message) => (None, Some(message)),
            Step::Done { outcome, last_message } => (Some(outcome), last_message),
        };
        if let Some(message) = last_message {
            self.host.send_to_phone(self.wait, &message);
        }
        let Some(outcome) = outcome else {
            if matches!(event, PhoneEvent::TunnelOpened) {
                show(PhonePromptState::WaitingForUser);
            }
            return None;
        };
        self.state = PhoneState::Done;
        Some(match outcome {
            phone_session::Outcome::Attestation(attestation) => Ok(Credentials::New(attestation)),
            phone_session::Outcome::Assertions(assertions) => Ok(Credentials::Assertions(assertions)),
            phone_session::Outcome::Failed(error) => Err(error),
        })
    }
}

impl Drop for Phone {
    fn drop(&mut self) {
        if let PhoneState::Connected(session) = &mut self.state
            && let Some(last_message) = session.cancel()
        {
            self.host.send_to_phone(self.wait, &last_message);
        }
        self.host.close_phone(self.wait);
    }
}
