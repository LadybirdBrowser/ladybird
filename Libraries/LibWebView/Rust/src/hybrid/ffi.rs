/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI that LibWebView's C++ HybridSession runs a ceremony with a phone through. The C++ side has the Bluetooth
//! adapter and the WebSocket, and says here what came in.

use super::advert::TUNNEL_SUBPROTOCOL;
use super::session::{Discovery, Outcome, Session, Step};
use crate::ffi_bytes::FfiBytes;
use crate::qr_code::QrCode;
use crate::rust_panic::abort_on_panic;
use crate::security_key::ctap::{Request, SecurityKeyError};
use crate::security_key::ffi::{FfiAssertion, FfiAttestation, FfiGetAssertionRequest, FfiMakeCredentialRequest};
use std::ffi::c_void;

enum State {
    /// The user has a QR code to scan, and no phone answered yet.
    Discovering(Box<Discovery>),
    Connected(Box<Session>),
    Done,
}

/// One ceremony with a phone. It belongs to the thread that made it.
pub struct HybridCeremony {
    state: State,
}

fn new_ceremony(request: Request) -> *mut HybridCeremony {
    match Discovery::new(request) {
        Ok(discovery) => Box::into_raw(Box::new(HybridCeremony {
            state: State::Discovering(Box::new(discovery)),
        })),
        Err(_) => core::ptr::null_mut(),
    }
}

/// Starts a ceremony that makes a credential on a phone. There is nothing when the cryptography of the platform
/// failed.
///
/// # Safety
/// Every pointer of `request` points to as many items as the count or length beside it says.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_hybrid_ceremony_for_new_credential(
    request: &FfiMakeCredentialRequest,
) -> *mut HybridCeremony {
    // SAFETY: The caller says so.
    abort_on_panic(|| new_ceremony(unsafe { request.to_request() }))
}

/// Starts a ceremony that gets an assertion from a phone.
///
/// # Safety
/// As for `webview_hybrid_ceremony_for_new_credential()`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_hybrid_ceremony_for_assertion(
    request: &FfiGetAssertionRequest,
) -> *mut HybridCeremony {
    // SAFETY: The caller says so.
    abort_on_panic(|| new_ceremony(unsafe { request.to_request() }))
}

/// # Safety
/// `ceremony` came from one of the functions that start a ceremony, and is not used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_hybrid_ceremony_free(ceremony: *mut HybridCeremony) {
    abort_on_panic(|| {
        if !ceremony.is_null() {
            // SAFETY: The caller says so.
            drop(unsafe { Box::from_raw(ceremony) });
        }
    });
}

/// Gives the QR code that the user scans with the phone: a byte for each module, row by row, that is one for a dark
/// module. The time is in seconds since the Unix epoch. This says whether there is a QR code, which there is until a
/// phone answered.
///
/// # Safety
/// `on_qr_code` takes `context`. The modules live for that call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_hybrid_ceremony_qr_code(
    ceremony: &HybridCeremony,
    time: u64,
    context: *mut c_void,
    on_qr_code: unsafe extern "C" fn(context: *mut c_void, modules: FfiBytes, size: usize),
) -> bool {
    abort_on_panic(|| {
        let State::Discovering(discovery) = &ceremony.state else {
            return false;
        };
        let Some(code) = discovery.qr_url(time).ok().and_then(|url| QrCode::encode(&url)) else {
            return false;
        };
        let size = code.size();
        let modules: Vec<u8> = (0..size * size)
            .map(|index| u8::from(code.is_dark(index % size, index / size)))
            .collect();
        // SAFETY: The callback takes the context, and the modules live for the call.
        unsafe { on_qr_code(context, FfiBytes::from_slice(&modules), size) };
        true
    })
}

/// Takes the service data of a Bluetooth advert, and says whether the advert is from a phone that scanned the QR
/// code. The ceremony reads no advert after one that is. It then gives the URL and the subprotocol of the WebSocket
/// to open, or gives nothing when it failed, which is the end of the ceremony.
///
/// # Safety
/// `service_data` points to as many bytes as its length says. `on_tunnel` takes `context`, and what it gets lives
/// for that call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_hybrid_ceremony_read_advert(
    ceremony: &mut HybridCeremony,
    service_data: FfiBytes,
    context: *mut c_void,
    on_tunnel: unsafe extern "C" fn(context: *mut c_void, url: FfiBytes, subprotocol: FfiBytes),
) -> bool {
    abort_on_panic(|| {
        let State::Discovering(discovery) = &ceremony.state else {
            return false;
        };
        // SAFETY: The caller says so.
        let Some(advert) = discovery.read_advert(unsafe { service_data.as_slice() }) else {
            return false;
        };
        let State::Discovering(discovery) = std::mem::replace(&mut ceremony.state, State::Done) else {
            return false;
        };
        let Ok(session) = discovery.connect(&advert) else {
            return true;
        };
        // SAFETY: The callback takes the context, and the strings live for the call.
        unsafe {
            on_tunnel(
                context,
                FfiBytes::from_slice(session.tunnel_url().as_bytes()),
                FfiBytes::from_slice(TUNNEL_SUBPROTOCOL.as_bytes()),
            );
        }
        ceremony.state = State::Connected(Box::new(session));
        true
    })
}

