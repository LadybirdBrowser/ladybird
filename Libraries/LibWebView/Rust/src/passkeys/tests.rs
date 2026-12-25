/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The ceremonies with a browser that records what it is asked, and that answers when a test says so.

use super::host::{CredentialPresence, FfiAddDevice, FfiAnswer, FfiCredential, FfiDocument};
use super::prompts::{PasskeyMessage, PhonePromptState, PinPromptReason};
use super::*;
use crate::authenticator::{AuthenticatorConfiguration, Credential, is_credential_private_key};
use crate::ffi_bytes::{FfiBytes, OnBytes};
use crate::security_key::ctap::{ResidentKeyRequirement, UserVerificationRequirement};
use std::collections::HashSet;

const PAGE: PageId = PageId(std::ptr::null());
const DOCUMENT: DocumentId = DocumentId {
    namespace_id: 2,
    local_id: 1,
};
const REQUEST: RequestId = RequestId(1);
const RP_ID: &str = "example.com";

struct Browser {
    means: HashSet<Means>,
    /// The documents that the page shows, and whether the user sees them.
    documents: Vec<(DocumentId, bool)>,
    rp_id_error: Option<AuthenticatorError>,
    view_id: u64,
    /// What the browser was asked to do, in order.
    log: Vec<String>,
    wait: Option<WaitId>,
    /// The credentials of the platform, with their private keys in the form that it keeps, or nothing while it cannot
    /// read them.
    stored: Option<Vec<Credential>>,
    refuses_to_store: bool,
    refuses_to_remove: bool,
    presence: CredentialPresence,
    /// Whom the prompt tells that the user chose nothing, from inside its dismissal.
    told_on_dismissal: Option<*const Passkeys>,
}

impl Default for Browser {
    fn default() -> Self {
        Self {
            means: HashSet::from([
                Means::PlatformBackend,
                Means::PlatformCanVerifyUser,
                Means::PlatformCanHaveCredentials,
                Means::PlatformCanKeepCredentials,
            ]),
            documents: vec![(DOCUMENT, true)],
            rp_id_error: None,
            view_id: 1,
            log: Vec::new(),
            wait: None,
            stored: Some(Vec::new()),
            refuses_to_store: false,
            refuses_to_remove: false,
            presence: CredentialPresence::Present,
            told_on_dismissal: None,
        }
    }
}

thread_local! {
    static BROWSER: RefCell<Browser> = RefCell::default();
}

fn browser<T>(change: impl FnOnce(&mut Browser) -> T) -> T {
    BROWSER.with_borrow_mut(change)
}

fn log(entry: impl Into<String>) {
    browser(|browser| browser.log.push(entry.into()));
}

fn log_wait(wait: WaitId, entry: impl Into<String>) {
    log(entry);
    browser(|browser| browser.wait = Some(wait));
}

fn take_log() -> Vec<String> {
    browser(|browser| std::mem::take(&mut browser.log))
}

fn text(bytes: FfiBytes) -> String {
    // SAFETY: The bytes live for the call of the host.
    unsafe { bytes.to_string_lossy() }
}

/// The form that the platform keeps a private key in, and back.
fn mask(private_key: &[u8]) -> Vec<u8> {
    private_key.iter().map(|byte| byte ^ 0xff).collect()
}

unsafe extern "C" fn has(means: Means) -> bool {
    browser(|browser| browser.means.contains(&means))
}

unsafe extern "C" fn look_at_document(
    _: RequestId,
    id: DocumentId,
    _: bool,
    _: FfiBytes,
    context: *mut c_void,
    on_document: unsafe extern "C" fn(context: *mut c_void, document: &FfiDocument),
) {
    let (document, rp_id_error, view_id, can_use_keys, can_use_phones) = browser(|browser| {
        (
            browser.documents.iter().find(|document| document.0 == id).copied(),
            browser.rp_id_error,
            browser.view_id,
            browser.means.contains(&Means::SecurityKeys),
            browser.means.contains(&Means::Phones),
        )
    });
    let Some((_, is_visible)) = document else {
        return;
    };
    let document = FfiDocument {
        may_wait: true,
        may_ask: is_visible,
        view_id,
        is_rp_id_refused: rp_id_error.is_some(),
        rp_id_error: rp_id_error.unwrap_or(AuthenticatorError::NotAllowed),
        same_origin_with_ancestors: true,
        origin: FfiBytes::from_slice(b"https://example.com"),
        has_top_level_origin: false,
        top_level_origin: FfiBytes::from_slice(&[]),
        can_show_security_key_prompt: can_use_keys || can_use_phones,
        can_show_phone_prompt: can_use_phones,
    };
    // SAFETY: This is what the caller asked for.
    unsafe { on_document(context, &document) };
}

