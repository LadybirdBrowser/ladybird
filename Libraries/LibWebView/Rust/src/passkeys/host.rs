/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the ceremonies need from the machine and from the browser around them, which the C++ side gives.

use super::prompts::{PasskeyChoiceKind, PasskeyMessage, PhonePromptState, PinPromptReason, SecurityKeyPromptKind};
use super::{Answer, DocumentId, RequestId, WaitId};
use crate::authenticator::{AuthenticatorAttachment, AuthenticatorError, Credential};
use crate::ffi_bytes::{FfiBytes, OnBytes};
use crate::security_key::Secret;
use ak::Utf16String;
use ak::time::UnixDateTime;
use std::ffi::c_void;

/// What the ceremonies ask about the machine that they run on.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Means {
    /// Whether the platform has a place for credentials and a way to verify the user. The questions about the
    /// platform below are for one that has.
    PlatformBackend,
    /// Whether the platform verifies the user with a PIN that the browser asks for, and not with a prompt of its own.
    PlatformVerifiesUserWithPin,
    PlatformCanVerifyUser,
    PlatformCanKeepCredentials,
    PlatformCanHaveCredentials,
    SecurityKeys,
    ConnectedSecurityKey,
    Phones,
}

/// Who wants what keeps the credentials of the platform to be open.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageOpener {
    Page,
    User,
}

/// Whether the platform still has a credential that it gave.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialPresence {
    Gone,
    Present,
    /// The platform cannot say.
    Unknown,
}

/// What the browser process itself knows about the document of a request.
///
/// NB: The bytes live for the call that gives this.
#[repr(C)]
pub struct FfiDocument {
    /// Whether the document may have a request with conditional mediation: It is a secure context, and its permissions
    /// policy allows the feature.
    pub may_wait: bool,
    /// Whether the document may have a ceremony now: The user also sees it, and there is a view to ask them in.
    pub may_ask: bool,
    pub view_id: u64,
    /// Why the document may not use the Relying Party ID, when that is so.
    pub is_rp_id_refused: bool,
    pub rp_id_error: AuthenticatorError,
    /// <https://w3c.github.io/webappsec-credential-management/#same-origin-with-its-ancestors>
    pub same_origin_with_ancestors: bool,
    /// The serialization of the origin.
    pub origin: FfiBytes,
    pub has_top_level_origin: bool,
    pub top_level_origin: FfiBytes,
    /// Whether the view can show the user the prompt for a security key, and ask for its PIN.
    pub can_show_security_key_prompt: bool,
    /// Whether that prompt can have a QR code for a phone.
    pub can_show_phone_prompt: bool,
}

/// NB: What this points to lives for the call that gives it.
#[repr(C)]
pub struct FfiCredential<'a> {
    pub id: FfiBytes,
    pub private_key: FfiBytes,
    pub rp_id: FfiBytes,
    pub has_user_handle: bool,
    pub user_handle: FfiBytes,
    pub is_resident_credential: bool,
    pub has_sign_count: bool,
    pub sign_count: u32,
    pub backup_eligibility: bool,
    pub backup_state: bool,
    pub user_name: Option<&'a Utf16String>,
    pub user_display_name: Option<&'a Utf16String>,
    /// The times are in nanoseconds since the Unix epoch.
    pub has_creation_time: bool,
    pub creation_time: i64,
    pub has_last_used_time: bool,
    pub last_used_time: i64,
}

