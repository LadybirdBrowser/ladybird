/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The WebAuthn client's side of a ceremony that must not be left to a renderer, <https://w3c.github.io/webauthn/>: it
//! builds the client data with the origin that the browser process knows the document by, talks to the user and to the
//! authenticators, and never hands a private key to a renderer.
//!
//! A page has requests, and a request has one ceremony at a time, which waits for one thing at a time. An answer names
//! the wait that it is for, and one for a wait that is over does nothing. The state is not borrowed while the client
//! asks or tells the user something, as the answer can come before that call returns.

pub mod external;
pub mod ffi;
pub mod host;
pub mod platform;
pub mod prompts;
#[cfg(test)]
mod tests;
pub mod virtual_authenticators;

use crate::authenticator::{Authenticator, AuthenticatorAttachment, AuthenticatorError, COSE_ALGORITHM_ES256};
use crate::ceremony::{self, GetAssertionRequest, MakeCredentialRequest};
use crate::client_data;
use crate::flow::{self, Event as FlowEvent, Flow, Question, Step};
use crate::security_key::Secret;
use crate::security_key::after_error::{AfterError, ExternalAuthenticator, after_error};
use crate::security_key::ctap::{self, Assertion, Attestation, SecurityKeyError};
use crate::security_key::session::Pin;
use ak::Utf16String;
use external::{Credentials, Phone, PhoneEvent, SecurityKeyRequest};
use host::{Document, Host, Means, StorageOpener};
use libcrypto_rust::{ShaHashKind, sha_digest};
use platform::PlatformAuthenticator;
use prompts::{PasskeyChoiceKind, SecurityKeyPromptKind};
use serde_json::{Value, json};
use std::cell::{RefCell, RefMut};
use std::ffi::c_void;
use virtual_authenticators::{VirtualAuthenticator, base64url_decode, of_view};

/// A request of a page, as the C++ side counts them.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestId(pub u64);

/// What a ceremony waits for. No two waits have the same ID.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WaitId(pub u64);

/// A `Web::HTML::CrossProcessId`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DocumentId {
    pub namespace_id: u64,
    pub local_id: u64,
}

/// Tells a page from the others for as long as it has requests.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PageId(pub *const c_void);

/// What a request gets.
pub enum Answer {
    Created {
        client_data_json: Vec<u8>,
        transports: Vec<&'static str>,
        attachment: AuthenticatorAttachment,
        attestation: Attestation,
    },
    Asserted {
        client_data_json: Vec<u8>,
        attachment: AuthenticatorAttachment,
        assertion: Assertion,
    },
    Refused(AuthenticatorError),
}

const NOT_ALLOWED: Answer = Answer::Refused(AuthenticatorError::NotAllowed);

/// What came of a wait.
pub enum Event<'a> {
    /// The option that the user chose, or nothing when they chose none.
    Chose(Option<u32>),
    /// The user took the prompt for a security key away.
    CancelledPrompt,
    /// The PIN that the user gave, which is empty when they gave none.
    GavePin(Secret),
    /// The platform opened what keeps the credentials, or could not.
    OpenedStorage,
    VerifiedUser(bool),
    Deferred,
    Phone(PhoneEvent<'a>),
}

pub enum Operation {
    Create(MakeCredentialRequest),
    Get(GetAssertionRequest),
}

impl Operation {
    fn is_for_new_credential(&self) -> bool {
        matches!(self, Self::Create(_))
    }

    fn rp_id(&self) -> &str {
        match self {
            Self::Create(request) => &request.rp_id,
            Self::Get(request) => &request.rp_id,
        }
    }

    fn is_conditional(&self) -> bool {
        matches!(self, Self::Get(request) if request.is_conditional)
    }

    /// The request as the authenticators that are not built in get it.
    fn external_request(&self, client_data_hash: &[u8]) -> ctap::Request {
        let utf8 = |text: &Utf16String| String::from_utf16_lossy(&text.to_utf16());
        match self {
            Self::Create(request) => ctap::Request::MakeCredential(ctap::MakeCredentialRequest {
                client_data_hash: client_data_hash.to_vec(),
                rp_id: request.rp_id.clone(),
                rp_name: utf8(&request.rp_name),
                user_id: request.user_id.clone(),
                user_name: utf8(&request.user_name),
                user_display_name: utf8(&request.user_display_name),
                public_key_algorithms: request.public_key_algorithms.clone(),
                exclude_credential_ids: request.exclude_credential_ids.clone(),
                resident_key: request.resident_key,
                user_verification: request.user_verification,
            }),
            Self::Get(request) => ctap::Request::GetAssertion(ctap::GetAssertionRequest {
                client_data_hash: client_data_hash.to_vec(),
                rp_id: request.rp_id.clone(),
                allow_credential_ids: request.allow_credential_ids.clone(),
                user_verification: request.user_verification,
            }),
        }
    }
}

/// What a ceremony does after a wait.
#[derive(Clone, Copy)]
enum Next {
    /// The user is asked how to go on, with the credentials that the platform gave by now.
    StartFlow,
    VerifyUser,
    /// The platform can ask the user to open what keeps the credentials, and something else comes after that.
    OpenStorageAndStartFlow,
    OpenStorageAndVerifyUser,
    UseExternalAuthenticator,
}

/// Whether a step comes from an answer of the user, which is a call from the user interface that the next step asks them
/// with. That step starts after the call then.
#[derive(Clone, Copy, PartialEq, Eq)]
enum IsAfterAnswer {
    No,
    Yes,
}

enum Wait {
    Nothing,
    /// The storage request is the one to take back with the ceremony.
    ForStorage {
        storage_request: Option<u64>,
        next: Next,
    },
    ForAnswerInFlow,
    /// The user chooses how to go on after the platform did not give the passkeys that it has.
    ForAnswerAboutPasskeysNotRead {
        offers_external_authenticator: bool,
    },
    ForEventLoop(Next),
    ForUserVerification(Option<u64>),
    /// The user touches a security key, or scans a QR code with a phone. There is no request of a kind that the machine
    /// cannot reach.
    ForExternalAuthenticator {
        _security_keys: Option<SecurityKeyRequest>,
        phone: Option<Box<Phone>>,
    },
    ForPin(ExternalAuthenticator),
    /// The authenticator gave an assertion for each of its credentials, and the user selects one.
    ForChoiceOfAssertion(Vec<Assertion>),
}