unsafe extern "C" fn end_request(request: RequestId, answer: Option<&FfiAnswer>) {
    log(match answer {
        None => format!("end {}", request.0),
        Some(answer) if answer.is_success => {
            // SAFETY: The transports live for the call.
            let transports = unsafe { ak::slice_from_raw_parts(answer.transports, answer.transport_count) };
            let transports: Vec<String> = transports.iter().map(|name| text(*name)).collect();
            format!("answer {} {:?} {}", request.0, answer.attachment, transports.join(","))
        }
        Some(answer) => format!("refuse {} {:?}", request.0, answer.error),
    });
}

unsafe extern "C" fn choose(
    _: RequestId,
    wait: WaitId,
    kind: PasskeyChoiceKind,
    _: FfiBytes,
    options: *const Utf16String,
    option_count: usize,
) {
    // SAFETY: The options live for the call.
    let options = unsafe { ak::slice_from_raw_parts(options, option_count) };
    let options: Vec<String> = options
        .iter()
        .map(|option| String::from_utf16_lossy(&option.to_utf16()))
        .collect();
    log_wait(wait, format!("choose {kind:?} [{}]", options.join(", ")));
}

unsafe extern "C" fn show_security_key_prompt(
    _: RequestId,
    wait: WaitId,
    kind: SecurityKeyPromptKind,
    _: FfiBytes,
    qr_code: FfiBytes,
) {
    // SAFETY: The bytes live for the call.
    let has_qr_code = !unsafe { qr_code.as_slice() }.is_empty();
    log_wait(wait, format!("prompt {kind:?} qr={has_qr_code}"));
}

unsafe extern "C" fn show_phone_prompt_state(_: RequestId, state: PhonePromptState) {
    log(format!("phone {state:?}"));
}

unsafe extern "C" fn request_pin(_: RequestId, wait: WaitId, reason: PinPromptReason, _: FfiBytes) {
    log_wait(wait, format!("pin {reason:?}"));
}

unsafe extern "C" fn show_message(_: RequestId, message: PasskeyMessage, _: FfiBytes) {
    log(format!("message {message:?}"));
}

unsafe extern "C" fn dismiss_prompt(_: RequestId) {
    log("dismiss");
    let (passkeys, wait) = browser(|browser| (browser.told_on_dismissal, browser.wait));
    if let (Some(passkeys), Some(wait)) = (passkeys, wait) {
        // SAFETY: The test keeps the object for as long as it uses the browser with it.
        unsafe { &*passkeys }.did_happen(wait, Event::Chose(None));
    }
}

unsafe extern "C" fn verify_user(_: RequestId, wait: WaitId, action: FfiBytes, _: bool, _: FfiBytes) -> u64 {
    log_wait(wait, format!("verify: {}", text(action)));
    7
}

unsafe extern "C" fn cancel_user_verification(id: u64) {
    log(format!("cancel verification {id}"));
}

unsafe extern "C" fn open_storage(wait: WaitId, opener: StorageOpener) -> u64 {
    log_wait(wait, format!("open {opener:?}"));
    8
}

unsafe extern "C" fn cancel_open_storage(id: u64) {
    log(format!("cancel open {id}"));
}

unsafe extern "C" fn load_credentials(
    context: *mut c_void,
    on_credential: unsafe extern "C" fn(context: *mut c_void, credential: &FfiCredential),
) -> bool {
    let Some(credentials) = browser(|browser| browser.stored.clone()) else {
        return false;
    };
    for credential in &credentials {
        // SAFETY: This is what the caller asked for.
        unsafe { on_credential(context, &FfiCredential::of(credential)) };
    }
    true
}

unsafe extern "C" fn store_credential(credential: &FfiCredential) -> bool {
    // SAFETY: The bytes live for the call.
    let credential = unsafe { credential.to_credential() };
    assert!(!is_credential_private_key(&credential.private_key));
    browser(|browser| {
        if browser.refuses_to_store {
            return false;
        }
        browser.stored.get_or_insert_default().push(credential);
        true
    })
}

unsafe extern "C" fn update_credential(credential: &FfiCredential) {
    // SAFETY: The bytes live for the call.
    let credential = unsafe { credential.to_credential() };
    assert!(!is_credential_private_key(&credential.private_key));
    assert!(credential.last_used_time.is_some());
    log("update");
}

unsafe extern "C" fn remove_credential(id: FfiBytes) -> bool {
    // SAFETY: The bytes live for the call.
    let id = unsafe { id.as_slice() };
    browser(|browser| {
        if browser.refuses_to_remove {
            return false;
        }
        browser
            .stored
            .get_or_insert_default()
            .retain(|credential| credential.id != id);
        true
    })
}

unsafe extern "C" fn presence_of_credential(_: FfiBytes) -> CredentialPresence {
    browser(|browser| browser.presence)
}

