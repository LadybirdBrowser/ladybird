/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The registration and authentication ceremonies, https://w3c.github.io/webauthn/#sctn-createCredential and
//! https://w3c.github.io/webauthn/#sctn-getAssertion
//!
//! The browser process holds the authenticators, and is the WebAuthn client where it counts: It takes the origin of
//! the caller from what it knows about the document, checks the Relying Party ID against it, and builds the client
//! data. The steps here that the browser process runs again are the ones whose exceptions script can see.

use core::cell::{Cell, RefCell};

use ak::Utf16String;
use libipc_rust::wire::{Decode, Encode, Utf8String};
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcWeak, MarkedVec, NativeClosure, NativeFunction, PropertyKey,
    ThrowCompletionOr, Trace, Value, Vm,
};
use liburl_rust::origin::{Host, Origin};
use liburl_rust::url::HostKind;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::text_control_editing::conditional_web_authentication_request_started;
use libwebcommon_rust::html::cross_process_id::CrossProcessId;

use super::authenticator_assertion_response::AuthenticatorAssertionResponse;
use super::authenticator_attestation_response::AuthenticatorAttestationResponse;
use super::public_key_credential::{
    AnyAuthenticatorResponse, AuthenticationExtensionsClientOutputs, CredentialPropertiesOutput, PublicKeyCredential,
    PublicKeyCredentialCreationOptions, PublicKeyCredentialDescriptor, PublicKeyCredentialRequestOptions,
};
use crate::bindings::conversions::BufferSource;
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::{Ref, allocate, with_temporary_execution_context, wrap};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::{StoredPromise, on_main_thread, with_call_context};
use crate::bindings::{Exception, WebIdlResult};
use crate::credential_management::credential::CredentialMediationRequirement;
use crate::dom::abort_signal::{AbortAlgorithm, AbortSignal};
use crate::dom::document::{CppDocument, document_of, is_a_registrable_domain_suffix_of_or_is_equal_to};
use crate::page::page_client::{CppPageClient, RequestScope};
use crate::page::state::{PageState, PageStateRef};
use crate::webidl::world_bytes::WorldBytes;

pub(crate) use crate::ipc_types::{
    Web_WebAuthentication_GetAssertionResponse as GetAssertionResponse,
    Web_WebAuthentication_MakeCredentialResponse as MakeCredentialResponse,
};

/// https://w3c.github.io/webauthn/#enumdef-authenticatorattachment
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub(crate) enum AuthenticatorAttachment {
    Platform,
    CrossPlatform,
}

/// https://w3c.github.io/webauthn/#enumdef-residentkeyrequirement
#[repr(u8)]
#[derive(Clone, Copy, Encode, Decode)]
pub(crate) enum ResidentKeyRequirement {
    Discouraged,
    Preferred,
    Required,
}

/// https://w3c.github.io/webauthn/#enumdef-userverificationrequirement
#[repr(u8)]
#[derive(Clone, Copy, Encode, Decode)]
pub(crate) enum UserVerificationRequirement {
    Required,
    Preferred,
    Discouraged,
}

/// Why a ceremony gave no credential, named after the DOMException that the page gets.
#[repr(u8)]
#[derive(Clone, Copy, Trace, Encode, Decode)]
pub(crate) enum AuthenticatorError {
    NotAllowed,
    InvalidState,
    Security,
    NotSupported,
    Constraint,
}

/// What the page asks the browser process for, encoded as the struct of the same name in
/// LibWebCommon/WebAuthentication/AuthenticatorMessages.h.
#[derive(Encode, Decode)]
pub(crate) struct MakeCredentialRequest {
    challenge: Vec<u8>,
    rp_id: Utf8String,
    rp_name: Utf16String,
    user_id: Vec<u8>,
    user_name: Utf16String,
    user_display_name: Utf16String,
    public_key_algorithms: Vec<i32>,
    exclude_credential_ids: Vec<Vec<u8>>,
    authenticator_attachment: Option<AuthenticatorAttachment>,
    resident_key: ResidentKeyRequirement,
    user_verification: UserVerificationRequirement,
    timeout: Option<u32>,
}

/// As MakeCredentialRequest.
#[derive(Encode, Decode)]
pub(crate) struct GetAssertionRequest {
    challenge: Vec<u8>,
    rp_id: Utf8String,
    allow_credential_ids: Vec<Vec<u8>>,
    user_verification: UserVerificationRequirement,
    timeout: Option<u32>,
    is_conditional: bool,
}

/// What the browser process answers, encoded as the AK::Variant that it is there.
#[derive(Encode, Decode)]
pub(crate) enum CeremonyResult<Response> {
    Response(Response),
    Error(AuthenticatorError),
}