impl<'a> FfiCredential<'a> {
    pub(super) fn of(credential: &'a Credential) -> Self {
        let nanoseconds = |time: Option<UnixDateTime>| time.map_or(0, UnixDateTime::nanoseconds_since_epoch);
        Self {
            id: FfiBytes::from_slice(&credential.id),
            private_key: FfiBytes::from_slice(&credential.private_key),
            rp_id: FfiBytes::from_slice(credential.rp_id.as_bytes()),
            has_user_handle: credential.user_handle.is_some(),
            user_handle: FfiBytes::from_slice(credential.user_handle.as_deref().unwrap_or_default()),
            is_resident_credential: credential.is_resident_credential,
            has_sign_count: credential.sign_count.is_some(),
            sign_count: credential.sign_count.unwrap_or(0),
            backup_eligibility: credential.backup_eligibility,
            backup_state: credential.backup_state,
            user_name: credential.user_name.as_ref(),
            user_display_name: credential.user_display_name.as_ref(),
            has_creation_time: credential.creation_time.is_some(),
            creation_time: nanoseconds(credential.creation_time),
            has_last_used_time: credential.last_used_time.is_some(),
            last_used_time: nanoseconds(credential.last_used_time),
        }
    }

    /// # Safety
    /// The bytes live for the call.
    pub(super) unsafe fn to_credential(&self) -> Credential {
        let time = |has_time: bool, time| has_time.then(|| UnixDateTime::from_nanoseconds_since_epoch(time));
        // SAFETY: The caller says so.
        unsafe {
            Credential {
                id: self.id.as_slice().to_vec(),
                private_key: Secret::new(self.private_key.as_slice().to_vec()),
                rp_id: self.rp_id.to_string_lossy(),
                user_handle: self.has_user_handle.then(|| self.user_handle.as_slice().to_vec()),
                is_resident_credential: self.is_resident_credential,
                sign_count: self.has_sign_count.then_some(self.sign_count),
                backup_eligibility: self.backup_eligibility,
                backup_state: self.backup_state,
                user_name: self.user_name.cloned(),
                user_display_name: self.user_display_name.cloned(),
                creation_time: time(self.has_creation_time, self.creation_time),
                last_used_time: time(self.has_last_used_time, self.last_used_time),
            }
        }
    }
}

/// What a request gets. The fields after the attachment are those of a new credential, and then those of an assertion.
///
/// NB: What this points to lives for the call that gives it.
#[repr(C)]
pub struct FfiAnswer {
    pub is_success: bool,
    pub error: AuthenticatorError,
    pub client_data_json: FfiBytes,
    pub credential_id: FfiBytes,
    pub authenticator_data: FfiBytes,
    pub attachment: AuthenticatorAttachment,
    pub attestation_object: FfiBytes,
    pub has_public_key: bool,
    pub public_key: FfiBytes,
    pub public_key_algorithm: i32,
    pub transports: *const FfiBytes,
    pub transport_count: usize,
    pub is_resident_key: bool,
    pub signature: FfiBytes,
    pub has_user_handle: bool,
    pub user_handle: FfiBytes,
}

impl FfiAnswer {
    fn of(answer: &Answer, transports: &[FfiBytes]) -> Self {
        let none = FfiBytes::from_slice(&[]);
        let mut result = Self {
            is_success: false,
            error: AuthenticatorError::NotAllowed,
            client_data_json: none,
            credential_id: none,
            authenticator_data: none,
            attachment: AuthenticatorAttachment::CrossPlatform,
            attestation_object: none,
            has_public_key: false,
            public_key: none,
            public_key_algorithm: 0,
            transports: transports.as_ptr(),
            transport_count: transports.len(),
            is_resident_key: false,
            signature: none,
            has_user_handle: false,
            user_handle: none,
        };
        match answer {
            Answer::Refused(error) => result.error = *error,
            Answer::Created {
                client_data_json,
                attachment,
                attestation,
                ..
            } => {
                result.is_success = true;
                result.client_data_json = FfiBytes::from_slice(client_data_json);
                result.attachment = *attachment;
                result.credential_id = FfiBytes::from_slice(&attestation.credential_id);
                result.authenticator_data = FfiBytes::from_slice(&attestation.authenticator_data);
                result.attestation_object = FfiBytes::from_slice(&attestation.attestation_object);
                result.has_public_key = attestation.public_key.is_some();
                result.public_key = FfiBytes::from_slice(attestation.public_key.as_deref().unwrap_or_default());
                result.public_key_algorithm = attestation.public_key_algorithm;
                result.is_resident_key = attestation.is_resident_key;
            }
            Answer::Asserted {
                client_data_json,
                attachment,
                assertion,
            } => {
                result.is_success = true;
                result.client_data_json = FfiBytes::from_slice(client_data_json);
                result.attachment = *attachment;
                result.credential_id = FfiBytes::from_slice(&assertion.credential_id);
                result.authenticator_data = FfiBytes::from_slice(&assertion.authenticator_data);
                result.signature = FfiBytes::from_slice(&assertion.signature);
                result.has_user_handle = assertion.user_handle.is_some();
                result.user_handle = FfiBytes::from_slice(assertion.user_handle.as_deref().unwrap_or_default());
            }
        }
        result
    }
}