unsafe extern "C" fn unprotect_private_key(
    credential: &FfiCredential,
    context: *mut c_void,
    on_private_key: OnBytes,
) -> bool {
    // SAFETY: The bytes live for the call, and the caller asked for these.
    unsafe {
        let private_key = mask(credential.private_key.as_slice());
        assert!(is_credential_private_key(&private_key));
        on_private_key(context, FfiBytes::from_slice(&private_key));
    }
    true
}

unsafe extern "C" fn protect_private_key(credential: &FfiCredential, context: *mut c_void, on_private_key: OnBytes) {
    // SAFETY: The bytes live for the call, and the caller asked for these.
    unsafe { on_private_key(context, FfiBytes::from_slice(&mask(credential.private_key.as_slice()))) };
}

unsafe extern "C" fn passkeys_did_change() {
    log("changed");
}

unsafe extern "C" fn defer(wait: WaitId) {
    log_wait(wait, "defer");
}

/// NB: No session runs here. The job ends without a result, and the tests give one by themselves.
unsafe extern "C" fn run_on_thread(
    job: *mut c_void,
    _: unsafe extern "C" fn(job: *mut c_void),
    on_done: unsafe extern "C" fn(job: *mut c_void),
) {
    // SAFETY: The job goes back to whoever made it.
    unsafe { on_done(job) };
}

unsafe extern "C" fn open_new_devices(_: *const u64, _: usize, _: *mut c_void, _: FfiAddDevice) {}

unsafe extern "C" fn write_report(_: *mut c_void, _: *const u8) -> bool {
    false
}

unsafe extern "C" fn read_report(_: *mut c_void, _: u32, _: *mut u8) -> i32 {
    -1
}

unsafe extern "C" fn close_device(_: *mut c_void) {}

unsafe extern "C" fn listen_for_phone(_: WaitId) -> bool {
    true
}

unsafe extern "C" fn open_tunnel(_: WaitId, _: FfiBytes, _: FfiBytes) -> bool {
    false
}

unsafe extern "C" fn send_to_phone(_: WaitId, _: FfiBytes) {}

unsafe extern "C" fn close_phone(_: WaitId) {
    log("close phone");
}

fn passkeys_with(change: impl FnOnce(&mut Browser)) -> Passkeys {
    browser(|browser| {
        *browser = Browser::default();
        change(browser);
    });
    Passkeys::new(Host {
        has,
        look_at_document,
        end_request,
        choose,
        show_security_key_prompt,
        show_phone_prompt_state,
        request_pin,
        show_message,
        dismiss_prompt,
        verify_user,
        cancel_user_verification,
        open_storage,
        cancel_open_storage,
        load_credentials,
        store_credential,
        update_credential,
        remove_credential,
        presence_of_credential,
        unprotect_private_key,
        protect_private_key,
        passkeys_did_change,
        defer,
        run_on_thread,
        open_new_devices,
        write_report,
        read_report,
        close_device,
        listen_for_phone,
        open_tunnel,
        send_to_phone,
        close_phone,
    })
}

/// A passkey of the platform for the user with this ID, who has the ID as their name.
fn passkey(id: u8) -> Credential {
    let mut authenticator = authenticator();
    let made = ceremony::make_credential(&mut [&mut authenticator], &creation(id)).unwrap();
    let mut credential = authenticator.look_up_credential(&made.credential.id).unwrap().clone();
    credential.id = vec![id];
    credential.private_key = Secret::new(mask(&credential.private_key));
    credential
}

fn authenticator() -> Authenticator {
    Authenticator {
        configuration: AuthenticatorConfiguration {
            has_resident_key: true,
            has_user_verification: true,
            has_signature_counter: false,
            is_user_consenting: true,
            is_user_verified: true,
            default_backup_eligibility: false,
            default_backup_state: false,
        },
        transport: "internal",
        credentials: Vec::new(),
    }
}

fn creation(user: u8) -> MakeCredentialRequest {
    MakeCredentialRequest {
        challenge: vec![1; 16],
        rp_id: RP_ID.to_owned(),
        rp_name: Utf16String::from_utf8("Example"),
        user_id: vec![user],
        user_name: Utf16String::from_utf8(&format!("user {user}")),
        user_display_name: Utf16String::default(),
        public_key_algorithms: vec![COSE_ALGORITHM_ES256],
        exclude_credential_ids: Vec::new(),
        authenticator_attachment: None,
        resident_key: ResidentKeyRequirement::Required,
        user_verification: UserVerificationRequirement::Preferred,
    }
}

fn assertion() -> GetAssertionRequest {
    GetAssertionRequest {
        challenge: vec![1; 16],
        rp_id: RP_ID.to_owned(),
        allow_credential_ids: Vec::new(),
        user_verification: UserVerificationRequirement::Preferred,
        is_conditional: false,
    }
}

fn conditional() -> Operation {
    Operation::Get(GetAssertionRequest {
        is_conditional: true,
        ..assertion()
    })
}

impl Passkeys {
    fn start(&self, id: RequestId, operation: Operation) -> u32 {
        self.start_request(id, PAGE, DOCUMENT, operation, None)
    }