pub(crate) type MakeCredentialResult = CeremonyResult<MakeCredentialResponse>;
pub(crate) type GetAssertionResult = CeremonyResult<GetAssertionResponse>;

impl<Response> CeremonyResult<Response> {
    /// The result that stands for the reply, if there is one.
    pub(crate) fn into_result(reply: Option<Self>) -> Result<Response, AuthenticatorError> {
        match reply {
            Some(Self::Response(response)) => Ok(response),
            Some(Self::Error(error)) => Err(error),
            None => Err(AuthenticatorError::NotAllowed),
        }
    }
}

/// https://w3c.github.io/webappsec-credential-management/#same-origin-with-its-ancestors
pub(crate) fn is_same_origin_with_its_ancestors(vm: &Vm, document: &CppDocument) -> bool {
    if document.navigable().is_none() {
        return false;
    }
    // 3. For each navigable of document's ancestor navigables: if navigable's active document's origin is not same
    //    origin with origin, return false.
    // NB: An ancestor can be a navigable of another process, whose origin the browser process tells this one.
    let origin = document.origin();
    document.ancestor_navigables(vm).values().iter().all(|navigable| {
        navigable
            .active_document_origin()
            .is_some_and(|ancestor_origin| ancestor_origin.is_same_origin(&origin))
    })
}

/// The promise of a ceremony that the browser process runs, and what its result needs.
#[derive(Trace)]
pub(crate) struct PendingCeremony {
    page: PageStateRef,
    #[gc(untraced)]
    document_id: CrossProcessId,
    // The request to the browser process, which ends with the ceremony.
    #[gc(untraced)]
    request: RefCell<Option<RequestScope>>,
    promise: StoredPromise,
    // The signal that can abort the ceremony, and its algorithm that does so, which is there until the ceremony ends.
    signal: Option<Ref<AbortSignal>>,
    #[gc(untraced)]
    abort_algorithm_id: Cell<Option<u64>>,
    // Whether the Relying Party asked for the credProps extension, https://w3c.github.io/webauthn/#sctn-authenticator-credential-properties-extension
    #[gc(untraced)]
    wants_credential_properties: bool,
}

static PENDING_CEREMONY_CLASS: EmbedderClass<PendingCeremony> = EmbedderClass::new("PendingCeremony");

impl EmbedderValue for PendingCeremony {
    const CLASS: &'static EmbedderClass<Self> = &PENDING_CEREMONY_CLASS;
}

type PendingCeremonyRef = Gc<EmbedderCell<PendingCeremony>>;

impl PendingCeremony {
    /// Sends the request of a new ceremony with `send`, which has a weak reference to the ceremony for the reply: The
    /// page keeps the ceremony alive until it ends.
    fn start(
        vm: &Vm,
        caller: &Caller<'_>,
        promise: StoredPromise,
        signal: Option<Ref<AbortSignal>>,
        wants_credential_properties: bool,
        send: impl FnOnce(&CppPageClient, CrossProcessId, &RequestScope, GcWeak<EmbedderCell<Self>>),
    ) {
        let document = caller.window.associated_document();
        let page = PageState::of_document(&document);
        let document_id = document.cross_process_id();
        let ceremony = PENDING_CEREMONY_CLASS.allocate(vm, |_| Self {
            page,
            document_id,
            request: RefCell::new(None),
            promise,
            signal,
            abort_algorithm_id: Cell::new(None),
            wants_credential_properties,
        });
        page.web_authentication_ceremonies.borrow_mut(vm).push(ceremony);
        let request = RequestScope::new();
        send(&page.client, document_id, &request, GcWeak::new(vm.heap(), ceremony));
        *ceremony.request.borrow_mut() = Some(request);
        ceremony.abort_algorithm_id.set(cancel_when_aborted(vm, ceremony));
    }

    /// Ends the ceremony, and with it the request if the browser process did not answer it yet.
    fn end(ceremony: PendingCeremonyRef, vm: &Vm) {
        let ceremonies = &ceremony.page.web_authentication_ceremonies;
        ceremonies
            .borrow_mut(vm)
            .retain(|other| other.as_non_null() != ceremony.as_non_null());
        let request = ceremony.request.take();
        drop(request);
    }

    /// Ends the ceremony with a result, and answers whether the result settles the promise.
    fn complete(ceremony: PendingCeremonyRef, vm: &Vm) -> bool {
        Self::end(ceremony, vm);
        // NB: A signal that outlives the ceremony does not keep the promise alive, or take back a request that is over.
        if let (Some(signal), Some(id)) = (&ceremony.signal, ceremony.abort_algorithm_id.take()) {
            // The abort algorithm rejects the promise even if a reply is on its way.
            if signal.aborted() {
                return false;
            }
            AbortSignal::remove_abort_algorithm(*signal, vm, id);
        }
        true
    }
}