pub type FfiAddDevice = unsafe extern "C" fn(devices: *mut c_void, device: *mut c_void, id: u64);

/// How the ceremonies reach the machine and the browser. What a function gets lives for the call. One that takes a
/// `WaitId` answers through `webview_passkeys_did_happen()`, once at most, during the call or later.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Host {
    pub has: unsafe extern "C" fn(means: Means) -> bool,

    /// Gives what the browser knows about the document that made the request, or about another one of the same page.
    /// A document that the page does not show gives nothing.
    pub look_at_document: unsafe extern "C" fn(
        request: RequestId,
        document: DocumentId,
        is_for_new_credential: bool,
        rp_id: FfiBytes,
        context: *mut c_void,
        on_document: unsafe extern "C" fn(context: *mut c_void, document: &FfiDocument),
    ),
    /// Gives the page its answer, or none when the page took the request back. The request is over then.
    pub end_request: unsafe extern "C" fn(request: RequestId, answer: Option<&FfiAnswer>),

    /// Asks the user to choose one of the options.
    pub choose: unsafe extern "C" fn(
        request: RequestId,
        wait: WaitId,
        kind: PasskeyChoiceKind,
        rp_id: FfiBytes,
        options: *const Utf16String,
        option_count: usize,
    ),
    /// Tells the user to connect and touch a security key, or to scan the QR code when there is one.
    pub show_security_key_prompt: unsafe extern "C" fn(
        request: RequestId,
        wait: WaitId,
        kind: SecurityKeyPromptKind,
        rp_id: FfiBytes,
        qr_code: FfiBytes,
    ),
    pub show_phone_prompt_state: unsafe extern "C" fn(request: RequestId, state: PhonePromptState),
    /// Asks the user for the PIN of a security key. The PIN comes in Unicode Normalization Form C.
    pub request_pin: unsafe extern "C" fn(request: RequestId, wait: WaitId, reason: PinPromptReason, rp_id: FfiBytes),
    pub show_message: unsafe extern "C" fn(request: RequestId, message: PasskeyMessage, rp_id: FfiBytes),
    /// Takes away what the user is being shown or asked. A message stays.
    pub dismiss_prompt: unsafe extern "C" fn(request: RequestId),

    // The platform, see PlatformAuthenticatorBackend.
    pub verify_user: unsafe extern "C" fn(
        request: RequestId,
        wait: WaitId,
        action: FfiBytes,
        can_ask_for_pin: bool,
        rp_id: FfiBytes,
    ) -> u64,
    pub cancel_user_verification: unsafe extern "C" fn(user_verification_id: u64),
    pub open_storage: unsafe extern "C" fn(wait: WaitId, opener: StorageOpener) -> u64,
    pub cancel_open_storage: unsafe extern "C" fn(storage_request_id: u64),
    pub load_credentials: unsafe extern "C" fn(
        context: *mut c_void,
        on_credential: unsafe extern "C" fn(context: *mut c_void, credential: &FfiCredential),
    ) -> bool,
    pub store_credential: unsafe extern "C" fn(credential: &FfiCredential) -> bool,
    pub update_credential: unsafe extern "C" fn(credential: &FfiCredential),
    pub remove_credential: unsafe extern "C" fn(id: FfiBytes) -> bool,
    pub presence_of_credential: unsafe extern "C" fn(id: FfiBytes) -> CredentialPresence,
    pub unprotect_private_key:
        unsafe extern "C" fn(credential: &FfiCredential, context: *mut c_void, on_private_key: OnBytes) -> bool,
    pub protect_private_key:
        unsafe extern "C" fn(credential: &FfiCredential, context: *mut c_void, on_private_key: OnBytes),
    /// Tells each settings page that shows the passkeys of the platform that they changed.
    pub passkeys_did_change: unsafe extern "C" fn(),

    /// Answers from the event loop, after what runs now.
    pub defer: unsafe extern "C" fn(wait: WaitId),
    /// Calls `work` on a thread of its own, and then `on_done` on the event loop, when that still runs.
    pub run_on_thread: unsafe extern "C" fn(
        job: *mut c_void,
        work: unsafe extern "C" fn(job: *mut c_void),
        on_done: unsafe extern "C" fn(job: *mut c_void),
    ),

    // The security keys. These are called on the thread that talks to the keys.
    /// Opens the connected devices that are not among the known ones, and gives each to `add_device` with `devices`.
    pub open_new_devices: unsafe extern "C" fn(
        known_device_ids: *const u64,
        known_device_count: usize,
        devices: *mut c_void,
        add_device: FfiAddDevice,
    ),
    /// Sends one output report of REPORT_SIZE bytes, and says whether the device took it.
    pub write_report: unsafe extern "C" fn(device: *mut c_void, report: *const u8) -> bool,
    /// Gives 1 with an input report of REPORT_SIZE bytes in `report`, 0 when none came in the time, and -1 when the
    /// device is gone.
    pub read_report: unsafe extern "C" fn(device: *mut c_void, timeout_in_milliseconds: u32, report: *mut u8) -> i32,
    pub close_device: unsafe extern "C" fn(device: *mut c_void),

    // The phones. The wait names the connection until it is closed, and what comes in goes to
    // `webview_passkeys_did_happen()` any number of times.
    /// Listens for the Bluetooth adverts of phones, and says whether the machine can.
    pub listen_for_phone: unsafe extern "C" fn(wait: WaitId) -> bool,
    /// Stops to listen, and opens a WebSocket to the tunnel service of the phone.
    pub open_tunnel: unsafe extern "C" fn(wait: WaitId, url: FfiBytes, subprotocol: FfiBytes) -> bool,
    pub send_to_phone: unsafe extern "C" fn(wait: WaitId, message: FfiBytes),
    pub close_phone: unsafe extern "C" fn(wait: WaitId),
}