    /// Answers what the browser was asked last, and gives what it is asked then.
    fn answer(&self, event: Event) -> Vec<String> {
        let wait = browser(|browser| browser.wait.take()).expect("the ceremony waits");
        self.did_happen(wait, event);
        take_log()
    }

    fn answer_from_key(&self, result: Result<Credentials, SecurityKeyError>, device: Option<u64>) -> Vec<String> {
        let wait = browser(|browser| browser.wait.take()).expect("the ceremony waits");
        self.security_key_answered(wait, result, device);
        take_log()
    }
}

fn assertion_of(user_name: &str) -> Assertion {
    Assertion {
        credential_id: vec![1],
        authenticator_data: vec![2],
        signature: vec![3],
        user_handle: None,
        user_name: user_name.to_owned(),
        user_display_name: String::new(),
    }
}

fn with_keys(browser: &mut Browser) {
    browser.means = HashSet::from([Means::SecurityKeys]);
}

#[test]
fn the_platform_makes_a_credential_after_it_verified_the_user() {
    let passkeys = passkeys_with(|_| {});
    assert_eq!(passkeys.start(REQUEST, Operation::Create(creation(1))), 5 * 60 * 1000);
    assert_eq!(take_log(), ["open Page"]);
    assert_eq!(
        passkeys.answer(Event::OpenedStorage),
        ["verify: create a passkey for example.com"]
    );
    assert_eq!(
        passkeys.answer(Event::VerifiedUser(true)),
        ["changed", "dismiss", "answer 1 Platform internal"]
    );
    assert_eq!(browser(|browser| browser.stored.as_ref().unwrap().len()), 1);
}

#[test]
fn a_user_who_is_not_verified_gets_no_credential() {
    let passkeys = passkeys_with(|_| {});
    passkeys.start(REQUEST, Operation::Create(creation(1)));
    passkeys.answer(Event::OpenedStorage);
    assert_eq!(
        passkeys.answer(Event::VerifiedUser(false)),
        ["dismiss", "refuse 1 NotAllowed"]
    );
    assert!(browser(|browser| browser.stored.as_ref().unwrap().is_empty()));
}

#[test]
fn a_new_credential_takes_the_place_of_the_one_for_the_same_account() {
    let passkeys = passkeys_with(|browser| browser.stored = Some(vec![passkey(1), passkey(2)]));
    passkeys.start(REQUEST, Operation::Create(creation(1)));
    passkeys.answer(Event::OpenedStorage);
    passkeys.answer(Event::VerifiedUser(true));
    let users: Vec<_> = browser(|browser| browser.stored.clone())
        .unwrap()
        .into_iter()
        .map(|credential| (credential.id == [1], credential.user_handle.unwrap()))
        .collect();
    assert_eq!(users, [(false, vec![2]), (false, vec![1])]);
}

#[test]
fn the_credentials_stay_when_the_platform_does_not_take_the_change() {
    for (refuses_to_store, refuses_to_remove) in [(true, false), (false, true)] {
        let passkeys = passkeys_with(|browser| {
            browser.stored = Some(vec![passkey(1)]);
            browser.refuses_to_store = refuses_to_store;
            browser.refuses_to_remove = refuses_to_remove;
        });
        passkeys.start(REQUEST, Operation::Create(creation(1)));
        passkeys.answer(Event::OpenedStorage);
        assert_eq!(
            passkeys.answer(Event::VerifiedUser(true)),
            ["changed", "dismiss", "refuse 1 NotAllowed"]
        );
        let listed = passkeys.passkeys_for_settings();
        let listed = listed["passkeys"].as_array().unwrap();
        // NB: A new credential that the platform kept stays for the user to remove.
        assert_eq!(listed.len(), if refuses_to_remove { 2 } else { 1 });
        assert!(listed.iter().any(|passkey| passkey["id"] == "AQ"));
    }
}

#[test]
fn the_user_chooses_among_the_accounts_the_newest_first() {
    let passkeys = passkeys_with(|browser| browser.stored = Some(vec![passkey(1), passkey(2)]));
    passkeys.start(REQUEST, Operation::Get(assertion()));
    assert_eq!(take_log(), ["open Page"]);
    assert_eq!(
        passkeys.answer(Event::OpenedStorage),
        ["changed", "choose Account [user 2, user 1]"]
    );
    assert_eq!(passkeys.answer(Event::Chose(Some(1))), ["defer"]);
    assert_eq!(passkeys.answer(Event::Deferred), ["dismiss", "open User"]);
    assert_eq!(
        passkeys.answer(Event::OpenedStorage),
        ["verify: sign in to example.com with a passkey"]
    );
    assert_eq!(
        passkeys.answer(Event::VerifiedUser(true)),
        ["update", "changed", "dismiss", "answer 1 Platform "]
    );
    // NB: The private keys are again as the platform keeps them.
    for credential in &passkeys.state().platform.credential_options(&assertion()) {
        assert!(!is_credential_private_key(&credential.private_key));
        assert_eq!(credential.last_used_time.is_some(), credential.id == [1]);
    }
}