/// The ceremonies of a document that is going away end without a credential.
#[unsafe(no_mangle)]
pub extern "C" fn web_authentication_document_is_going_away(document: &NodeCell) {
    let vm = Vm::of_this_thread();
    let document = document_of(vm, document);
    let document_id = document.cross_process_id();
    let page = PageState::of_document(&document);
    let ended = MarkedVec::new(vm);
    for ceremony in page.web_authentication_ceremonies.borrow().iter() {
        if ceremony.document_id == document_id {
            ended.push(*ceremony);
        }
    }
    for ceremony in (0..).map_while(|index| ended.get(index)) {
        if PendingCeremony::complete(ceremony, vm) {
            reject_with_authenticator_error(vm, ceremony.promise, AuthenticatorError::NotAllowed);
        }
    }
}

/// The exception that the error of the browser process stands for.
fn exception_from_authenticator_error(error: AuthenticatorError) -> Exception {
    let (name, message) = match error {
        AuthenticatorError::NotAllowed => ("NotAllowedError", "The operation either timed out or was not allowed"),
        AuthenticatorError::InvalidState => (
            "InvalidStateError",
            "The authenticator already has a credential for this user",
        ),
        AuthenticatorError::Security => ("SecurityError", "The Relying Party ID is not valid for this origin"),
        AuthenticatorError::NotSupported => (
            "NotSupportedError",
            "No authenticator supports the requested algorithms",
        ),
        AuthenticatorError::Constraint => ("ConstraintError", "No authenticator meets the requirements"),
    };
    Exception::dom(name, message)
}

fn authenticator_attachment_string(attachment: AuthenticatorAttachment) -> Utf16String {
    Utf16String::from_utf8(match attachment {
        AuthenticatorAttachment::Platform => "platform",
        AuthenticatorAttachment::CrossPlatform => "cross-platform",
    })
}

/// https://w3c.github.io/webauthn/#enumdef-userverificationrequirement
fn user_verification_requirement(value: &Utf16String) -> UserVerificationRequirement {
    // NB: Client platforms MUST ignore unknown values, treating an unknown value as if the member does not exist, and
    //     the default of the member is "preferred".
    if *value == "required" {
        UserVerificationRequirement::Required
    } else if *value == "discouraged" {
        UserVerificationRequirement::Discouraged
    } else {
        UserVerificationRequirement::Preferred
    }
}

/// Get a copy of the bytes held by the buffer source, https://webidl.spec.whatwg.org/#dfn-get-buffer-source-copy
fn copy_of(buffer_source: &BufferSource) -> Vec<u8> {
    // SAFETY: Copying the bytes neither runs script nor allocates a cell.
    unsafe { buffer_source.with_bytes(<[u8]>::to_vec) }
}

/// The ids of the descriptors whose type is one that this implementation supports.
fn credential_ids_of(descriptors: &[PublicKeyCredentialDescriptor]) -> Vec<Vec<u8>> {
    descriptors
        .iter()
        .filter(|descriptor| descriptor.r#type == "public-key")
        .map(|descriptor| copy_of(&descriptor.id))
        .collect()
}

/// The Relying Party ID of a ceremony, as both ceremonies determine it from the origin of the caller.
fn determine_rp_id(caller_origin: &Origin, requested_rp_id: Option<&Utf16String>) -> WebIdlResult<String> {
    // Let callerOrigin be origin. If callerOrigin is an opaque origin, throw a "NotAllowedError" DOMException.
    let Origin::Tuple { host, domain, .. } = caller_origin else {
        return Err(Exception::dom(
            "NotAllowedError",
            "An opaque origin cannot use public key credentials",
        ));
    };

    // Let effectiveDomain be the callerOrigin's effective domain. If effective domain is not a valid domain, then
    // throw a "SecurityError" DOMException.
    // NOTE: An effective domain may resolve to a host, which can be represented in various manners, such as domain,
    //       ipv4 address, ipv6 address, opaque host, or empty host. Only the domain format of host is allowed here.
    let effective_domain: &Host = domain.as_ref().unwrap_or(host);
    if effective_domain.kind != HostKind::Domain || effective_domain.serialization.is_empty() {
        return Err(Exception::dom(
            "SecurityError",
            "The effective domain of the origin is not a valid domain",
        ));
    }

    match requested_rp_id {
        // -> is present
        //    If rp.id is not a registrable domain suffix of and is not equal to effectiveDomain, and if the client
        //    -> does not support related origin requests
        //       throw a "SecurityError" DOMException.
        // FIXME: Support related origin requests, https://w3c.github.io/webauthn/#sctn-related-origins
        Some(rp_id) => {
            if !is_a_registrable_domain_suffix_of_or_is_equal_to(rp_id, effective_domain) {
                return Err(Exception::dom(
                    "SecurityError",
                    "The Relying Party ID is not a registrable domain suffix of the origin",
                ));
            }
            Ok(String::from_utf16_lossy(&rp_id.to_utf16()))
        }
        // -> is not present
        //    Set rp.id to effectiveDomain.
        None => Ok(effective_domain.serialization.clone()),
    }
}

/// Rejects the promise with the abort reason of the signal as soon as the signal is aborted, and tells the browser
/// process to give up on the ceremony. A result that still comes after that settles nothing. The result is the ID of
/// the abort algorithm, to remove it with when the ceremony ends.
fn cancel_when_aborted(vm: &Vm, ceremony: PendingCeremonyRef) -> Option<u64> {
    let signal = ceremony.signal?;
    let algorithm = NativeFunction::create_closure(
        vm,
        AbortCeremony { ceremony, signal },
        0,
        const { &PropertyKey::from_constant_string("") },
        Some(ceremony.promise.realm()),
        None,
    );
    AbortSignal::add_abort_algorithm(signal, vm, AbortAlgorithm::Rust(algorithm))
}

#[derive(Trace)]
struct AbortCeremony {
    ceremony: PendingCeremonyRef,
    signal: Ref<AbortSignal>,
}

impl NativeClosure for AbortCeremony {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        self.ceremony.promise.reject(vm, self.signal.reason());
        PendingCeremony::end(self.ceremony, vm);
        Ok(Value::UNDEFINED)
    }
}