/// The document of a request, as the browser process knows it.
pub struct Document {
    pub may_wait: bool,
    pub may_ask: bool,
    pub view_id: u64,
    pub rp_id_error: Option<AuthenticatorError>,
    pub same_origin_with_ancestors: bool,
    pub origin: String,
    pub top_level_origin: Option<String>,
    pub can_show_security_key_prompt: bool,
    pub can_show_phone_prompt: bool,
}

fn ffi_string(string: &str) -> FfiBytes {
    FfiBytes::from_slice(string.as_bytes())
}

// SAFETY, for every call below: Whoever made the table says that its functions can be called, and what they get lives
// for the call.
impl Host {
    pub fn has(&self, means: Means) -> bool {
        // SAFETY: See above.
        unsafe { (self.has)(means) }
    }

    pub fn look_at_document(
        &self,
        request: RequestId,
        document: DocumentId,
        is_for_new_credential: bool,
        rp_id: &str,
    ) -> Option<Document> {
        unsafe extern "C" fn on_document(context: *mut c_void, document: &FfiDocument) {
            // SAFETY: The context is the result below, and the bytes live for the call.
            unsafe {
                *context.cast() = Some(Document {
                    may_wait: document.may_wait,
                    may_ask: document.may_ask,
                    view_id: document.view_id,
                    rp_id_error: document.is_rp_id_refused.then_some(document.rp_id_error),
                    same_origin_with_ancestors: document.same_origin_with_ancestors,
                    origin: document.origin.to_string_lossy(),
                    top_level_origin: document
                        .has_top_level_origin
                        .then(|| document.top_level_origin.to_string_lossy()),
                    can_show_security_key_prompt: document.can_show_security_key_prompt,
                    can_show_phone_prompt: document.can_show_phone_prompt,
                });
            }
        }
        let mut result: Option<Document> = None;
        let context = (&raw mut result).cast();
        // SAFETY: See above.
        unsafe {
            (self.look_at_document)(
                request,
                document,
                is_for_new_credential,
                ffi_string(rp_id),
                context,
                on_document,
            );
        };
        result
    }