#[test]
fn nothing_signs_with_a_passkey_that_the_platform_may_not_have() {
    for (presence, remaining) in [(CredentialPresence::Gone, 0), (CredentialPresence::Unknown, 1)] {
        let passkeys = passkeys_with(|browser| {
            browser.stored = Some(vec![passkey(1)]);
            browser.presence = presence;
        });
        passkeys.start(REQUEST, Operation::Get(assertion()));
        passkeys.answer(Event::OpenedStorage);
        let log = passkeys.answer(Event::VerifiedUser(true));
        assert_eq!(log.last().unwrap(), "refuse 1 NotAllowed");
        assert_eq!(passkeys.state().platform.passkeys().unwrap().len(), remaining);
    }
}

#[test]
fn the_user_is_asked_about_passkeys_that_the_platform_did_not_give() {
    let passkeys = passkeys_with(|browser| {
        browser.stored = None;
        browser.means.insert(Means::SecurityKeys);
    });
    passkeys.start(REQUEST, Operation::Get(assertion()));
    take_log();
    assert_eq!(
        passkeys.answer(Event::OpenedStorage),
        ["choose PasskeysNotRead [Try again, Use a security key]"]
    );
    assert_eq!(passkeys.answer(Event::Chose(Some(0))), ["defer"]);
    assert_eq!(passkeys.answer(Event::Deferred), ["open User"]);
    passkeys.answer(Event::OpenedStorage);
    assert_eq!(passkeys.answer(Event::Chose(Some(1))), ["defer"]);
    assert_eq!(passkeys.answer(Event::Deferred), ["prompt SignIn qr=false"]);
    assert_eq!(
        passkeys.answer(Event::CancelledPrompt),
        ["dismiss", "refuse 1 NotAllowed"]
    );
}

#[test]
fn a_request_that_the_client_must_refuse_asks_nobody() {
    let passkeys = passkeys_with(|browser| browser.rp_id_error = Some(AuthenticatorError::Security));
    passkeys.start(REQUEST, Operation::Create(creation(1)));
    passkeys.start(RequestId(2), Operation::Get(assertion()));
    assert_eq!(take_log(), ["refuse 1 Security", "refuse 2 Security"]);

    for user_id in [Vec::new(), vec![0; 65]] {
        let passkeys = passkeys_with(|_| {});
        passkeys.start(
            REQUEST,
            Operation::Create(MakeCredentialRequest { user_id, ..creation(1) }),
        );
        assert_eq!(take_log(), ["refuse 1 NotAllowed"]);
    }

    let passkeys = passkeys_with(|browser| browser.documents = vec![(DOCUMENT, false)]);
    passkeys.start(REQUEST, Operation::Create(creation(1)));
    passkeys.start(RequestId(2), Operation::Get(assertion()));
    assert_eq!(take_log(), ["end 1", "refuse 2 NotAllowed"]);
}

#[test]
fn a_view_has_one_ceremony_at_a_time() {
    let passkeys = passkeys_with(|_| {});
    passkeys.start(REQUEST, Operation::Create(creation(1)));
    take_log();
    // NB: The prompt of the first ceremony stays.
    passkeys.start(RequestId(2), Operation::Create(creation(2)));
    assert_eq!(take_log(), ["refuse 2 NotAllowed"]);
    browser(|browser| browser.view_id = 2);
    passkeys.start(RequestId(3), Operation::Create(creation(3)));
    assert_eq!(take_log(), ["open Page"]);
}

#[test]
fn a_request_that_is_taken_back_stops_what_it_waits_for() {
    let passkeys = passkeys_with(|_| {});
    passkeys.start(REQUEST, Operation::Create(creation(1)));
    let storage_wait = browser(|browser| browser.wait).unwrap();
    take_log();
    passkeys.cancel_request(REQUEST);
    assert_eq!(take_log(), ["dismiss", "cancel open 8", "end 1"]);
    passkeys.did_happen(storage_wait, Event::OpenedStorage);
    passkeys.cancel_request(REQUEST);
    assert!(take_log().is_empty());

    passkeys.start(REQUEST, Operation::Create(creation(1)));
    passkeys.answer(Event::OpenedStorage);
    passkeys.cancel_request(REQUEST);
    assert_eq!(take_log(), ["dismiss", "cancel verification 7", "end 1"]);
    assert_eq!(passkeys.answer(Event::VerifiedUser(true)), Vec::<String>::new());
}