/// Settles the promise of a ceremony that the browser process failed.
fn reject_with_authenticator_error(vm: &Vm, promise: StoredPromise, error: AuthenticatorError) {
    let realm = promise.realm();
    // Queue a task on global's DOM manipulation task source to run the following substeps:
    queue_a_global_task(
        vm,
        realm.global_object(),
        TaskSource::DOMManipulation,
        (promise, error),
        |vm, (promise, error)| {
            // 1. Reject p with e.
            with_temporary_execution_context(promise.realm(), || {
                promise.reject_with_exception(vm, exception_from_authenticator_error(error));
            });
        },
    );
}

/// Settles the promise of a ceremony with the credential that it made.
fn resolve_with_credential(vm: &Vm, promise: StoredPromise, credential: Ref<PublicKeyCredential>) {
    let realm = promise.realm();
    // Queue a task on global's DOM manipulation task source to run the following substeps:
    queue_a_global_task(
        vm,
        realm.global_object(),
        TaskSource::DOMManipulation,
        (promise, credential),
        |vm, (promise, credential)| {
            // 1. Resolve p with the result of promise-calling r given global.
            let realm = promise.realm();
            with_temporary_execution_context(realm, || {
                let wrapper = with_call_context(vm, realm, |cx| wrap(cx, credential));
                promise.resolve(vm, Value::from_object(wrapper));
            });
        },
    );
}

