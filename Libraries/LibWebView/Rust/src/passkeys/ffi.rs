/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI of the ceremonies. The browser process has one manager, which lives on its main event loop for as long as
//! the process does.

use super::external::PhoneEvent;
use super::host::Host;
use super::prompts::PhonePromptState;
use super::{DocumentId, Event, Operation, PageId, Passkeys, RequestId, WaitId};
use crate::authenticator::{self, AuthenticatorAttachment};
use crate::ceremony::{GetAssertionRequest, MakeCredentialRequest};
use crate::ffi_bytes::{FfiBytes, OnBytes};
use crate::rust_panic::abort_on_panic;
use crate::security_key::Secret;
use crate::security_key::ctap::{ResidentKeyRequirement, UserVerificationRequirement};
use ak::Utf16String;
use serde_json::{Value, json};
use std::ffi::c_void;

/// The result is never freed.
#[unsafe(no_mangle)]
pub extern "C" fn webview_passkeys_create(host: &Host) -> *const Passkeys {
    abort_on_panic(|| Box::into_raw(Box::new(Passkeys::new(*host))).cast_const())
}

/// What a page asks for. The credential IDs are those to exclude for a new credential, and those to allow for an
/// assertion. The fields after the user verification are those of a new credential, but for the last ones.
#[repr(C)]
pub struct FfiRequest<'a> {
    pub is_for_new_credential: bool,
    pub challenge: FfiBytes,
    pub rp_id: FfiBytes,
    pub credential_ids: *const FfiBytes,
    pub credential_id_count: usize,
    pub user_verification: UserVerificationRequirement,
    pub rp_name: Option<&'a Utf16String>,
    pub user_id: FfiBytes,
    pub user_name: Option<&'a Utf16String>,
    pub user_display_name: Option<&'a Utf16String>,
    pub public_key_algorithms: *const i32,
    pub public_key_algorithm_count: usize,
    pub has_authenticator_attachment: bool,
    pub authenticator_attachment: AuthenticatorAttachment,
    pub resident_key: ResidentKeyRequirement,
    /// Whether the mediation of a request for an assertion is conditional.
    pub is_conditional: bool,
    /// The time in milliseconds that the Relying Party is willing to wait.
    pub has_timeout: bool,
    pub timeout: u32,
}

impl FfiRequest<'_> {
    /// # Safety
    /// Every pointer points to as many items as the count or length beside it says.
    unsafe fn to_operation(&self) -> Operation {
        // SAFETY: The caller says so.
        unsafe {
            let credential_ids = ak::slice_from_raw_parts(self.credential_ids, self.credential_id_count)
                .iter()
                .map(|id| id.as_slice().to_vec())
                .collect();
            let challenge = self.challenge.as_slice().to_vec();
            let rp_id = self.rp_id.to_string_lossy();
            if !self.is_for_new_credential {
                return Operation::Get(GetAssertionRequest {
                    challenge,
                    rp_id,
                    allow_credential_ids: credential_ids,
                    user_verification: self.user_verification,
                    is_conditional: self.is_conditional,
                });
            }
            Operation::Create(MakeCredentialRequest {
                challenge,
                rp_id,
                rp_name: self.rp_name.cloned().unwrap_or_default(),
                user_id: self.user_id.as_slice().to_vec(),
                user_name: self.user_name.cloned().unwrap_or_default(),
                user_display_name: self.user_display_name.cloned().unwrap_or_default(),
                public_key_algorithms: ak::slice_from_raw_parts(
                    self.public_key_algorithms,
                    self.public_key_algorithm_count,
                )
                .to_vec(),
                exclude_credential_ids: credential_ids,
                authenticator_attachment: self
                    .has_authenticator_attachment
                    .then_some(self.authenticator_attachment),
                resident_key: self.resident_key,
                user_verification: self.user_verification,
            })
        }
    }
}

/// Starts a request of a page, which ends through `Host::end_request`, during the call or later. The page tells the
/// request from those of others for as long as it has requests, and nothing is read from it. This gives how long the
/// request can take, in milliseconds, or zero for one that waits until the user turns to it.
///
/// # Safety
/// Every pointer of `request` points to as many items as the count or length beside it says.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_passkeys_start_request(
    passkeys: &Passkeys,
    id: RequestId,
    page: *const c_void,
    document: DocumentId,
    request: &FfiRequest,
) -> u32 {
    abort_on_panic(|| {
        // SAFETY: The caller says so.
        let operation = unsafe { request.to_operation() };
        let timeout = request.has_timeout.then_some(request.timeout);
        passkeys.start_request(id, PageId(page), document, operation, timeout)
    })
}

/// Ends the request without an answer, if it is not over yet.
#[unsafe(no_mangle)]
pub extern "C" fn webview_passkeys_cancel_request(passkeys: &Passkeys, id: RequestId) {
    abort_on_panic(|| passkeys.cancel_request(id));
}

/// The user turned to a form control with the "webauthn" autofill detail token.
#[unsafe(no_mangle)]
pub extern "C" fn webview_passkeys_did_focus_field(passkeys: &Passkeys, page: *const c_void, document: DocumentId) {
    abort_on_panic(|| passkeys.did_focus_field(PageId(page), document));
}