#[test]
fn a_timeout_is_corrected_to_the_range_of_the_client() {
    let passkeys = passkeys_with(|_| {});
    for (id, timeout, expected) in [
        (1, None, 300_000),
        (2, Some(1), 300_000),
        (3, Some(400_000), 400_000),
        (4, Some(u32::MAX), 600_000),
    ] {
        let operation = Operation::Get(assertion());
        assert_eq!(
            passkeys.start_request(RequestId(id), PAGE, DOCUMENT, operation, timeout),
            expected
        );
    }
}

#[test]
fn a_conditional_request_waits_for_the_form_control() {
    let passkeys = passkeys_with(|browser| browser.stored = Some(vec![passkey(1)]));
    assert_eq!(passkeys.start(REQUEST, conditional()), 0);
    assert!(take_log().is_empty());

    passkeys.did_focus_field(PAGE, DOCUMENT);
    assert_eq!(take_log(), ["changed", "choose AccountForFormControl [user 1]"]);
    passkeys.did_focus_field(PAGE, DOCUMENT);
    assert!(take_log().is_empty());

    // NB: The request stays when the user chooses nothing, and offers its credentials at the next focus.
    assert_eq!(passkeys.answer(Event::Chose(None)), ["dismiss"]);
    passkeys.did_focus_field(PAGE, DOCUMENT);
    assert_eq!(take_log(), ["choose AccountForFormControl [user 1]"]);

    // NB: A new request of the document takes the place of the one that asks the user, and asks at once.
    passkeys.start(RequestId(2), conditional());
    assert_eq!(
        take_log(),
        ["dismiss", "end 1", "choose AccountForFormControl [user 1]"]
    );
}

#[test]
fn a_conditional_request_goes_with_its_document() {
    let other = DocumentId {
        local_id: 2,
        ..DOCUMENT
    };
    let passkeys = passkeys_with(|browser| browser.documents.push((other, true)));
    passkeys.start(REQUEST, conditional());
    passkeys.start_request(RequestId(2), PAGE, other, conditional(), None);
    assert!(take_log().is_empty());

    browser(|browser| browser.documents = vec![(DOCUMENT, true)]);
    passkeys.start(RequestId(3), conditional());
    assert_eq!(take_log(), ["end 1", "end 2"]);
    passkeys.start_request(RequestId(4), PAGE, other, conditional(), None);
    assert_eq!(take_log(), ["end 4"]);
}

#[test]
fn a_security_key_gets_the_pin_that_it_asks_for() {
    let passkeys = passkeys_with(with_keys);
    passkeys.start(REQUEST, Operation::Create(creation(1)));
    assert_eq!(take_log(), ["prompt CreatePasskey qr=false"]);
    assert_eq!(
        passkeys.answer_from_key(Err(SecurityKeyError::PinRequired), Some(5)),
        ["dismiss", "pin SecurityKeyRequired"]
    );
    // NB: A key takes no PIN of less than four code points or more than 63 bytes, and gets none.
    for pin in ["äöü".to_owned(), "1".repeat(64)] {
        assert_eq!(
            passkeys.answer(Event::GavePin(Secret::new(pin.into_bytes()))),
            ["pin SecurityKeyWrong"]
        );
    }
    assert_eq!(
        passkeys.answer(Event::GavePin(Secret::new(b"1234".to_vec()))),
        ["prompt CreatePasskey qr=false"]
    );
    let attestation = Attestation {
        credential_id: vec![1],
        authenticator_data: vec![2],
        attestation_object: vec![3],
        public_key: None,
        public_key_algorithm: COSE_ALGORITHM_ES256,
        is_resident_key: true,
    };
    assert_eq!(
        passkeys.answer_from_key(Ok(Credentials::New(attestation)), None),
        ["dismiss", "dismiss", "answer 1 CrossPlatform usb"]
    );
}

#[test]
fn a_user_who_gives_no_pin_ends_the_ceremony() {
    let passkeys = passkeys_with(with_keys);
    passkeys.start(REQUEST, Operation::Get(assertion()));
    passkeys.answer_from_key(Err(SecurityKeyError::PinRequired), Some(5));
    assert_eq!(
        passkeys.answer(Event::GavePin(Secret::default())),
        ["dismiss", "refuse 1 NotAllowed"]
    );
}

#[test]
fn the_user_selects_one_of_the_assertions_of_a_key() {
    let passkeys = passkeys_with(with_keys);
    for (choice, expected) in [(Some(1), "answer 1 CrossPlatform "), (Some(2), "refuse 1 NotAllowed")] {
        passkeys.start(REQUEST, Operation::Get(assertion()));
        take_log();
        let assertions = vec![assertion_of("one"), assertion_of("")];
        assert_eq!(
            passkeys.answer_from_key(Ok(Credentials::Assertions(assertions)), None),
            ["dismiss", "choose Account [one, Passkey without a name]"]
        );
        assert_eq!(passkeys.answer(Event::Chose(choice)), ["dismiss", expected]);
    }
}