fn make_credential_completed(
    ceremony: &GcWeak<EmbedderCell<PendingCeremony>>,
    response: Result<MakeCredentialResponse, AuthenticatorError>,
) {
    let vm = Vm::of_this_thread();
    let Some(ceremony) = ceremony
        .get()
        .filter(|ceremony| PendingCeremony::complete(*ceremony, vm))
    else {
        return;
    };
    let promise = ceremony.promise;
    let response = match response {
        Ok(response) => response,
        Err(error) => return reject_with_authenticator_error(vm, promise, error),
    };
    // If any authenticator indicates success,
    // 3. Let credentialCreationData be a struct whose items are:
    //    attestationObjectResult: whose value is the bytes returned from the successful authenticatorMakeCredential
    //        operation.
    //    clientDataJSONResult: whose value is the bytes of clientDataJSON.
    //    attestationConveyancePreferenceOption: whose value is the value of pkOptions.attestation.
    //    clientExtensionResults: whose value is an AuthenticationExtensionsClientOutputs object containing extension
    //        identifier → client extension output entries.
    // 4. Let constructCredentialAlg be an algorithm that takes a global object global, and whose steps are:
    // NB: The authenticator of the browser process gives no attestation ("none"), so there is no attestation
    //     statement to replace for an attestation conveyance preference.
    //    3. Let id be attestationObject.authData.attestedCredentialData.credentialId.
    //    4. Let pubKeyCred be a new PublicKeyCredential object associated with global whose fields are:
    //       [[identifier]]: id
    //       authenticatorAttachment: The AuthenticatorAttachment value matching the current authenticator attachment
    //           modality of authenticator.
    //       response: A new AuthenticatorAttestationResponse object associated with global whose fields are:
    //           clientDataJSON: A new ArrayBuffer, created using global's %ArrayBuffer%, containing the bytes of
    //               credentialCreationData.clientDataJSONResult.
    //           attestationObject: attestationObject
    //           [[transports]]: A sequence of zero or more unique DOMStrings, in lexicographical order, that the
    //               authenticator is believed to support.
    //       [[clientExtensionsResults]]: A new ArrayBuffer, created using global's %ArrayBuffer%, containing the
    //           bytes of credentialCreationData.clientExtensionResults.
    //    5. Return pubKeyCred.
    let mut transports: Vec<String> = response
        .transports
        .iter()
        .map(|transport| String::from_utf8_lossy(transport.as_bytes()).into_owned())
        .collect();
    transports.sort();
    transports.dedup();
    let client_data_json = WorldBytes::create(vm, &response.client_data_json);
    let attestation_object = WorldBytes::create(vm, &response.attestation_object);
    let attestation_response = allocate(vm, |_| {
        AuthenticatorAttestationResponse::new(
            client_data_json,
            attestation_object,
            transports
                .iter()
                .map(|transport| Utf16String::from_utf8(transport))
                .collect(),
            response.authenticator_data,
            response.public_key,
            response.public_key_algorithm,
        )
    });
    let client_extension_results = AuthenticationExtensionsClientOutputs {
        appid: None,
        appid_exclude: None,
        // https://w3c.github.io/webauthn/#sctn-authenticator-credential-properties-extension
        // Set clientExtensionResults["credProps"]["rk"] to the value of the requireResidentKey parameter that was
        // used in the invocation of the authenticatorMakeCredential operation.
        cred_props: ceremony
            .wants_credential_properties
            .then_some(CredentialPropertiesOutput {
                rk: Some(response.is_resident_key),
            }),
    };
    let raw_id = WorldBytes::create(vm, &response.credential_id);
    let credential = allocate(vm, |_| {
        PublicKeyCredential::new(
            raw_id,
            AnyAuthenticatorResponse::Attestation(attestation_response),
            Some(authenticator_attachment_string(response.authenticator_attachment)),
            client_extension_results,
        )
    });
    resolve_with_credential(vm, promise, credential);
}

fn get_assertion_completed(
    ceremony: &GcWeak<EmbedderCell<PendingCeremony>>,
    response: Result<GetAssertionResponse, AuthenticatorError>,
) {
    let vm = Vm::of_this_thread();
    let Some(ceremony) = ceremony
        .get()
        .filter(|ceremony| PendingCeremony::complete(*ceremony, vm))
    else {
        return;
    };
    let promise = ceremony.promise;
    let response = match response {
        Ok(response) => response,
        Err(error) => return reject_with_authenticator_error(vm, promise, error),
    };
    // If any authenticator indicates success,
    // 3. Let constructAssertionAlg be an algorithm that takes a global object global, and whose steps are:
    //    1. Let pubKeyCred be a new PublicKeyCredential object associated with global whose fields are:
    //       [[identifier]]: A new ArrayBuffer, created using global's %ArrayBuffer%, containing the bytes of
    //           assertionCreationData.credentialIdResult.
    //       authenticatorAttachment: The AuthenticatorAttachment value matching the current authenticator attachment
    //           modality of authenticator.
    //       response: A new AuthenticatorAssertionResponse object associated with global whose fields are:
    //           clientDataJSON, authenticatorData, signature, userHandle
    //       [[clientExtensionsResults]]: A new ArrayBuffer, created using global's %ArrayBuffer%, containing the
    //           bytes of assertionCreationData.clientExtensionResults.
    //    2. Return pubKeyCred.
    let client_data_json = WorldBytes::create(vm, &response.client_data_json);
    let authenticator_data = WorldBytes::create(vm, &response.authenticator_data);
    let signature = WorldBytes::create(vm, &response.signature);
    let user_handle = response
        .user_handle
        .map(|user_handle| WorldBytes::create(vm, &user_handle));
    let assertion_response = allocate(vm, |_| {
        AuthenticatorAssertionResponse::new(client_data_json, authenticator_data, signature, user_handle)
    });
    let raw_id = WorldBytes::create(vm, &response.credential_id);
    let credential = allocate(vm, |_| {
        PublicKeyCredential::new(
            raw_id,
            AnyAuthenticatorResponse::Assertion(assertion_response),
            Some(authenticator_attachment_string(response.authenticator_attachment)),
            AuthenticationExtensionsClientOutputs {
                appid: None,
                appid_exclude: None,
                cred_props: None,
            },
        )
    });
    resolve_with_credential(vm, promise, credential);
}

/// What create() knows about its caller.
pub(crate) struct Caller<'a> {
    pub(crate) window: &'a CppWindow,
    pub(crate) origin: &'a Origin,
    pub(crate) same_origin_with_ancestors: bool,
}