    pub fn end_request(&self, request: RequestId, answer: Option<&Answer>) {
        let transports: Vec<FfiBytes> = match answer {
            Some(Answer::Created { transports, .. }) => transports.iter().map(|name| ffi_string(name)).collect(),
            _ => Vec::new(),
        };
        let answer = answer.map(|answer| FfiAnswer::of(answer, &transports));
        // SAFETY: See above.
        unsafe { (self.end_request)(request, answer.as_ref()) };
    }

    pub fn choose(
        &self,
        request: RequestId,
        wait: WaitId,
        kind: PasskeyChoiceKind,
        rp_id: &str,
        options: &[Utf16String],
    ) {
        // SAFETY: See above.
        unsafe {
            (self.choose)(request, wait, kind, ffi_string(rp_id), options.as_ptr(), options.len());
        }
    }

    pub fn show_security_key_prompt(
        &self,
        request: RequestId,
        wait: WaitId,
        kind: SecurityKeyPromptKind,
        rp_id: &str,
        qr_code: &[u8],
    ) {
        // SAFETY: See above.
        unsafe {
            (self.show_security_key_prompt)(request, wait, kind, ffi_string(rp_id), FfiBytes::from_slice(qr_code));
        }
    }

    pub fn show_phone_prompt_state(&self, request: RequestId, state: PhonePromptState) {
        // SAFETY: See above.
        unsafe { (self.show_phone_prompt_state)(request, state) };
    }

    pub fn request_pin(&self, request: RequestId, wait: WaitId, reason: PinPromptReason, rp_id: &str) {
        // SAFETY: See above.
        unsafe { (self.request_pin)(request, wait, reason, ffi_string(rp_id)) };
    }

    pub fn show_message(&self, request: RequestId, message: PasskeyMessage, rp_id: &str) {
        // SAFETY: See above.
        unsafe { (self.show_message)(request, message, ffi_string(rp_id)) };
    }

    pub fn dismiss_prompt(&self, request: RequestId) {
        // SAFETY: See above.
        unsafe { (self.dismiss_prompt)(request) };
    }

    pub fn verify_user(
        &self,
        request: RequestId,
        wait: WaitId,
        action: &str,
        can_ask_for_pin: bool,
        rp_id: &str,
    ) -> u64 {
        // SAFETY: See above.
        unsafe { (self.verify_user)(request, wait, ffi_string(action), can_ask_for_pin, ffi_string(rp_id)) }
    }

    pub fn cancel_user_verification(&self, user_verification_id: u64) {
        // SAFETY: See above.
        unsafe { (self.cancel_user_verification)(user_verification_id) };
    }

    pub fn open_storage(&self, wait: WaitId, opener: StorageOpener) -> u64 {
        // SAFETY: See above.
        unsafe { (self.open_storage)(wait, opener) }
    }