#[test]
fn only_the_ceremony_that_began_last_waits_for_a_key() {
    let passkeys = passkeys_with(with_keys);
    passkeys.start(REQUEST, Operation::Get(assertion()));
    let first_wait = browser(|browser| browser.wait).unwrap();
    browser(|browser| browser.view_id = 2);
    take_log();
    passkeys.start(RequestId(2), Operation::Get(assertion()));
    assert_eq!(take_log(), ["dismiss", "refuse 1 NotAllowed", "prompt SignIn qr=false"]);
    passkeys.security_key_answered(first_wait, Ok(Credentials::Assertions(vec![assertion_of("one")])), None);
    assert!(take_log().is_empty());
}

#[test]
fn a_phone_is_let_go_with_the_ceremony() {
    let passkeys = passkeys_with(|browser| browser.means = HashSet::from([Means::Phones]));
    passkeys.start(REQUEST, Operation::Get(assertion()));
    assert_eq!(take_log(), ["prompt SignIn qr=true"]);
    let wait = browser(|browser| browser.wait).unwrap();
    passkeys.did_happen(
        wait,
        Event::Phone(PhoneEvent::BluetoothChanged(PhonePromptState::BluetoothIsOff)),
    );
    assert_eq!(take_log(), ["phone BluetoothIsOff"]);
    // NB: The advert of another device, and what no tunnel can say yet.
    passkeys.did_happen(wait, Event::Phone(PhoneEvent::Advert(&[0; 20])));
    passkeys.did_happen(wait, Event::Phone(PhoneEvent::TunnelFailed));
    assert!(take_log().is_empty());
    passkeys.cancel_request(REQUEST);
    assert_eq!(take_log(), ["dismiss", "close phone", "end 1"]);
}

#[test]
fn a_virtual_authenticator_answers_at_once() {
    let passkeys = passkeys_with(|_| {});
    let run = |command, parameters: Value| passkeys.run_automation_command(1, command, &parameters.to_string());
    let id = run(
        "addVirtualAuthenticator",
        json!({ "protocol": "ctap2", "transport": "usb", "hasResidentKey": true }),
    )
    .unwrap();
    passkeys.start(REQUEST, Operation::Create(creation(1)));
    passkeys.start(RequestId(2), conditional());
    assert_eq!(take_log(), ["answer 1 CrossPlatform usb", "answer 2 CrossPlatform "]);

    // NB: A credential comes back in the form that it can be added in.
    let authenticator = json!({ "authenticatorId": id });
    let mut credential = run("getCredentials", authenticator.clone()).unwrap()[0].clone();
    assert_eq!(credential["rpId"], RP_ID);
    assert_eq!(credential["userName"], "user 1");
    assert_eq!(credential["signCount"], 1);
    credential["authenticatorId"] = id.clone();
    assert_eq!(run("removeCredential", credential.clone()), Ok(Value::Null));
    assert_eq!(run("removeCredential", credential.clone()), Err("invalid argument"));
    assert_eq!(run("addCredential", credential.clone()), Ok(Value::Null));
    for (key, value) in [
        ("signCount", json!(-1)),
        ("signCount", json!(1.5)),
        ("signCount", json!(4_294_967_296_u64)),
        ("rpId", json!("EXAMPLE.com")),
        ("rpId", json!("")),
        ("privateKey", json!("AQID")),
        ("credentialId", json!("not base64url!")),
        ("userHandle", Value::Null),
        ("userHandle", json!("A".repeat(88))),
        ("isResidentCredential", json!("true")),
    ] {
        let mut credential = credential.clone();
        credential[key] = value;
        assert_eq!(run("addCredential", credential), Err("invalid argument"), "{key}");
    }
    // NB: JSON has no integers, so a whole number is one however it is written.
    credential["signCount"] = json!(2.0);
    assert_eq!(run("removeCredential", credential.clone()), Ok(Value::Null));
    assert_eq!(run("addCredential", credential.clone()), Ok(Value::Null));
    assert_eq!(run("getCredentials", authenticator.clone()).unwrap()[0]["signCount"], 2);
    // NB: Another view does not have the authenticator.
    assert_eq!(
        passkeys.run_automation_command(2, "getCredentials", &authenticator.to_string()),
        Err("invalid argument")
    );
    assert_eq!(run("setCredential", authenticator.clone()), Err("unknown command"));
    passkeys.remove_virtual_authenticators_of_view(1);
    assert_eq!(run("getCredentials", authenticator), Err("invalid argument"));
}

#[test]
fn a_virtual_authenticator_has_only_what_the_command_can_say() {
    let passkeys = passkeys_with(|_| {});
    let add = |parameters: Value| {
        let result = passkeys.run_automation_command(1, "addVirtualAuthenticator", &parameters.to_string());
        result.map(|_| ())
    };
    let with = |key: &str, value: Value| {
        let mut parameters = json!({ "protocol": "ctap2", "transport": "internal" });
        parameters[key] = value;
        parameters
    };
    assert_eq!(add(with("extensions", json!([]))), Ok(()));
    assert_eq!(
        add(with("extensions", json!(["largeBlob"]))),
        Err("unsupported operation")
    );
    for parameters in [
        json!({ "protocol": "ctap2" }),
        json!({ "transport": "usb" }),
        with("protocol", json!("ctap3")),
        with("transport", json!("carrier pigeon")),
        with("hasResidentKey", json!(1)),
        with("somethingElse", json!(true)),
        json!([]),
    ] {
        assert_eq!(add(parameters), Err("invalid argument"));
    }
}