/// PublicKeyCredential's [[Create]](origin, options, sameOriginWithAncestors) internal method,
/// https://w3c.github.io/webauthn/#sctn-createCredential
///
/// The promise settles with the result of the ceremony, unless the steps here throw first.
pub(crate) fn create(
    vm: &Vm,
    caller: &Caller<'_>,
    promise: StoredPromise,
    pk_options: &PublicKeyCredentialCreationOptions<'_>,
    mediation: CredentialMediationRequirement,
    signal: Option<Ref<AbortSignal>>,
) -> WebIdlResult<()> {
    // 1. Assert: options.publicKey is present.

    // 2. If sameOriginWithAncestors is false:
    if !caller.same_origin_with_ancestors {
        // 1. If options.mediation is present with the value conditional:
        //    1. Throw a "NotAllowedError" DOMException
        if matches!(mediation, CredentialMediationRequirement::Conditional) {
            return Err(Exception::dom(
                "NotAllowedError",
                "A cross-origin frame cannot create a credential with conditional mediation",
            ));
        }

        // 2. If the relevant global object, as determined by the calling create() implementation, does not have
        //    transient activation:
        //    1. Throw a "NotAllowedError" DOMException.
        if !caller.window.has_transient_activation() {
            return Err(Exception::dom(
                "NotAllowedError",
                "A cross-origin frame needs a user activation to create a credential",
            ));
        }

        // 3. Consume user activation of the relevant global object.
        caller.window.consume_user_activation();

        // FIXME: 4. If the origin that is creating a credential is different from the top-level origin of the relevant
        //           global object (i.e., is a different origin than the user can see in the address bar), the client
        //           SHOULD make this fact clear to the user.
    }

    // NB: A later step throws a "NotAllowedError" DOMException for conditional mediation when the user agent has not
    //     recently mediated an authentication for the origin. This client keeps no record of one, and says with
    //     getClientCapabilities() that it has no conditional mediation for registration ceremonies, so that is always
    //     the case. The check is here, before anything goes to the browser process.
    // FIXME: Support conditional mediation for registration ceremonies.
    if matches!(mediation, CredentialMediationRequirement::Conditional) {
        return Err(Exception::dom(
            "NotAllowedError",
            "Conditional mediation is not supported for the creation of a credential",
        ));
    }

    // 3. Let pkOptions be the value of options.publicKey.

    // 4. If pkOptions.timeout is present, check if its value lies within a reasonable range as defined by the client
    //    and if not, correct it to the closest value lying within that range. Set a timer lifetimeTimer to this
    //    adjusted value. If pkOptions.timeout is not present, then set lifetimeTimer to a client-specific default.
    // NB: The browser process corrects the value and runs the timer, so that a page cannot keep a ceremony open.

    // 5. If the length of pkOptions.user.id is not between 1 and 64 bytes (inclusive) then throw a TypeError.
    // NB: All BufferSource objects used in this algorithm MUST be snapshotted when the algorithm begins.
    let user_id = copy_of(&pk_options.user.id);
    if user_id.is_empty() || user_id.len() > 64 {
        return Err(Exception::type_error(
            "The length of user.id must be between 1 and 64 bytes",
        ));
    }
    let challenge = copy_of(&pk_options.challenge);
    let exclude_credential_ids = credential_ids_of(&pk_options.exclude_credentials.values());

    // 6. Let callerOrigin be origin. If callerOrigin is an opaque origin, throw a "NotAllowedError" DOMException.
    // 7. Let effectiveDomain be the callerOrigin's effective domain. If effective domain is not a valid domain, then
    //    throw a "SecurityError" DOMException.
    // 8. If pkOptions.rp.id [...]
    let rp_id = determine_rp_id(caller.origin, pk_options.rp.id.as_ref())?;

    // 9. Let credTypesAndPubKeyAlgs be a new list whose items are pairs of PublicKeyCredentialType and a
    //    COSEAlgorithmIdentifier.
    let mut public_key_algorithms: Vec<i32> = Vec::new();

    // 10. If pkOptions.pubKeyCredParams's size
    // -> is zero
    //    Append the following pairs of PublicKeyCredentialType and COSEAlgorithmIdentifier values to
    //    credTypesAndPubKeyAlgs:
    //    - public-key and -7 ("ES256").
    //    - public-key and -257 ("RS256").
    if pk_options.pub_key_cred_params.is_empty() {
        public_key_algorithms.extend([-7, -257]);
    }
    // -> is non-zero
    //    For each current of pkOptions.pubKeyCredParams:
    else {
        for current in &pk_options.pub_key_cred_params {
            // 1. If current.type does not contain a PublicKeyCredentialType supported by this implementation, then
            //    continue.
            if current.r#type != "public-key" {
                continue;
            }

            // 2. Let alg be current.alg.
            // 3. Append the pair of current.type and alg to credTypesAndPubKeyAlgs.
            public_key_algorithms.push(current.alg);
        }

        // If credTypesAndPubKeyAlgs is empty, throw a "NotSupportedError" DOMException.
        if public_key_algorithms.is_empty() {
            return Err(Exception::dom(
                "NotSupportedError",
                "None of pubKeyCredParams has a supported credential type",
            ));
        }
    }

    // 11. Let clientExtensions be a new map and let authenticatorExtensions be a new map.
    // 12. If pkOptions.extensions is present, then for each extensionId → clientExtensionInput of
    //     pkOptions.extensions:
    //     1. If extensionId is not supported by this client platform or is not a registration extension, then
    //        continue.
    //     2. Set clientExtensions[extensionId] to clientExtensionInput.
    // NB: The one supported registration extension is credProps, a client extension with no authenticator input.
    let wants_credential_properties = pk_options
        .extensions
        .as_ref()
        .is_some_and(|extensions| extensions.cred_props == Some(true));
    // INTEROP: The appid extension is an authentication extension. A registration that names it is an error of the
    //          Relying Party, which the browsers report and do not ignore.
    if pk_options
        .extensions
        .as_ref()
        .is_some_and(|extensions| extensions.appid.is_some())
    {
        return Err(Exception::dom(
            "NotSupportedError",
            "The appid extension is only valid when getting a credential",
        ));
    }

    // 13. Let collectedClientData be a new CollectedClientData instance [...]
    // 14. Let clientDataJSON be the JSON-compatible serialization of client data constructed from
    //     collectedClientData.
    // 15. Let clientDataHash be the hash of the serialized client data represented by clientDataJSON.
    // NB: The browser process builds these, with the origin and the top-level origin that it knows the document by.

    // 16. If options.signal is present and aborted, throw the options.signal's abort reason.
    if let Some(signal) = &signal
        && signal.aborted()
    {
        promise.reject(vm, signal.reason());
        return Ok(());
    }

    // 20. For each authenticator that becomes available on this client device during the lifetime of lifetimeTimer
    //     [...]
    // NB: The browser process runs the rest of the algorithm with its authenticators. What it needs from
    //     pkOptions.authenticatorSelection are the three values below.
    let selection = pk_options.authenticator_selection.as_ref();
    // NB: An unknown value is treated as if the member does not exist.
    let authenticator_attachment = match selection.and_then(|selection| selection.authenticator_attachment.as_ref()) {
        Some(attachment) if *attachment == "platform" => Some(AuthenticatorAttachment::Platform),
        Some(attachment) if *attachment == "cross-platform" => Some(AuthenticatorAttachment::CrossPlatform),
        _ => None,
    };
    // https://w3c.github.io/webauthn/#dom-authenticatorselectioncriteria-residentkey
    // If no value is given then the effective value is required if requireResidentKey is true or discouraged if it
    // is false or absent.
    let resident_key = match selection {
        Some(selection) => match &selection.resident_key {
            Some(resident_key) if *resident_key == "discouraged" => ResidentKeyRequirement::Discouraged,
            Some(resident_key) if *resident_key == "preferred" => ResidentKeyRequirement::Preferred,
            Some(resident_key) if *resident_key == "required" => ResidentKeyRequirement::Required,
            _ if selection.require_resident_key => ResidentKeyRequirement::Required,
            _ => ResidentKeyRequirement::Discouraged,
        },
        None => ResidentKeyRequirement::Discouraged,
    };
    let user_verification = selection.map_or(UserVerificationRequirement::Preferred, |selection| {
        user_verification_requirement(&selection.user_verification)
    });

    let request = MakeCredentialRequest {
        challenge,
        rp_id: rp_id.into(),
        rp_name: pk_options.rp.parent.name.clone(),
        user_id,
        user_name: pk_options.user.parent.name.clone(),
        user_display_name: pk_options.user.display_name.clone(),
        public_key_algorithms,
        exclude_credential_ids,
        authenticator_attachment,
        resident_key,
        user_verification,
        timeout: pk_options.timeout,
    };
    PendingCeremony::start(
        vm,
        caller,
        promise,
        signal,
        wants_credential_properties,
        |client, document_id, scope, ceremony| {
            client.request_make_credential(document_id, request, scope, move |response| {
                make_credential_completed(&ceremony, response);
            });
        },
    );
    Ok(())
}