/// What came of a wait. The comment says what goes with it.
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum FfiEventKind {
    /// The index of the option that the user chose.
    Chose,
    ChoseNothing,
    CancelledPrompt,
    /// The PIN, or no bytes when the user gave none.
    GavePin,
    OpenedStorage,
    /// One when the user is verified, and zero otherwise.
    VerifiedUser,
    Deferred,
    /// The `PhonePromptState` that says what the machine can do with Bluetooth.
    BluetoothChanged,
    /// The service data of a Bluetooth advert.
    Advert,
    TunnelOpened,
    /// The bytes of a binary message.
    TunnelMessage,
    TunnelFailed,
}

/// # Safety
/// `bytes` points to as many bytes as its length says.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_passkeys_did_happen(
    passkeys: &Passkeys,
    wait: WaitId,
    kind: FfiEventKind,
    number: u32,
    bytes: FfiBytes,
) {
    abort_on_panic(|| {
        // SAFETY: The caller says so.
        let bytes = unsafe { bytes.as_slice() };
        let event = match kind {
            FfiEventKind::Chose => Event::Chose(Some(number)),
            FfiEventKind::ChoseNothing => Event::Chose(None),
            FfiEventKind::CancelledPrompt => Event::CancelledPrompt,
            FfiEventKind::GavePin => Event::GavePin(Secret::new(bytes.to_vec())),
            FfiEventKind::OpenedStorage => Event::OpenedStorage,
            FfiEventKind::VerifiedUser => Event::VerifiedUser(number != 0),
            FfiEventKind::Deferred => Event::Deferred,
            FfiEventKind::BluetoothChanged => Event::Phone(PhoneEvent::BluetoothChanged(match number {
                0 => PhonePromptState::ShowsQRCode,
                1 => PhonePromptState::BluetoothIsOff,
                2 => PhonePromptState::BluetoothIsNotAllowed,
                _ => PhonePromptState::NoBluetooth,
            })),
            FfiEventKind::Advert => Event::Phone(PhoneEvent::Advert(bytes)),
            FfiEventKind::TunnelOpened => Event::Phone(PhoneEvent::TunnelOpened),
            FfiEventKind::TunnelMessage => Event::Phone(PhoneEvent::Message(bytes)),
            FfiEventKind::TunnelFailed => Event::Phone(PhoneEvent::TunnelFailed),
        };
        passkeys.did_happen(wait, event);
    });
}

/// <https://w3c.github.io/webauthn/#dom-publickeycredential-isuserverifyingplatformauthenticatoravailable>
///
/// The view says whether it can ask the user for a PIN, which a platform that verifies with one needs.
#[unsafe(no_mangle)]
pub extern "C" fn webview_passkeys_is_user_verifying_platform_authenticator_available(
    passkeys: &Passkeys,
    view_id: u64,
    can_ask_for_pin: bool,
) -> bool {
    abort_on_panic(|| passkeys.is_user_verifying_platform_authenticator_available(view_id, can_ask_for_pin))
}

/// Runs a command of the WebAuthn WebDriver extension, <https://w3c.github.io/webauthn/#sctn-automation>, on the
/// virtual authenticators of the view. The parameters are a JSON object, and `on_response` gets another one: with the
/// "value" that the command returns, or with a WebDriver error code as the "error".
///
/// # Safety
/// The strings point to as many bytes as their lengths say. `on_response` takes `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_passkeys_run_automation_command(
    passkeys: &Passkeys,
    view_id: u64,
    command: FfiBytes,
    parameters: FfiBytes,
    context: *mut c_void,
    on_response: OnBytes,
) {
    abort_on_panic(|| {
        // SAFETY: The caller says so.
        let (command, parameters) = unsafe { (command.to_string_lossy(), parameters.to_string_lossy()) };
        let response = match passkeys.run_automation_command(view_id, &command, &parameters) {
            Ok(value) => json!({ "value": value }),
            Err(error) => json!({ "error": error }),
        };
        // SAFETY: The caller says so.
        unsafe { give_json(&response, context, on_response) };
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn webview_passkeys_remove_virtual_authenticators_of_view(passkeys: &Passkeys, view_id: u64) {
    abort_on_panic(|| passkeys.remove_virtual_authenticators_of_view(view_id));
}

/// Gives `on_passkeys` what the settings page shows, as a JSON object.
///
/// # Safety
/// `on_passkeys` takes `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_passkeys_for_settings(
    passkeys: &Passkeys,
    context: *mut c_void,
    on_passkeys: OnBytes,
) {
    // SAFETY: The caller says so.
    abort_on_panic(|| unsafe { give_json(&passkeys.passkeys_for_settings(), context, on_passkeys) });
}

/// Removes a passkey of the platform, by the ID that the settings page got, and says whether it is gone.
///
/// # Safety
/// `id` points to as many bytes as its length says.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_passkeys_remove_passkey(passkeys: &Passkeys, id: FfiBytes) -> bool {
    // SAFETY: The caller says so.
    abort_on_panic(|| passkeys.remove_passkey(&unsafe { id.to_string_lossy() }))
}

/// # Safety
/// `on_json` takes `context`.
unsafe fn give_json(value: &Value, context: *mut c_void, on_json: OnBytes) {
    // SAFETY: The caller says so, and the bytes live for the call.
    unsafe { on_json(context, FfiBytes::from_slice(value.to_string().as_bytes())) };
}

/// Whether the bytes are a P-256 private key as a DER PKCS #8 PrivateKeyInfo, which is what a credential can have.
///
/// # Safety
/// `private_key` points to `private_key.length` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_authenticator_is_credential_private_key(private_key: FfiBytes) -> bool {
    // SAFETY: The caller says so.
    abort_on_panic(|| authenticator::is_credential_private_key(unsafe { private_key.as_slice() }))
}