#[test]
fn a_platform_authenticator_can_verify_its_user() {
    let passkeys = passkeys_with(|browser| {
        browser.means.insert(Means::PlatformVerifiesUserWithPin);
    });
    assert!(passkeys.is_user_verifying_platform_authenticator_available(1, true));
    assert!(!passkeys.is_user_verifying_platform_authenticator_available(1, false));

    // NB: The virtual authenticators of a view stand in for that of the platform.
    let parameters = json!({ "protocol": "ctap2", "transport": "internal" });
    passkeys
        .run_automation_command(1, "addVirtualAuthenticator", &parameters.to_string())
        .unwrap();
    assert!(!passkeys.is_user_verifying_platform_authenticator_available(1, true));
    assert!(passkeys.is_user_verifying_platform_authenticator_available(2, true));
}

#[test]
fn the_settings_list_and_remove_the_passkeys() {
    let passkeys = passkeys_with(|browser| browser.stored = None);
    let unread = json!({ "available": true, "failed": true, "passkeys": [] });
    assert_eq!(passkeys.passkeys_for_settings(), unread);
    assert!(!passkeys.remove_passkey("AQ"));
    assert!(take_log().is_empty());

    browser(|browser| browser.stored = Some(vec![passkey(1)]));
    let listed = passkeys.passkeys_for_settings();
    assert_eq!(listed["failed"], false);
    assert_eq!(listed["passkeys"][0]["id"], "AQ");
    assert_eq!(listed["passkeys"][0]["site"], RP_ID);
    assert_eq!(listed["passkeys"][0]["account"], "user 1");
    assert_eq!(take_log(), ["changed"]);

    browser(|browser| browser.refuses_to_remove = true);
    assert!(!passkeys.remove_passkey("AQ"));
    assert!(!passkeys.remove_passkey("not base64url!"));
    assert!(take_log().is_empty());
    browser(|browser| browser.refuses_to_remove = false);
    assert!(passkeys.remove_passkey("AQ"));
    // NB: The page shows passkeys that changed when it asks for one that is not there.
    assert!(passkeys.remove_passkey("AQ"));
    assert_eq!(take_log(), ["changed", "changed"]);
    assert_eq!(passkeys.passkeys_for_settings()["passkeys"], json!([]));
}

#[test]
fn a_prompt_that_answers_from_inside_its_dismissal_changes_nothing() {
    // NB: The page takes back a request, whose prompt is still there.
    let passkeys = passkeys_with(|browser| browser.stored = Some(vec![passkey(1), passkey(2)]));
    browser(|browser| browser.told_on_dismissal = Some(&raw const passkeys));
    passkeys.start(REQUEST, Operation::Get(assertion()));
    take_log();
    assert_eq!(
        passkeys.answer(Event::OpenedStorage),
        ["changed", "choose Account [user 2, user 1]"]
    );
    passkeys.cancel_request(REQUEST);
    assert_eq!(take_log(), ["dismiss", "end 1"]);

    // NB: The prompt for a security key goes when the key answered.
    let passkeys = passkeys_with(with_keys);
    browser(|browser| browser.told_on_dismissal = Some(&raw const passkeys));
    passkeys.start(REQUEST, Operation::Get(assertion()));
    take_log();
    let wait = browser(|browser| browser.wait).unwrap();
    passkeys.security_key_answered(wait, Ok(Credentials::Assertions(vec![assertion_of("a")])), None);
    assert_eq!(take_log(), ["dismiss", "dismiss", "answer 1 CrossPlatform "]);

    // NB: A request that waits for a form control stays when the user chose nothing, and ends once.
    let passkeys = passkeys_with(|browser| browser.stored = Some(vec![passkey(1)]));
    browser(|browser| browser.told_on_dismissal = Some(&raw const passkeys));
    passkeys.start(REQUEST, conditional());
    passkeys.did_focus_field(PAGE, DOCUMENT);
    assert_eq!(take_log(), ["changed", "choose AccountForFormControl [user 1]"]);
    let wait = browser(|browser| browser.wait).unwrap();
    passkeys.did_happen(wait, Event::Chose(None));
    assert_eq!(take_log(), ["dismiss"]);
    passkeys.did_focus_field(PAGE, DOCUMENT);
    take_log();
    passkeys.cancel_request(REQUEST);
    assert_eq!(take_log(), ["dismiss", "end 1"]);
}