/// PublicKeyCredential's [[DiscoverFromExternalSource]](origin, options, sameOriginWithAncestors) internal method,
/// https://w3c.github.io/webauthn/#sctn-discover-from-external-source
///
/// The promise settles with the result of the ceremony, unless the steps here throw first.
pub(crate) fn discover_from_external_source(
    vm: &Vm,
    caller: &Caller<'_>,
    promise: StoredPromise,
    pk_options: &PublicKeyCredentialRequestOptions<'_>,
    mediation: CredentialMediationRequirement,
    signal: Option<Ref<AbortSignal>>,
) -> WebIdlResult<()> {
    // 1. Assert: options.publicKey is present.
    // 2. Let pkOptions be the value of options.publicKey.

    // 3. If options.mediation is present with the value conditional:
    //    1. Let credentialIdFilter be the value of pkOptions.allowCredentials.
    //    2. Set pkOptions.allowCredentials to empty.
    //       NOTE: This prevents non-discoverable credentials from being used during conditional requests.
    //    3. Set a timer lifetimeTimer to a value of infinity.
    // NB: The browser process gets the list for a conditional request too, and uses it there as credentialIdFilter:
    //     It offers the user only discoverable credentials, and of those only the ones that the list names.
    let is_conditional = matches!(mediation, CredentialMediationRequirement::Conditional);
    // 4. Else:
    //    1. Let credentialIdFilter be an empty list.
    //    2. If pkOptions.timeout is present, check if its value lies within a reasonable range as defined by the
    //       client and if not, correct it to the closest value lying within that range. Set a timer lifetimeTimer to
    //       this adjusted value. If pkOptions.timeout is not present, then set lifetimeTimer to a client-specific
    //       default.
    // NB: The browser process corrects the value and runs the timer, so that a page cannot keep a ceremony open.

    // NB: All BufferSource objects used in this algorithm MUST be snapshotted when the algorithm begins.
    let challenge = copy_of(&pk_options.challenge);
    let allow_credentials = pk_options.allow_credentials.values();
    let allow_credential_ids = credential_ids_of(&allow_credentials);
    // NB: A list that names only credentials of types that this client does not know is not an empty list: No
    //     credential can satisfy it, and it must not become a request for any discoverable credential.
    if !allow_credentials.is_empty() && allow_credential_ids.is_empty() {
        return Err(Exception::dom(
            "NotAllowedError",
            "The allowCredentials list names no credential of a supported type",
        ));
    }

    // 5. Let callerOrigin be origin. If callerOrigin is an opaque origin, throw a "NotAllowedError" DOMException.
    // 6. Let effectiveDomain be the callerOrigin's effective domain. If effective domain is not a valid domain, then
    //    throw a "SecurityError" DOMException.
    // 7. If pkOptions.rpId [...]
    let rp_id = determine_rp_id(caller.origin, pk_options.rp_id.as_ref())?;

    // 8. Let clientExtensions be a new map and let authenticatorExtensions be a new map.
    // 9. If pkOptions.extensions is present, then for each extensionId → clientExtensionInput of
    //    pkOptions.extensions:
    //    1. If extensionId is not supported by this client platform or is not an authentication extension, then
    //       continue.
    // FIXME: Support the appid extension, https://w3c.github.io/webauthn/#sctn-appid-extension
    // INTEROP: The credProps extension is a registration extension. An authentication that names it is an error of
    //          the Relying Party, which the browsers report and do not ignore.
    if pk_options
        .extensions
        .as_ref()
        .is_some_and(|extensions| extensions.cred_props == Some(true))
    {
        return Err(Exception::dom(
            "NotSupportedError",
            "The credProps extension is only valid when creating a credential",
        ));
    }

    // 10. Let collectedClientData be a new CollectedClientData instance [...]
    // 11. Let clientDataJSON be the JSON-compatible serialization of client data constructed from
    //     collectedClientData.
    // 12. Let clientDataHash be the hash of the serialized client data represented by clientDataJSON.
    // NB: The browser process builds these, with the origin and the top-level origin that it knows the document by.

    // 13. If options.signal is present and aborted, throw the options.signal's abort reason.
    if let Some(signal) = &signal
        && signal.aborted()
    {
        promise.reject(vm, signal.reason());
        return Ok(());
    }

    // NB: The browser process runs the rest of the algorithm with its authenticators.
    let request = GetAssertionRequest {
        challenge,
        rp_id: rp_id.into(),
        allow_credential_ids,
        user_verification: user_verification_requirement(&pk_options.user_verification),
        timeout: pk_options.timeout,
        is_conditional,
    };
    PendingCeremony::start(
        vm,
        caller,
        promise,
        signal,
        false,
        |client, document_id, scope, ceremony| {
            client.request_get_assertion(document_id, request, scope, move |response| {
                get_assertion_completed(&ceremony, response);
            });
        },
    );
    if is_conditional {
        let document = caller.window.associated_document();
        conditional_web_authentication_request_started(on_main_thread(vm), document.cell());
    }
    Ok(())
}