/// What a request to an authenticator that is not built in needs to start again, such as with the PIN of the user.
struct ExternalCeremony {
    client_data_json: Vec<u8>,
    client_data_hash: Vec<u8>,
    pin: Option<Pin>,
    /// The security key that the user chose, when it wants its PIN. No other key gets the PIN.
    device_that_wants_pin: Option<u64>,
}

/// A ceremony that the user is asked for.
struct Ceremony {
    document: Document,
    wait_id: WaitId,
    wait: Wait,
    flow: Option<Flow>,
    /// The credentials that the user chooses an account among, the newest first.
    credential_ids: Vec<Vec<u8>>,
    accounts: Vec<Utf16String>,
    external: Option<ExternalCeremony>,
}

struct Request {
    id: RequestId,
    page: PageId,
    document_id: DocumentId,
    operation: Operation,
    /// Whether the request waits for the user to use a form control with the "webauthn" autofill detail token.
    /// <https://w3c.github.io/webauthn/#GetAssn-ConditionalMediation-Interact-FormControl>
    is_pending: bool,
    ceremony: Option<Ceremony>,
}

#[derive(Default)]
struct State {
    requests: Vec<Request>,
    last_wait_id: u64,
    virtual_authenticators: Vec<VirtualAuthenticator>,
    platform: PlatformAuthenticator,
}

impl State {
    fn request(&mut self, id: RequestId) -> Option<&mut Request> {
        self.requests.iter_mut().find(|request| request.id == id)
    }

    /// The request whose ceremony waits with this ID.
    fn request_waiting(&mut self, wait: WaitId) -> Option<&mut Request> {
        self.requests.iter_mut().find(|request| {
            request
                .ceremony
                .as_ref()
                .is_some_and(|ceremony| ceremony.wait_id == wait)
        })
    }

    /// The operation and the ceremony of a request that has one.
    fn ceremony(&mut self, id: RequestId) -> Option<(&Operation, &mut Ceremony)> {
        let request = self.request(id)?;
        Some((&request.operation, request.ceremony.as_mut()?))
    }

    fn next_wait_id(&mut self) -> WaitId {
        self.last_wait_id += 1;
        WaitId(self.last_wait_id)
    }
}

// NB: The range that a timeout is corrected to, and the timeout of a request that has none.
const SHORTEST_TIMEOUT_IN_MILLISECONDS: u32 = 5 * 60 * 1000;
const LONGEST_TIMEOUT_IN_MILLISECONDS: u32 = 10 * 60 * 1000;
const DEFAULT_TIMEOUT_IN_MILLISECONDS: u32 = SHORTEST_TIMEOUT_IN_MILLISECONDS;

/// <https://w3c.github.io/webauthn/#clientdatajson-serialization>
fn client_data_for(type_: &str, challenge: &[u8], document: &Document) -> Vec<u8> {
    // NB: crossOrigin is the inverse of the value of the sameOriginWithAncestors argument. topOrigin is the
    //     serialization of callerOrigin's top-level origin if that argument is false, else undefined.
    let is_cross_origin = !document.same_origin_with_ancestors;
    let top_origin = document.top_level_origin.as_deref().filter(|_| is_cross_origin);
    client_data::serialize(type_, challenge, &document.origin, is_cross_origin, top_origin)
}

fn client_data_of(operation: &Operation, document: &Document) -> Option<(Vec<u8>, Vec<u8>)> {
    // Let collectedClientData be a new CollectedClientData instance [...]
    // Let clientDataJSON be the JSON-compatible serialization of client data constructed from collectedClientData.
    let client_data_json = match operation {
        Operation::Create(request) => client_data_for("webauthn.create", &request.challenge, document),
        Operation::Get(request) => client_data_for("webauthn.get", &request.challenge, document),
    };
    // Let clientDataHash be the hash of the serialized client data represented by clientDataJSON.
    let client_data_hash = sha_digest(ShaHashKind::Sha256, &client_data_json).ok()?;
    Some((client_data_json, client_data_hash))
}

/// <https://w3c.github.io/webauthn/#sctn-createCredential>
fn make_credential_using(
    authenticators: &mut [&mut Authenticator],
    document: &Document,
    request: &MakeCredentialRequest,
) -> Answer {
    if let Some(error) = document.rp_id_error {
        return Answer::Refused(error);
    }
    // NB: The authenticator has no attestation, so it makes no use of the hash of the client data.
    let made = match ceremony::make_credential(authenticators, request) {
        Ok(made) => made,
        Err(error) => return Answer::Refused(error),
    };
    let authenticator = &authenticators[made.authenticator];
    Answer::Created {
        client_data_json: client_data_for("webauthn.create", &request.challenge, document),
        transports: vec![authenticator.transport],
        attachment: authenticator.attachment(),
        attestation: Attestation {
            credential_id: made.credential.id,
            authenticator_data: made.credential.authenticator_data,
            attestation_object: made.credential.attestation_object,
            public_key: Some(made.credential.public_key),
            public_key_algorithm: made.credential.public_key_algorithm,
            is_resident_key: made.is_resident_key,
        },
    }
}

/// <https://w3c.github.io/webauthn/#sctn-getAssertion>
fn get_assertion_using(
    authenticators: &mut [&mut Authenticator],
    document: &Document,
    request: &GetAssertionRequest,
) -> Answer {
    if let Some(error) = document.rp_id_error {
        return Answer::Refused(error);
    }
    let client_data_json = client_data_for("webauthn.get", &request.challenge, document);
    let Ok(client_data_hash) = sha_digest(ShaHashKind::Sha256, &client_data_json) else {
        return NOT_ALLOWED;
    };
    let got = match ceremony::get_assertion(authenticators, request, &client_data_hash) {
        Ok(got) => got,
        Err(error) => return Answer::Refused(error),
    };
    let authenticator = &authenticators[got.authenticator];
    let credential = &authenticator.credentials[got.assertion.selected_credential];
    Answer::Asserted {
        client_data_json,
        attachment: authenticator.attachment(),
        assertion: Assertion {
            credential_id: credential.id.clone(),
            authenticator_data: got.assertion.authenticator_data,
            signature: got.assertion.signature,
            user_handle: credential.user_handle.clone(),
            user_name: String::new(),
            user_display_name: String::new(),
        },
    }
}