    pub fn cancel_open_storage(&self, storage_request_id: u64) {
        // SAFETY: See above.
        unsafe { (self.cancel_open_storage)(storage_request_id) };
    }

    /// The credentials that the platform keeps, or nothing when it could not read them.
    pub fn load_credentials(&self) -> Option<Vec<Credential>> {
        unsafe extern "C" fn on_credential(context: *mut c_void, credential: &FfiCredential) {
            // SAFETY: The context is the list below, and the bytes live for the call.
            unsafe { (*context.cast::<Vec<Credential>>()).push(credential.to_credential()) };
        }
        let mut credentials = Vec::new();
        // SAFETY: See above.
        unsafe { (self.load_credentials)((&raw mut credentials).cast(), on_credential) }.then_some(credentials)
    }

    pub fn store_credential(&self, credential: &Credential) -> bool {
        // SAFETY: See above.
        unsafe { (self.store_credential)(&FfiCredential::of(credential)) }
    }

    pub fn update_credential(&self, credential: &Credential) {
        // SAFETY: See above.
        unsafe { (self.update_credential)(&FfiCredential::of(credential)) };
    }

    /// Whether the platform no longer has the credential.
    pub fn remove_credential(&self, id: &[u8]) -> bool {
        // SAFETY: See above.
        unsafe { (self.remove_credential)(FfiBytes::from_slice(id)) }
    }

    pub fn presence_of_credential(&self, id: &[u8]) -> CredentialPresence {
        // SAFETY: See above.
        unsafe { (self.presence_of_credential)(FfiBytes::from_slice(id)) }
    }

    /// Makes the private key one to sign with, when that works.
    pub fn unprotect_private_key(&self, credential: &mut Credential) -> bool {
        let mut private_key: Option<Secret> = None;
        let context = (&raw mut private_key).cast();
        // SAFETY: See above.
        let is_unprotected =
            unsafe { (self.unprotect_private_key)(&FfiCredential::of(credential), context, take_secret) };
        if let Some(private_key) = private_key {
            credential.private_key = private_key;
        }
        is_unprotected
    }

    /// Puts the private key in the form that the platform keeps.
    pub fn protect_private_key(&self, credential: &mut Credential) {
        let mut private_key: Option<Secret> = None;
        let context = (&raw mut private_key).cast();
        // SAFETY: See above.
        unsafe { (self.protect_private_key)(&FfiCredential::of(credential), context, take_secret) };
        if let Some(private_key) = private_key {
            credential.private_key = private_key;
        }
    }

    pub fn passkeys_did_change(&self) {
        // SAFETY: See above.
        unsafe { (self.passkeys_did_change)() };
    }

    pub fn defer(&self, wait: WaitId) {
        // SAFETY: See above.
        unsafe { (self.defer)(wait) };
    }

    pub fn listen_for_phone(&self, wait: WaitId) -> bool {
        // SAFETY: See above.
        unsafe { (self.listen_for_phone)(wait) }
    }

    pub fn open_tunnel(&self, wait: WaitId, url: &str, subprotocol: &str) -> bool {
        // SAFETY: See above.
        unsafe { (self.open_tunnel)(wait, ffi_string(url), ffi_string(subprotocol)) }
    }

    pub fn send_to_phone(&self, wait: WaitId, message: &[u8]) {
        // SAFETY: See above.
        unsafe { (self.send_to_phone)(wait, FfiBytes::from_slice(message)) };
    }

    pub fn close_phone(&self, wait: WaitId) {
        // SAFETY: See above.
        unsafe { (self.close_phone)(wait) };
    }
}

unsafe extern "C" fn take_secret(context: *mut c_void, bytes: FfiBytes) {
    // SAFETY: The context is the `Option<Secret>` of the caller above, and the bytes live for the call.
    unsafe { *context.cast() = Some(Secret::new(bytes.as_slice().to_vec())) };
}