/// How the ceremony gives what it has for the C++ side. Every function takes `context`, and what it gets lives for
/// the call.
#[repr(C)]
pub struct FfiHybridCallbacks {
    pub context: *mut c_void,
    /// Sends a binary message through the tunnel.
    pub send: unsafe extern "C" fn(context: *mut c_void, message: FfiBytes),
    pub on_attestation: unsafe extern "C" fn(context: *mut c_void, attestation: &FfiAttestation),
    pub on_assertion: unsafe extern "C" fn(context: *mut c_void, assertion: &FfiAssertion),
}

#[repr(u8)]
pub enum FfiHybridStepKind {
    /// The ceremony waits for the next message of the tunnel.
    Wait,
    /// The ceremony is over, and the attestation, or each assertion, went to its callback. The tunnel can close.
    Succeeded,
    /// The ceremony is over. The tunnel can close.
    Failed,
}

#[repr(C)]
pub struct FfiHybridStep {
    pub kind: FfiHybridStepKind,
    /// Why a ceremony that failed gave no credential.
    pub error: SecurityKeyError,
}

impl FfiHybridStep {
    fn of(kind: FfiHybridStepKind) -> Self {
        Self {
            kind,
            error: SecurityKeyError::Failed,
        }
    }
}

/// # Safety
/// The functions of `callbacks` can be called with its context.
unsafe fn do_step(ceremony: &mut HybridCeremony, step: Step, callbacks: &FfiHybridCallbacks) -> FfiHybridStep {
    let send = |message: &[u8]| {
        // SAFETY: The caller says so, and the message lives for the call.
        unsafe { (callbacks.send)(callbacks.context, FfiBytes::from_slice(message)) }
    };
    let (outcome, last_message) = match step {
        Step::Wait => return FfiHybridStep::of(FfiHybridStepKind::Wait),
        Step::Send(message) => {
            send(&message);
            return FfiHybridStep::of(FfiHybridStepKind::Wait);
        }
        Step::Done { outcome, last_message } => (outcome, last_message),
    };
    ceremony.state = State::Done;
    if let Some(last_message) = last_message {
        send(&last_message);
    }
    match outcome {
        Outcome::Attestation(attestation) => {
            // SAFETY: The caller says so, and the attestation lives for the call.
            unsafe { (callbacks.on_attestation)(callbacks.context, &FfiAttestation::of(&attestation)) };
            FfiHybridStep::of(FfiHybridStepKind::Succeeded)
        }
        Outcome::Assertions(assertions) => {
            for assertion in &assertions {
                // SAFETY: The caller says so, and the assertion lives for the call.
                unsafe { (callbacks.on_assertion)(callbacks.context, &FfiAssertion::of(assertion)) };
            }
            FfiHybridStep::of(FfiHybridStepKind::Succeeded)
        }
        Outcome::Failed(error) => FfiHybridStep {
            kind: FfiHybridStepKind::Failed,
            error,
        },
    }
}

/// The WebSocket to the tunnel is open.
///
/// # Safety
/// The functions of `callbacks` can be called with its context until this returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_hybrid_ceremony_tunnel_opened(
    ceremony: &mut HybridCeremony,
    callbacks: &FfiHybridCallbacks,
) -> FfiHybridStep {
    abort_on_panic(|| {
        let State::Connected(session) = &mut ceremony.state else {
            return FfiHybridStep::of(FfiHybridStepKind::Wait);
        };
        let step = session.tunnel_opened();
        // SAFETY: The caller says so.
        unsafe { do_step(ceremony, step, callbacks) }
    })
}

/// A binary message came through the tunnel.
///
/// # Safety
/// `message` points to as many bytes as its length says. The functions of `callbacks` can be called with its context
/// until this returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_hybrid_ceremony_receive(
    ceremony: &mut HybridCeremony,
    message: FfiBytes,
    callbacks: &FfiHybridCallbacks,
) -> FfiHybridStep {
    abort_on_panic(|| {
        let State::Connected(session) = &mut ceremony.state else {
            return FfiHybridStep::of(FfiHybridStepKind::Wait);
        };
        // SAFETY: The caller says so.
        let step = session.receive(unsafe { message.as_slice() });
        // SAFETY: The caller says so.
        unsafe { do_step(ceremony, step, callbacks) }
    })
}

/// Ends the ceremony for a client that no longer wants its result. The phone gets a message that says so when it
/// can take one, and the tunnel can close after that.
///
/// # Safety
/// The functions of `callbacks` can be called with its context until this returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_hybrid_ceremony_cancel(ceremony: &mut HybridCeremony, callbacks: &FfiHybridCallbacks) {
    abort_on_panic(|| {
        if let State::Connected(mut session) = std::mem::replace(&mut ceremony.state, State::Done)
            && let Some(last_message) = session.cancel()
        {
            // SAFETY: The caller says so, and the message lives for the call.
            unsafe { (callbacks.send)(callbacks.context, FfiBytes::from_slice(&last_message)) };
        }
    });
}