fn or_unnamed(account: Utf16String) -> Utf16String {
    if account.is_empty() {
        Utf16String::from_utf8("Passkey without a name")
    } else {
        account
    }
}

pub struct Passkeys {
    host: Host,
    state: RefCell<State>,
}

impl Passkeys {
    pub fn new(host: Host) -> Self {
        Self {
            host,
            state: RefCell::default(),
        }
    }

    fn state(&self) -> RefMut<'_, State> {
        self.state.borrow_mut()
    }

    fn look_at_document_of(&self, id: RequestId) -> Option<Document> {
        let state = self.state.borrow();
        let request = state.requests.iter().find(|request| request.id == id)?;
        let operation = &request.operation;
        self.host.look_at_document(
            id,
            request.document_id,
            operation.is_for_new_credential(),
            operation.rp_id(),
        )
    }

    /// Whether the platform can verify the user of a view.
    fn can_verify_user_with_platform(&self, can_ask_for_pin: bool) -> bool {
        // NB: A platform that verifies the user with a PIN has it asked for in the user interface of the ceremony, so
        //     it verifies nobody where that has no prompt for a PIN.
        self.host.has(Means::PlatformBackend)
            && (can_ask_for_pin || !self.host.has(Means::PlatformVerifiesUserWithPin))
            && self.host.has(Means::PlatformCanVerifyUser)
    }

    fn can_use_external_authenticators(&self, document: &Document) -> bool {
        document.can_show_security_key_prompt && (self.host.has(Means::SecurityKeys) || self.host.has(Means::Phones))
    }

    /// Tells the settings pages when a use of the platform changed what they show.
    fn tell_settings_pages(&self) {
        let did_change = self.state().platform.take_did_change();
        if did_change {
            self.host.passkeys_did_change();
        }
    }

    /// Starts a request, which ends with an answer or with none. This gives how long the request can take, in
    /// milliseconds, or zero for one that waits until the user turns to it.
    pub fn start_request(
        &self,
        id: RequestId,
        page: PageId,
        document_id: DocumentId,
        operation: Operation,
        timeout: Option<u32>,
    ) -> u32 {
        let is_conditional = operation.is_conditional();
        self.state().requests.push(Request {
            id,
            page,
            document_id,
            operation,
            is_pending: false,
            ceremony: None,
        });
        if !is_conditional {
            self.run(id);
            // If pkOptions.timeout is present, check if its value lies within a reasonable range as defined by the
            // client and if not, correct it to the closest value lying within that range. Set a timer lifetimeTimer to
            // this adjusted value. If pkOptions.timeout is not present, then set lifetimeTimer to a client-specific
            // default.
            return timeout
                .unwrap_or(DEFAULT_TIMEOUT_IN_MILLISECONDS)
                .clamp(SHORTEST_TIMEOUT_IN_MILLISECONDS, LONGEST_TIMEOUT_IN_MILLISECONDS);
        }

        // NB: A request with conditional mediation waits without a timer, so what a renderer can make this process
        //     keep is one request for each document that the page shows. A request of a document that is gone goes,
        //     and so does the earlier request of the same document, which the new one takes the place of.
        let pending: Vec<_> = self
            .state()
            .requests
            .iter()
            .filter(|request| request.is_pending && request.page == page)
            .map(|request| (request.id, request.document_id, request.ceremony.is_some()))
            .collect();
        let mut was_asking_user = false;
        for (earlier, earlier_document_id, is_asking_user) in pending {
            let is_replaced = earlier_document_id == document_id;
            if is_replaced || self.look_at_document_of(earlier).is_none() {
                was_asking_user |= is_replaced && is_asking_user;
                self.cancel_request(earlier);
            }
        }

        // NB: A renderer that asks for a document that the page does not show, that is not a secure context, or whose
        //     permissions policy does not allow the feature, skipped its own checks.
        let Some(document) = self.look_at_document_of(id).filter(|document| document.may_wait) else {
            self.cancel_request(id);
            return 0;
        };
        // NB: A virtual authenticator answers at once, as there is no user to wait for.
        let has_virtual_authenticators =
            !of_view(&mut self.state().virtual_authenticators, document.view_id).is_empty();
        if has_virtual_authenticators {
            self.run(id);
            return 0;
        }
        if let Some(request) = self.state().request(id) {
            request.is_pending = true;
        }
        // NB: The user was choosing a credential for the request that this one took the place of, and the form control
        //     that they chose it for can still have the focus, so the new request offers its credentials at once.
        if was_asking_user {
            self.run(id);
        }
        0
    }

    /// The user turned to a form control with the "webauthn" autofill detail token.
    pub fn did_focus_field(&self, page: PageId, document_id: DocumentId) {
        let pending = self
            .state()
            .requests
            .iter()
            .find(|request| request.is_pending && request.page == page && request.document_id == document_id)
            .filter(|request| request.ceremony.is_none())
            .map(|request| request.id);
        if let Some(id) = pending {
            self.run(id);
        }
    }

    /// Ends the request without an answer, because the page took it back, or because its time is over. Nothing that
    /// its ceremony does takes effect after that.
    pub fn cancel_request(&self, id: RequestId) {
        // NB: A prompt can answer from inside its dismissal, so the request is gone before that.
        let request = {
            let mut state = self.state();
            let index = state.requests.iter().position(|request| request.id == id);
            index.map(|index| state.requests.remove(index))
        };
        let Some(request) = request else {
            return;
        };
        // NB: Only a request that the user is asked for has something to take away from them.
        if request.ceremony.is_some() {
            self.host.dismiss_prompt(id);
        }
        // If lifetimeTimer expires, for each authenticator in issuedRequests invoke the authenticatorCancel operation
        // on authenticator and remove authenticator from issuedRequests.
        // NB: The requests to the security keys and to a phone end with the ceremony.
        match request.ceremony.map(|ceremony| ceremony.wait) {
            Some(Wait::ForStorage {
                storage_request: Some(storage_request),
                ..
            }) => self.host.cancel_open_storage(storage_request),
            Some(Wait::ForUserVerification(Some(user_verification))) => {
                self.host.cancel_user_verification(user_verification);
            }
            _ => {}
        }
        self.host.end_request(id, None);
    }

    /// Ends the ceremony of the request, and gives the page the answer.
    fn complete(&self, id: RequestId, answer: &Answer) {
        // NB: A prompt can answer from inside its dismissal, so the ceremony is over before that.
        let (ceremony, is_over) = {
            let mut state = self.state();
            let Some(index) = state.requests.iter().position(|request| request.id == id) else {
                return;
            };
            // NB: A pending request stays when the user chooses no credential, or when there is none to choose.
            let request = &mut state.requests[index];
            if request.is_pending && matches!(answer, Answer::Refused(AuthenticatorError::NotAllowed)) {
                (request.ceremony.take(), false)
            } else {
                (state.requests.remove(index).ceremony, true)
            }
        };
        if ceremony.is_some() {
            self.host.dismiss_prompt(id);
        }
        if is_over {
            self.host.end_request(id, Some(answer));
        }
    }

    /// <https://w3c.github.io/webauthn/#sctn-createCredential>
    /// <https://w3c.github.io/webauthn/#sctn-getAssertion>
    fn run(&self, id: RequestId) {
        // NB: A renderer that asks for a document that is not a secure context, or whose permissions policy does not
        //     allow the feature, skipped its own checks.
        // NB: A page can host a document before it has a view, and after its view is gone.
        let Some(document) = self.look_at_document_of(id).filter(|document| document.may_ask) else {
            let is_for_new_credential = self
                .state()
                .request(id)
                .map(|request| request.operation.is_for_new_credential());
            if is_for_new_credential == Some(true) {
                self.cancel_request(id);
            } else {
                self.complete(id, &NOT_ALLOWED);
            }
            return;
        };

        let answer = {
            let mut state = self.state();
            let state = &mut *state;
            let Some(operation) = state
                .requests
                .iter()
                .find(|request| request.id == id)
                .map(|request| &request.operation)
            else {
                return;
            };
            // NB: Virtual authenticators stand in for the real ones, https://w3c.github.io/webauthn/#sctn-automation
            let mut virtual_authenticators = of_view(&mut state.virtual_authenticators, document.view_id);
            if !virtual_authenticators.is_empty() {
                Some(match operation {
                    Operation::Create(request) => {
                        make_credential_using(&mut virtual_authenticators, &document, request)
                    }
                    Operation::Get(request) => get_assertion_using(&mut virtual_authenticators, &document, request),
                })
            }
            // NB: The user is not asked about a request that the client must refuse.
            else if let Some(error) = document.rp_id_error {
                Some(Answer::Refused(error))
            } else {
                let has_valid_user_id = match operation {
                    Operation::Create(request) => request.has_valid_user_id(),
                    Operation::Get(_) => true,
                };
                // NB: The user of a view is asked for one ceremony at a time: They have one prompt to answer, and a
                //     request cannot take away the prompt of another.
                let is_user_busy = state
                    .requests
                    .iter()
                    .filter_map(|request| request.ceremony.as_ref())
                    .any(|ceremony| ceremony.document.view_id == document.view_id);
                (!has_valid_user_id || is_user_busy).then_some(NOT_ALLOWED)
            }
        };
        if let Some(answer) = answer {
            self.complete(id, &answer);
            return;
        }

        let opens_storage = self.opens_storage_for(id, &document);
        {
            let mut state = self.state();
            let wait_id = state.next_wait_id();
            let Some(request) = state.request(id) else {
                return;
            };
            request.ceremony = Some(Ceremony {
                document,
                wait_id,
                wait: Wait::Nothing,
                flow: None,
                credential_ids: Vec::new(),
                accounts: Vec::new(),
                external: None,
            });
        }
        if opens_storage {
            self.open_storage(id, StorageOpener::Page, Next::StartFlow);
        } else {
            self.start_flow(id);
        }
    }

    /// Whether the platform should open what keeps the credentials before the ceremony, which can ask the user.
    fn opens_storage_for(&self, id: RequestId, document: &Document) -> bool {
        // NB: Nothing is opened for a request that the built-in authenticator cannot answer, so the user is not asked
        //     about a keyring that the ceremony does not use.
        let (can_use_platform, is_for_new_credential) = {
            let mut state = self.state();
            let state = &mut *state;
            let Some(request) = state.requests.iter().find(|request| request.id == id) else {
                return false;
            };
            let can_use_platform = match &request.operation {
                // NB: That authenticator makes ES256 keys only.
                Operation::Create(request) => {
                    request.authenticator_attachment != Some(AuthenticatorAttachment::CrossPlatform)
                        && request.public_key_algorithms.contains(&COSE_ALGORITHM_ES256)
                }
                // NB: The user did not ask for a conditional request, so nothing is opened for it. Passkeys that the
                //     platform gave already and that are not for the request need nothing opened either, such as for a
                //     request that allows the credential of a security key only.
                Operation::Get(request) => {
                    !request.is_conditional
                        && (!state.platform.has_loaded_credentials
                            || !state.platform.credential_options(request).is_empty())
                }
            };
            (can_use_platform, request.operation.is_for_new_credential())
        };
        // NB: Nothing is opened either where the platform cannot verify the user of the ceremony, or where it has no
        //     passkey to find.
        can_use_platform
            && self.can_verify_user_with_platform(document.can_show_security_key_prompt)
            && (is_for_new_credential || self.host.has(Means::PlatformCanHaveCredentials))
    }

    /// Makes the ceremony of the request wait.
    fn wait(&self, id: RequestId, wait: Wait) -> Option<WaitId> {
        let mut state = self.state();
        let wait_id = state.next_wait_id();
        let (_, ceremony) = state.ceremony(id)?;
        ceremony.wait_id = wait_id;
        ceremony.wait = wait;
        Some(wait_id)
    }

    /// Lets the platform open what keeps its credentials, and goes on after that. A page that takes its request back
    /// does not wait for the user.
    fn open_storage(&self, id: RequestId, opener: StorageOpener, next: Next) {
        let wait = Wait::ForStorage {
            storage_request: None,
            next,
        };
        let Some(wait_id) = self.wait(id, wait) else {
            return;
        };
        let request_id = self.host.open_storage(wait_id, opener);
        // NB: The answer can be there already, and then the ceremony went on and has its own way to be stopped.
        if let Some(request) = self.state().request_waiting(wait_id)
            && let Some(Wait::ForStorage { storage_request, .. }) =
                request.ceremony.as_mut().map(|ceremony| &mut ceremony.wait)
        {
            *storage_request = Some(request_id);
        }
    }

    fn verify_user(&self, id: RequestId) {
        let (action, rp_id, can_ask_for_pin) = {
            let mut state = self.state();
            let Some((operation, ceremony)) = state.ceremony(id) else {
                return;
            };
            let rp_id = operation.rp_id().to_owned();
            // NB: This is what the platform tells the user that they verify for.
            let action = match operation {
                Operation::Create(_) => format!("create a passkey for {rp_id}"),
                Operation::Get(_) => format!("sign in to {rp_id} with a passkey"),
            };
            (action, rp_id, ceremony.document.can_show_security_key_prompt)
        };
        let Some(wait_id) = self.wait(id, Wait::ForUserVerification(None)) else {
            return;
        };
        // NB: A platform that verifies the user with a PIN asks for it where the ceremony asks the user.
        let verification = self.host.verify_user(id, wait_id, &action, can_ask_for_pin, &rp_id);
        if let Some(request) = self.state().request_waiting(wait_id)
            && let Some(ceremony) = &mut request.ceremony
        {
            ceremony.wait = Wait::ForUserVerification(Some(verification));
        }
    }

    fn go_on(&self, id: RequestId, next: Next) {
        match next {
            Next::StartFlow => self.start_flow(id),
            Next::VerifyUser => self.verify_user(id),
            // NB: The user chose this, so the platform can ask them again to open what keeps the credentials, which
            //     they did not do when the ceremony started.
            Next::OpenStorageAndStartFlow => self.open_storage(id, StorageOpener::User, Next::StartFlow),
            Next::OpenStorageAndVerifyUser => {
                // NB: The platform asks for the user verification with a prompt of its own. A PIN is asked for in the
                //     prompt of the ceremony.
                if !self.host.has(Means::PlatformVerifiesUserWithPin) {
                    self.host.dismiss_prompt(id);
                }
                self.open_storage(id, StorageOpener::User, Next::VerifyUser);
            }
            Next::UseExternalAuthenticator => self.use_external_authenticator(id),
        }
    }

    /// Goes on after the call that runs now, see `IsAfterAnswer`.
    fn go_on_later(&self, id: RequestId, next: Next) {
        if let Some(wait_id) = self.wait(id, Wait::ForEventLoop(next)) {
            self.host.defer(wait_id);
        }
    }

    /// Asks the user how the ceremony goes on, now that the platform opened what keeps the credentials, or did not.
    fn start_flow(&self, id: RequestId) {
        let (means, is_for_new_credential, is_conditional) = {
            let mut state = self.state();
            let Some((operation, ceremony)) = state.ceremony(id) else {
                return;
            };
            let document = &ceremony.document;
            let can_use_security_keys = self.can_use_external_authenticators(document);
            let means = flow::Means {
                can_verify_user_with_platform: self
                    .can_verify_user_with_platform(document.can_show_security_key_prompt),
                can_use_security_keys,
                can_ask_user: true,
                // NB: A phone needs no connection before the ceremony, so one is at hand wherever the client can reach
                //     phones.
                is_external_authenticator_at_hand: can_use_security_keys
                    && ((document.can_show_phone_prompt && self.host.has(Means::Phones))
                        || self.host.has(Means::ConnectedSecurityKey)),
            };
            (means, operation.is_for_new_credential(), operation.is_conditional())
        };

        if !is_for_new_credential && means.can_verify_user_with_platform {
            let has_loaded_credentials = self.state().platform.load(&self.host);
            self.tell_settings_pages();
            // NB: A platform that has passkeys and did not give them, such as a keyring that stayed locked, is not a
            //     platform without a passkey for the request. The user chooses to have it opened again, or to use a
            //     security key.
            if !has_loaded_credentials && !is_conditional && self.host.has(Means::PlatformCanHaveCredentials) {
                let offers_external_authenticator = means.can_use_security_keys;
                let mut options = vec![Utf16String::from_utf8("Try again")];
                if offers_external_authenticator {
                    options.push(self.external_authenticator_option());
                }
                let wait = Wait::ForAnswerAboutPasskeysNotRead {
                    offers_external_authenticator,
                };
                self.choose(id, wait, PasskeyChoiceKind::PasskeysNotRead, &options);
                return;
            }
        }

        let step = {
            let mut state = self.state();
            let state = &mut *state;
            let Some(request) = state.requests.iter_mut().find(|request| request.id == id) else {
                return;
            };
            let Some(ceremony) = &mut request.ceremony else {
                return;
            };
            let (flow, step) = match &request.operation {
                Operation::Create(request) => {
                    Flow::for_new_credential(&means, request.authenticator_attachment, &request.public_key_algorithms)
                }
                Operation::Get(request) => {
                    // Prompt the user to select a public key credential source selectedCredential from
                    // credentialOptions.
                    // NB: The newest credential comes first for the user.
                    let mut options = Vec::new();
                    if means.can_verify_user_with_platform {
                        options = state.platform.credential_options(request);
                        options.reverse();
                    }
                    ceremony.credential_ids = options.iter().map(|option| option.id.clone()).collect();
                    ceremony.accounts = options.iter().map(|option| or_unnamed(option.account())).collect();
                    let account_count = u32::try_from(options.len()).unwrap_or(u32::MAX);
                    Flow::for_assertion(&means, request.is_conditional, account_count)
                }
            };
            ceremony.flow = Some(flow);
            step
        };
        self.do_step(id, step, IsAfterAnswer::No);
    }

    /// Goes on with the flow of the ceremony after the event.
    fn handle_in_flow(&self, id: RequestId, event: FlowEvent, is_after_answer: IsAfterAnswer) {
        let step = self
            .state()
            .ceremony(id)
            .and_then(|(_, ceremony)| ceremony.flow.as_mut())
            .map(|flow| flow.handle(event));
        if let Some(step) = step {
            self.do_step(id, step, is_after_answer);
        }
    }

    fn do_step(&self, id: RequestId, step: Step, is_after_answer: IsAfterAnswer) {
        match (step, is_after_answer) {
            // If the user does not consent or if user verification fails, return an error code equivalent to
            // "NotAllowedError" and terminate the operation.
            (Step::Refuse, _) => self.complete(id, &NOT_ALLOWED),
            (Step::Ask(question), _) => self.ask(id, question),
            (Step::Proceed { account }, _) => self.use_platform_authenticator(id, account),
            (Step::VerifyUser, IsAfterAnswer::No) => self.verify_user(id),
            (Step::VerifyUser, IsAfterAnswer::Yes) => self.go_on_later(id, Next::OpenStorageAndVerifyUser),
            (Step::UseSecurityKey, IsAfterAnswer::No) => self.use_external_authenticator(id),
            (Step::UseSecurityKey, IsAfterAnswer::Yes) => self.go_on_later(id, Next::UseExternalAuthenticator),
        }
    }

    /// What the user chooses to go on with an authenticator that is not built in.
    fn external_authenticator_option(&self) -> Utf16String {
        Utf16String::from_utf8(if self.host.has(Means::Phones) {
            "Use a phone or security key"
        } else {
            "Use a security key"
        })
    }

    fn choose(&self, id: RequestId, wait: Wait, kind: PasskeyChoiceKind, options: &[Utf16String]) {
        let rp_id = self.rp_id_of(id);
        if let Some(wait_id) = self.wait(id, wait) {
            self.host.choose(id, wait_id, kind, &rp_id, options);
        }
    }

    fn rp_id_of(&self, id: RequestId) -> String {
        let mut state = self.state();
        state
            .request(id)
            .map_or_else(String::new, |request| request.operation.rp_id().to_owned())
    }

    fn ask(&self, id: RequestId, question: Question) {
        let accounts = || {
            let mut state = self.state();
            state
                .ceremony(id)
                .map_or_else(Vec::new, |(_, ceremony)| ceremony.accounts.clone())
        };
        let (kind, options) = match question {
            Question::Authenticator => (
                PasskeyChoiceKind::Authenticator,
                vec![
                    Utf16String::from_utf8("This device"),
                    Utf16String::from_utf8(if self.host.has(Means::Phones) {
                        "Phone or security key"
                    } else {
                        "Security key"
                    }),
                ],
            ),
            Question::Account => (PasskeyChoiceKind::Account, accounts()),
            Question::AccountOrSecurityKey => {
                let mut options = accounts();
                options.push(self.external_authenticator_option());
                (PasskeyChoiceKind::AccountOrSecurityKey, options)
            }
            Question::AccountForFormControl => (PasskeyChoiceKind::AccountForFormControl, accounts()),
            // NB: With no options for PasskeyChoiceKind::Account, the user is told that there is no passkey.
            Question::NoPasskey => (PasskeyChoiceKind::Account, Vec::new()),
            Question::OtherWaysToSignIn | Question::OtherWaysToCreate => (
                if question == Question::OtherWaysToSignIn {
                    PasskeyChoiceKind::OtherWaysToSignIn
                } else {
                    PasskeyChoiceKind::OtherWaysToCreate
                },
                vec![
                    Utf16String::from_utf8("Try again"),
                    self.external_authenticator_option(),
                ],
            ),
        };
        self.choose(id, Wait::ForAnswerInFlow, kind, &options);
    }

    /// The built-in authenticator does the operation, for a user that the platform verified, with the account that they
    /// chose, when they did.
    fn use_platform_authenticator(&self, id: RequestId, account: Option<u32>) {
        let answer = {
            let mut state = self.state();
            let state = &mut *state;
            let Some(request) = state.requests.iter().find(|request| request.id == id) else {
                return;
            };
            let Some(ceremony) = &request.ceremony else {
                return;
            };
            match &request.operation {
                Operation::Create(request) => state.platform.make_credential(&self.host, &ceremony.document, request),
                Operation::Get(request) => {
                    // NB: The authenticator then has one credential to use for the request.
                    let credential_id = account.map(|account| ceremony.credential_ids[account as usize].clone());
                    state
                        .platform
                        .get_assertion(&self.host, &ceremony.document, request, credential_id)
                }
            }
        };
        self.tell_settings_pages();
        self.complete(id, &answer);
    }

    /// The security keys and the phones get the request, as the Relying Party made it.
    fn use_external_authenticator(&self, id: RequestId) {
        let Some(wait_id) = self.wait(id, Wait::Nothing) else {
            return;
        };
        let (requests, pin, rp_id, kind, can_show_phone_prompt) = {
            let mut state = self.state();
            let Some((operation, ceremony)) = state.ceremony(id) else {
                return;
            };
            let external = match &mut ceremony.external {
                Some(external) => external,
                external => {
                    let Some((client_data_json, client_data_hash)) = client_data_of(operation, &ceremony.document)
                    else {
                        drop(state);
                        self.complete(id, &NOT_ALLOWED);
                        return;
                    };
                    external.insert(ExternalCeremony {
                        client_data_json,
                        client_data_hash,
                        pin: None,
                        device_that_wants_pin: None,
                    })
                }
            };
            let request = || operation.external_request(&external.client_data_hash);
            let requests = (request(), request());
            let kind = if operation.is_for_new_credential() {
                SecurityKeyPromptKind::CreatePasskey
            } else {
                SecurityKeyPromptKind::SignIn
            };
            let can_show_phone_prompt = ceremony.document.can_show_phone_prompt;
            let rp_id = operation.rp_id().to_owned();
            (requests, external.pin.take(), rp_id, kind, can_show_phone_prompt)
        };

        let (phone, qr_code) = (can_show_phone_prompt && self.host.has(Means::Phones))
            .then(|| Phone::start(self.host, id, wait_id, requests.0))
            .flatten()
            .unzip();
        // NB: With a phone to scan the QR code with, the user may not mean the security key that is connected. Only a
        //     key that the user touches then ends the wait for the phone.
        let is_beside_phone = phone.is_some();
        let security_keys = self
            .host
            .has(Means::SecurityKeys)
            .then(|| SecurityKeyRequest::start(self, wait_id, requests.1, pin, is_beside_phone));

        // NB: Every request goes to the same keys, and a key cannot say which one its user means to answer with a
        //     touch. The ceremony that the user began last is thus the only one that waits for a key, so that a touch
        //     cannot answer the request of a tab that the user has left.
        let others: Vec<RequestId> = {
            let mut state = self.state();
            if let Some((_, ceremony)) = state.ceremony(id) {
                ceremony.wait = Wait::ForExternalAuthenticator {
                    _security_keys: security_keys,
                    phone,
                };
            }
            let waits = |request: &&Request| {
                request.id != id
                    && request
                        .ceremony
                        .as_ref()
                        .is_some_and(|ceremony| matches!(ceremony.wait, Wait::ForExternalAuthenticator { .. }))
            };
            state.requests.iter().filter(waits).map(|request| request.id).collect()
        };
        for other in others {
            self.stop_waiting(other);
            self.complete(other, &NOT_ALLOWED);
        }
        self.host
            .show_security_key_prompt(id, wait_id, kind, &rp_id, &qr_code.unwrap_or_default());
    }

    /// Ends what the ceremony waits for, and gives it.
    fn stop_waiting(&self, id: RequestId) -> Wait {
        let mut state = self.state();
        let wait_id = state.next_wait_id();
        let Some((_, ceremony)) = state.ceremony(id) else {
            return Wait::Nothing;
        };
        ceremony.wait_id = wait_id;
        std::mem::replace(&mut ceremony.wait, Wait::Nothing)
    }

    /// A security key answered, or no key can. The device is the one that the user chose, when it needs its PIN or did
    /// not take it.
    fn security_key_answered(
        &self,
        wait: WaitId,
        result: Result<Credentials, SecurityKeyError>,
        device_that_wants_pin: Option<u64>,
    ) {
        if let Some(id) = self.request_waiting(wait) {
            self.external_authenticator_answered(id, result, ExternalAuthenticator::SecurityKey, device_that_wants_pin);
        }
    }

    fn handle_phone_event(&self, wait_id: WaitId, event: &PhoneEvent) {
        let phone_of = |state: &mut State, change: &mut dyn FnMut(&mut Option<Box<Phone>>)| {
            if let Some(Wait::ForExternalAuthenticator { phone, .. }) = state
                .request_waiting(wait_id)
                .and_then(|request| request.ceremony.as_mut())
                .map(|ceremony| &mut ceremony.wait)
            {
                change(phone);
            }
        };
        let mut phone = None;
        phone_of(&mut self.state(), &mut |slot| phone = slot.take());
        let Some(result) = phone.as_mut().map(|phone| phone.handle(event)) else {
            return;
        };
        phone_of(&mut self.state(), &mut |slot| *slot = phone.take());
        if let Some(result) = result
            && let Some(id) = self.request_waiting(wait_id)
        {
            self.external_authenticator_answered(id, result, ExternalAuthenticator::Phone, None);
        }
    }

    fn external_authenticator_answered(
        &self,
        id: RequestId,
        result: Result<Credentials, SecurityKeyError>,
        authenticator: ExternalAuthenticator,
        device_that_wants_pin: Option<u64>,
    ) {
        // NB: One authenticator answered. The others no longer wait for the user.
        drop(self.stop_waiting(id));
        self.host.dismiss_prompt(id);

        let client_data_json = {
            let mut state = self.state();
            let Some(external) = state.ceremony(id).and_then(|(_, ceremony)| ceremony.external.as_mut()) else {
                return;
            };
            // NB: A PIN that the user then gives is for the key that the user chose, and for no other key.
            external.device_that_wants_pin = device_that_wants_pin;
            external.client_data_json.clone()
        };
        match result {
            Err(error) => self.handle_external_error(id, error, authenticator),
            // -> If any authenticator indicates success,
            Ok(Credentials::New(attestation)) => {
                let answer = Answer::Created {
                    client_data_json,
                    // NB: A phone is reached over the hybrid transport, and is the platform authenticator of itself.
                    transports: match authenticator {
                        ExternalAuthenticator::Phone => vec!["hybrid", "internal"],
                        ExternalAuthenticator::SecurityKey => vec!["usb"],
                    },
                    attachment: AuthenticatorAttachment::CrossPlatform,
                    attestation,
                };
                self.complete(id, &answer);
            }
            Ok(Credentials::Assertions(assertions)) if assertions.len() <= 1 => {
                self.complete_with_assertion(id, assertions.into_iter().next());
            }
            // NB: The authenticator gave an assertion for each of its credentials for the Relying Party, and the user
            //     selects one.
            Ok(Credentials::Assertions(assertions)) => {
                let account = |assertion: &Assertion| {
                    let names = [&assertion.user_name, &assertion.user_display_name];
                    let name = names.into_iter().find(|name| !name.is_empty());
                    or_unnamed(name.map_or_else(Utf16String::default, |name| Utf16String::from_utf8(name)))
                };
                let accounts: Vec<Utf16String> = assertions.iter().map(account).collect();
                self.choose(
                    id,
                    Wait::ForChoiceOfAssertion(assertions),
                    PasskeyChoiceKind::Account,
                    &accounts,
                );
            }
        }
    }

    fn complete_with_assertion(&self, id: RequestId, assertion: Option<Assertion>) {
        let external = self
            .state()
            .ceremony(id)
            .and_then(|(_, ceremony)| ceremony.external.take());
        let answer = match (external, assertion) {
            (Some(external), Some(assertion)) => Answer::Asserted {
                client_data_json: external.client_data_json,
                attachment: AuthenticatorAttachment::CrossPlatform,
                assertion,
            },
            _ => NOT_ALLOWED,
        };
        self.complete(id, &answer);
    }

    fn handle_external_error(&self, id: RequestId, error: SecurityKeyError, authenticator: ExternalAuthenticator) {
        let rp_id = self.rp_id_of(id);
        // NB: Only a view that can ask for the PIN of a key gets to use one.
        match after_error(error, authenticator, true) {
            AfterError::AskForPin(reason) => {
                if let Some(wait_id) = self.wait(id, Wait::ForPin(authenticator)) {
                    self.host.request_pin(id, wait_id, reason, &rp_id);
                }
            }
            AfterError::End(message, error) => {
                if let Some(message) = message {
                    self.host.show_message(id, message, &rp_id);
                }
                self.complete(id, &Answer::Refused(error));
            }
        }
    }

    /// Goes on with the PIN that the user gave, which is in Unicode Normalization Form C, as CTAP wants it.
    fn handle_pin(&self, id: RequestId, pin: Secret, authenticator: ExternalAuthenticator) {
        // If the user does not consent, return an error code equivalent to "NotAllowedError" and terminate the
        // operation.
        if pin.is_empty() {
            self.complete(id, &NOT_ALLOWED);
            return;
        }
        // NB: A PIN has at least four code points, and takes at most 63 bytes in UTF-8. A key counts anything else as a
        //     wrong PIN, which takes away one of the few tries that the user has, so the key does not get it.
        let code_point_count = pin.iter().filter(|byte| **byte & 0xc0 != 0x80).count();
        if code_point_count < 4 || pin.len() > 63 {
            self.handle_external_error(id, SecurityKeyError::PinInvalid, authenticator);
            return;
        }
        if let Some(external) = self
            .state()
            .ceremony(id)
            .and_then(|(_, ceremony)| ceremony.external.as_mut())
        {
            // NB: A PIN that is for no key goes to no key.
            external.pin = external
                .device_that_wants_pin
                .map(|device_id| Pin { bytes: pin, device_id });
        }
        self.use_external_authenticator(id);
    }

    fn request_waiting(&self, wait: WaitId) -> Option<RequestId> {
        self.state().request_waiting(wait).map(|request| request.id)
    }

    /// Goes on with the ceremony that waits with this ID, if one still does.
    pub fn did_happen(&self, wait_id: WaitId, event: Event) {
        if let Event::Phone(event) = event {
            self.handle_phone_event(wait_id, &event);
            return;
        }
        let Some(id) = self.request_waiting(wait_id) else {
            return;
        };
        match (self.stop_waiting(id), event) {
            (Wait::ForStorage { next, .. }, Event::OpenedStorage) | (Wait::ForEventLoop(next), Event::Deferred) => {
                self.go_on(id, next);
            }
            (Wait::ForAnswerInFlow, Event::Chose(answer)) => {
                self.handle_in_flow(id, FlowEvent::Chose(answer), IsAfterAnswer::Yes);
            }
            (
                Wait::ForAnswerAboutPasskeysNotRead {
                    offers_external_authenticator,
                },
                Event::Chose(Some(answer)),
            ) => {
                let next = if answer == 1 && offers_external_authenticator {
                    Next::UseExternalAuthenticator
                } else {
                    Next::OpenStorageAndStartFlow
                };
                self.go_on_later(id, next);
            }
            (Wait::ForUserVerification(_), Event::VerifiedUser(is_verified)) => {
                // NB: The prompt for the PIN waits for what came of the PIN.
                if self.host.has(Means::PlatformVerifiesUserWithPin) {
                    self.host.dismiss_prompt(id);
                }
                self.handle_in_flow(id, FlowEvent::Verified(is_verified), IsAfterAnswer::No);
            }
            (Wait::ForPin(authenticator), Event::GavePin(pin)) => self.handle_pin(id, pin, authenticator),
            (Wait::ForChoiceOfAssertion(mut assertions), Event::Chose(Some(index)))
                if (index as usize) < assertions.len() =>
            {
                self.complete_with_assertion(id, Some(assertions.swap_remove(index as usize)));
            }
            // If the user does not consent, return an error code equivalent to "NotAllowedError" and terminate the
            // operation.
            // NB: The requests to the security keys and to a phone end here, with the wait.
            (wait, _) => {
                drop(wait);
                self.complete(id, &NOT_ALLOWED);
            }
        }
    }

    /// <https://w3c.github.io/webauthn/#dom-publickeycredential-isuserverifyingplatformauthenticatoravailable>
    pub fn is_user_verifying_platform_authenticator_available(&self, view_id: u64, can_ask_for_pin: bool) -> bool {
        let mut state = self.state();
        let virtual_authenticators = of_view(&mut state.virtual_authenticators, view_id);
        if virtual_authenticators.is_empty() {
            return self.can_verify_user_with_platform(can_ask_for_pin);
        }
        virtual_authenticators.iter().any(|authenticator| {
            authenticator.attachment() == AuthenticatorAttachment::Platform
                && authenticator.configuration.has_user_verification
        })
    }

    /// The passkeys that the platform keeps, as the settings page takes them.
    pub fn passkeys_for_settings(&self) -> Value {
        let has_platform = self.host.has(Means::PlatformBackend);
        let mut passkeys = Some(Vec::new());
        if has_platform {
            self.state().platform.load(&self.host);
            self.tell_settings_pages();
            passkeys = self.state().platform.passkeys();
        }
        json!({
            "available": has_platform && self.host.has(Means::PlatformCanKeepCredentials),
            "failed": passkeys.is_none(),
            "passkeys": passkeys.unwrap_or_default(),
        })
    }

    /// Whether the passkey is gone, from the platform too. The ID is that of `passkeys_for_settings()`.
    pub fn remove_passkey(&self, id: &str) -> bool {
        let is_removed = base64url_decode(id).is_some_and(|id| self.state().platform.remove_passkey(&self.host, &id));
        self.tell_settings_pages();
        is_removed
    }
}
