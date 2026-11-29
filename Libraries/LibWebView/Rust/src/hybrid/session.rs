/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! One ceremony with a phone: the QR code that the user scans, the advert that the phone answers with, and the
//! request to the phone through the tunnel. Nothing here does input or output. Who has the Bluetooth adapter and the
//! WebSocket says what came in, and gets the messages to send.

use super::CryptoFailure;
use super::advert::Advert;
use super::handshake::{Crypter, Initiator};
use super::qr::{QrKey, RequestKind};
use crate::cbor::{self, Value};
use crate::security_key::Secret;
use crate::security_key::ctap::{
    self, Assertion, Attestation, HasPin, KeyInfo, Request, SecurityKeyError, parse_assertion, parse_attestation,
    parse_response_payload, status,
};

/// What a message is, in the first byte of its plaintext.
mod message_type {
    /// The client ends the connection.
    pub const SHUTDOWN: u8 = 0;
    pub const CTAP: u8 = 1;
    /// What the phone wants the client to know, such as how to connect to it again without a QR code.
    pub const UPDATE: u8 = 2;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Attestation(Attestation),
    /// The assertions of all the credentials that the phone gave for the request.
    Assertions(Vec<Assertion>),
    Failed(SecurityKeyError),
}

/// What the client does after it told the session what happened.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// It waits for the next message of the tunnel.
    Wait,
    /// It sends the message through the tunnel, and waits for the next message.
    Send(Vec<u8>),
    /// The ceremony is over. The client sends the last message when there is one, and then closes the tunnel.
    Done {
        outcome: Outcome,
        last_message: Option<Vec<u8>>,
    },
}

/// The start of a ceremony, when the user has a QR code to scan and no phone answered yet.
pub struct Discovery {
    key: QrKey,
    eid_key: Secret,
    request: Request,
}

impl Discovery {
    pub fn new(request: Request) -> Result<Self, CryptoFailure> {
        let key = QrKey::generate()?;
        let eid_key = key.eid_key()?;
        Ok(Self { key, eid_key, request })
    }

    /// The text of the QR code. The time is in seconds since the Unix epoch.
    pub fn qr_url(&self, time: u64) -> Result<String, CryptoFailure> {
        let request_kind = match self.request {
            Request::MakeCredential(_) => RequestKind::MakeCredential,
            Request::GetAssertion(_) => RequestKind::GetAssertion,
        };
        self.key.url(request_kind, time)
    }

    /// What the service data of a Bluetooth advert says, when the advert is from a phone that scanned the QR code.
    pub fn read_advert(&self, service_data: &[u8]) -> Option<Advert> {
        Advert::decrypt(service_data, &self.eid_key).ok().flatten()
    }

    /// Goes on with the phone that sent the advert.
    pub fn connect(self, advert: &Advert) -> Result<Session, CryptoFailure> {
        let tunnel_url = advert.tunnel_url(&self.key.tunnel_id()?)?;
        let psk = self.key.psk(&advert.plaintext)?;
        let (initiator, handshake_message) = Initiator::start(&self.key.identity, &psk)?;
        Ok(Session {
            key: self.key,
            request: self.request,
            tunnel_url,
            state: State::Connecting {
                initiator,
                handshake_message,
            },
            assertions: Vec::new(),
        })
    }
}

/// A connection after its handshake.
struct Channel {
    crypter: Crypter,
    /// Whether the messages start with their type. Those of a phone with the first form of the protocol do not, and
    /// all are CTAP2 messages.
    has_message_types: bool,
}

impl Channel {
    fn seal(&mut self, message_type: u8, payload: &[u8]) -> Option<Vec<u8>> {
        let mut message = Vec::with_capacity(1 + payload.len());
        if self.has_message_types {
            message.push(message_type);
        }
        message.extend_from_slice(payload);
        self.crypter.encrypt(&message).ok()
    }

    /// The message that tells the phone that the client is done, when the phone knows such messages.
    fn shutdown_message(&mut self) -> Option<Vec<u8>> {
        if !self.has_message_types {
            return None;
        }
        self.seal(message_type::SHUTDOWN, &[])
    }
}

/// A message of the phone that the client can go on after.
enum Opened {
    CtapResponse(Secret),
    /// The message has nothing that the client uses.
    Nothing,
}

impl Channel {
    /// What the message has, or nothing when it is not one that the phone can send on this connection.
    fn open(&mut self, message: &[u8]) -> Option<Opened> {
        let plaintext = self.crypter.decrypt(message).ok()?;
        if !self.has_message_types {
            return Some(Opened::CtapResponse(plaintext));
        }
        let (message_type, payload) = plaintext.split_first()?;
        match *message_type {
            message_type::CTAP => Some(Opened::CtapResponse(Secret::new(payload.to_vec()))),
            // FIXME: Keep what the phone gives to connect to it again without a QR code.
            message_type::UPDATE => Some(Opened::Nothing),
            // NB: Only the client ends the connection with a message.
            _ => None,
        }
    }
}

/// What the phone answers next.
#[derive(Clone, Copy)]
enum Waiting {
    /// The request itself.
    ForResponse { is_resident_key: bool },
    /// The next assertion, which has this many more after it.
    ForNextAssertion { remaining: i64 },
}

enum State {
    /// The tunnel is not open yet.
    Connecting {
        initiator: Initiator,
        handshake_message: Vec<u8>,
    },
    Handshaking(Initiator),
    /// The phone says what it is in its first message after the handshake.
    WaitingForPostHandshakeMessage(Crypter),
    Ready {
        channel: Channel,
        waiting: Waiting,
    },
    Done,
}

pub struct Session {
    key: QrKey,
    request: Request,
    tunnel_url: String,
    state: State,
    assertions: Vec<Assertion>,
}

/// The first message of the phone after the handshake.
struct PostHandshakeMessage {
    info: KeyInfo,
    has_message_types: bool,
}

/// The CBOR map that the bytes are, with nothing after it.
fn decode_map(bytes: &[u8]) -> Option<Value> {
    let (value, size) = cbor::decode(bytes).ok()?;
    (size == bytes.len() && matches!(value, Value::Map(_))).then_some(value)
}

fn parse_post_handshake_message(plaintext: &[u8]) -> Option<PostHandshakeMessage> {
    // NB: The message is a CBOR map. A phone with the first form of the protocol puts zeros after the map, and then
    //     how many, in two bytes in little-endian or in one byte. The same phone has no message types.
    let (map, has_message_types) = if let Some(map) = decode_map(plaintext) {
        (map, true)
    } else {
        let with_two_byte_count = || {
            let (rest, count) = plaintext.split_last_chunk::<2>()?;
            let size = rest.len().checked_sub(usize::from(u16::from_le_bytes(*count)))?;
            decode_map(&rest[..size])
        };
        let with_one_byte_count = || {
            let (count, rest) = plaintext.split_last()?;
            let size = rest.len().checked_sub(usize::from(*count))?;
            decode_map(&rest[..size])
        };
        (with_two_byte_count().or_else(with_one_byte_count)?, false)
    };

    // NB: The map has the response to authenticatorGetInfo (1), and can have what the phone gives to connect to it
    //     again (2) and what it can do besides CTAP2 (3). A phone that says nothing about the last does CTAP2.
    if let Some(features) = map.get(3) {
        let does_ctap = features
            .as_array()?
            .iter()
            .any(|feature| feature.as_text() == Some("ctap"));
        if !does_ctap {
            return None;
        }
    }
    let info = decode_map(map.get(1)?.as_bytes()?)?;
    Some(PostHandshakeMessage {
        info: KeyInfo::parse(&info),
        has_message_types,
    })
}

impl Session {
    /// The URL of the WebSocket to the tunnel, which has the subprotocol `advert::TUNNEL_SUBPROTOCOL`.
    pub fn tunnel_url(&self) -> &str {
        &self.tunnel_url
    }

    /// The tunnel is open.
    pub fn tunnel_opened(&mut self) -> Step {
        match std::mem::replace(&mut self.state, State::Done) {
            State::Connecting {
                initiator,
                handshake_message,
            } => {
                self.state = State::Handshaking(initiator);
                Step::Send(handshake_message)
            }
            state => {
                self.state = state;
                Step::Wait
            }
        }
    }

    /// A message came through the tunnel.
    pub fn receive(&mut self, message: &[u8]) -> Step {
        match std::mem::replace(&mut self.state, State::Done) {
            State::Connecting { .. } => Self::fail(None, SecurityKeyError::Failed),
            State::Handshaking(initiator) => match initiator.finish(&self.key.identity, message) {
                Ok(Some((crypter, _))) => {
                    self.state = State::WaitingForPostHandshakeMessage(crypter);
                    Step::Wait
                }
                // NB: The other side is not a phone that scanned the QR code.
                _ => Self::fail(None, SecurityKeyError::Failed),
            },
            State::WaitingForPostHandshakeMessage(mut crypter) => {
                let Some(message) = crypter
                    .decrypt(message)
                    .ok()
                    .and_then(|plaintext| parse_post_handshake_message(&plaintext))
                else {
                    return Self::fail(None, SecurityKeyError::Failed);
                };
                let channel = Channel {
                    crypter,
                    has_message_types: message.has_message_types,
                };
                self.send_request(channel, &message.info)
            }
            State::Ready { mut channel, waiting } => match channel.open(message) {
                Some(Opened::CtapResponse(response)) => self.handle_response(channel, waiting, &response),
                Some(Opened::Nothing) => {
                    self.state = State::Ready { channel, waiting };
                    Step::Wait
                }
                // NB: After a message that the phone cannot have sent, the connection is of no use, also for a
                //     message that says so.
                None => Self::fail(None, SecurityKeyError::Failed),
            },
            State::Done => Step::Wait,
        }
    }

    /// Ends the ceremony for a client that no longer wants its result, and gives the message that tells the phone
    /// so, when there is one. The client sends it, and then closes the tunnel.
    pub fn cancel(&mut self) -> Option<Vec<u8>> {
        match std::mem::replace(&mut self.state, State::Done) {
            State::Ready { mut channel, .. } => channel.shutdown_message(),
            _ => None,
        }
    }

    fn done(channel: Option<Channel>, outcome: Outcome) -> Step {
        Step::Done {
            outcome,
            last_message: channel.and_then(|mut channel| channel.shutdown_message()),
        }
    }

    fn fail(channel: Option<Channel>, error: SecurityKeyError) -> Step {
        Self::done(channel, Outcome::Failed(error))
    }

    fn send(&mut self, mut channel: Channel, waiting: Waiting, command: &[u8]) -> Step {
        let Some(message) = channel.seal(message_type::CTAP, command) else {
            return Self::fail(None, SecurityKeyError::Failed);
        };
        self.state = State::Ready { channel, waiting };
        Step::Send(message)
    }

    fn send_request(&mut self, channel: Channel, info: &KeyInfo) -> Step {
        if !info.is_ctap2 {
            return Self::fail(Some(channel), SecurityKeyError::NotSupported);
        }
        let command = match self.request.command_for(info, HasPin::No) {
            // NB: A phone verifies the user by itself. The client has no PIN to ask the user for.
            Ok(command) if command.needs_pin_uv_auth_token => Err(SecurityKeyError::NotSupported),
            Err(SecurityKeyError::PinRequired) => Err(SecurityKeyError::NotSupported),
            other => other,
        };
        match command {
            Ok(command) => {
                let waiting = Waiting::ForResponse {
                    is_resident_key: command.is_resident_key,
                };
                self.send(channel, waiting, &command.encode())
            }
            Err(error) => Self::fail(Some(channel), error),
        }
    }

    fn handle_response(&mut self, channel: Channel, waiting: Waiting, response: &[u8]) -> Step {
        let Some(response) = parse_response_payload(response) else {
            return Self::fail(Some(channel), SecurityKeyError::Failed);
        };
        if response.status != status::OK {
            let error = match (response.status, waiting) {
                (status::CREDENTIAL_EXCLUDED, Waiting::ForResponse { .. }) => SecurityKeyError::CredentialExcluded,
                (status::NO_CREDENTIALS, Waiting::ForResponse { .. }) => SecurityKeyError::NoCredentials,
                // NB: This is so too when the user said no on the phone.
                _ => SecurityKeyError::Failed,
            };
            return Self::fail(Some(channel), error);
        }

        match &self.request {
            Request::MakeCredential(request) => {
                let is_resident_key = matches!(waiting, Waiting::ForResponse { is_resident_key: true });
                match parse_attestation(&response.value, request, is_resident_key) {
                    Some(attestation) => Self::done(Some(channel), Outcome::Attestation(attestation)),
                    None => Self::fail(Some(channel), SecurityKeyError::Failed),
                }
            }
            Request::GetAssertion(request) => {
                let Some(assertion) = parse_assertion(&response.value, request) else {
                    return Self::fail(Some(channel), SecurityKeyError::Failed);
                };
                // NB: Every assertion of an authenticator is for another of its credentials.
                if self
                    .assertions
                    .iter()
                    .any(|earlier| earlier.credential_id == assertion.credential_id)
                {
                    return Self::fail(Some(channel), SecurityKeyError::Failed);
                }
                self.assertions.push(assertion);

                let remaining = match waiting {
                    Waiting::ForNextAssertion { remaining } => remaining - 1,
                    Waiting::ForResponse { .. } => {
                        let number_of_credentials = response.value.get(5).and_then(Value::as_integer).unwrap_or(1);
                        number_of_credentials.clamp(1, ctap::MAXIMUM_ASSERTIONS_OF_ONE_KEY) - 1
                    }
                };
                if remaining <= 0 {
                    let assertions = std::mem::take(&mut self.assertions);
                    return Self::done(Some(channel), Outcome::Assertions(assertions));
                }
                let command = ctap::encode_command(ctap::AUTHENTICATOR_GET_NEXT_ASSERTION, None);
                self.send(channel, Waiting::ForNextAssertion { remaining }, &command)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hybrid::qr::{EID_KEY_SIZE, PSK_SIZE};
    use crate::hybrid::{Purpose, advert, derive, handshake, qr};
    use crate::security_key::ctap::{
        GetAssertionRequest, MakeCredentialRequest, ResidentKeyRequirement, UserVerificationRequirement,
    };
    use crate::security_key::fake_key::{Config, Credential, FakeKey, SharedKey};

    const RP_ID: &str = "example.com";

    fn make_credential_request() -> Request {
        Request::MakeCredential(MakeCredentialRequest {
            client_data_hash: vec![0xcd; 32],
            rp_id: RP_ID.to_owned(),
            rp_name: "Example".to_owned(),
            user_id: vec![1, 2, 3],
            user_name: "user@example.com".to_owned(),
            user_display_name: "User".to_owned(),
            public_key_algorithms: vec![-7],
            exclude_credential_ids: Vec::new(),
            resident_key: ResidentKeyRequirement::Required,
            user_verification: UserVerificationRequirement::Required,
        })
    }

    fn get_assertion_request() -> Request {
        Request::GetAssertion(GetAssertionRequest {
            client_data_hash: vec![0xcd; 32],
            rp_id: RP_ID.to_owned(),
            allow_credential_ids: Vec::new(),
            user_verification: UserVerificationRequirement::Preferred,
        })
    }

    fn credential(id: u8, user_name: &'static str) -> Credential {
        Credential {
            rp_id: RP_ID,
            id: vec![id; 4],
            user_id: vec![id],
            user_name,
        }
    }

    /// An authenticator as a phone is one: It verifies the user by itself, and has no PIN.
    fn phone_config() -> Config {
        Config {
            user_verification: Some(true),
            can_take_pin: false,
            ..Config::default()
        }
    }

    /// How a phone says what it is after the handshake.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Revision {
        /// With padding, and without message types after it.
        Zero,
        One,
        /// As for `One`, and the phone says that it does not do CTAP2.
        OneWithoutCtap,
    }

    /// The side of the phone after it scanned the QR code.
    struct Phone {
        key: SharedKey,
        crypter: Crypter,
        has_message_types: bool,
    }

    impl Phone {
        /// What the phone answers to a CTAP2 message of the client.
        fn answer(&mut self, message: &[u8]) -> Vec<u8> {
            let plaintext = self.crypter.decrypt(message).unwrap();
            let request = if self.has_message_types {
                assert_eq!(plaintext[0], message_type::CTAP);
                &plaintext[1..]
            } else {
                &plaintext[..]
            };
            let response = self.key.borrow_mut().transact(request);
            self.seal(message_type::CTAP, &response)
        }

        fn seal(&mut self, message_type: u8, payload: &[u8]) -> Vec<u8> {
            let mut message = Vec::new();
            if self.has_message_types {
                message.push(message_type);
            }
            message.extend_from_slice(payload);
            self.crypter.encrypt(&message).unwrap()
        }

        fn is_shutdown_message(&mut self, message: &[u8]) -> bool {
            self.crypter.decrypt(message).unwrap().to_vec() == [message_type::SHUTDOWN]
        }
    }

    /// A ceremony up to the handshake: The phone scanned the QR code, and the client found its advert and opened
    /// the tunnel.
    struct Handshaken {
        session: Session,
        phone: Phone,
        handshake_response: Vec<u8>,
    }

    fn handshake_with(request: Request, config: Config) -> Handshaken {
        let discovery = Discovery::new(request).unwrap();
        let scanned = qr::tests::scan(&discovery.qr_url(1_800_000_000).unwrap());

        let eid_key = derive(&scanned.secret, &[], Purpose::EidKey, EID_KEY_SIZE).unwrap();
        let plaintext = advert::tests::plaintext([0x0a, 0x0b, 0x0c], 0);
        let advert = discovery
            .read_advert(&advert::tests::encrypt(&plaintext, &eid_key))
            .unwrap();

        let mut session = discovery.connect(&advert).unwrap();
        assert!(
            session
                .tunnel_url()
                .starts_with("wss://cable.ua5v.com/cable/connect/0A0B0C/")
        );
        let Step::Send(handshake_message) = session.tunnel_opened() else {
            panic!("The client starts the handshake when the tunnel is open");
        };

        let psk = derive(&scanned.secret, &plaintext, Purpose::Psk, PSK_SIZE).unwrap();
        let (handshake_response, crypter, _) =
            handshake::tests::respond(&scanned.client_identity, &psk, &handshake_message).unwrap();
        Handshaken {
            session,
            phone: Phone {
                key: FakeKey::shared(config),
                crypter,
                has_message_types: true,
            },
            handshake_response,
        }
    }

    /// A ceremony up to the first step after the phone said what it is.
    fn connect(request: Request, config: Config, revision: Revision) -> (Session, Phone, Step) {
        let Handshaken {
            mut session,
            mut phone,
            handshake_response,
        } = handshake_with(request, config);
        assert_eq!(session.receive(&handshake_response), Step::Wait);

        let info = phone.key.borrow_mut().transact(&[ctap::AUTHENTICATOR_GET_INFO]);
        assert_eq!(info[0], status::OK);
        let mut entries = vec![(Value::Integer(1), Value::Bytes(info[1..].to_vec()))];
        if revision == Revision::OneWithoutCtap {
            entries.push((Value::Integer(3), Value::Array(vec![Value::from("dc")])));
        }
        let mut message = cbor::encode(&Value::Map(entries));
        if revision == Revision::Zero {
            let padding = 512 - 2 - message.len();
            message.resize(510, 0);
            message.extend_from_slice(&(padding as u16).to_le_bytes());
            phone.has_message_types = false;
        }
        let message = phone.crypter.encrypt(&message).unwrap();
        let step = session.receive(&message);
        (session, phone, step)
    }

    fn sent(step: Step) -> Vec<u8> {
        match step {
            Step::Send(message) => message,
            other => panic!("The client sends a message, and does not {other:?}"),
        }
    }

    fn outcome_after_shutdown(step: Step, phone: &mut Phone) -> Outcome {
        let Step::Done { outcome, last_message } = step else {
            panic!("The ceremony is over, and the client does not {step:?}");
        };
        assert!(phone.is_shutdown_message(&last_message.unwrap()));
        outcome
    }

    #[test]
    fn phone_makes_a_credential() {
        let (mut session, mut phone, step) = connect(make_credential_request(), phone_config(), Revision::One);
        let response = phone.answer(&sent(step));
        let step = session.receive(&response);
        let Outcome::Attestation(attestation) = outcome_after_shutdown(step, &mut phone) else {
            panic!("The phone made a credential");
        };
        assert_eq!(attestation.credential_id, [0xc1, 0xc2, 0xc3]);
        assert!(attestation.is_resident_key);
        assert_eq!(
            phone.key.borrow().record.commands,
            [ctap::AUTHENTICATOR_GET_INFO, ctap::AUTHENTICATOR_MAKE_CREDENTIAL]
        );
        // NB: The session is over, and nothing that comes after that goes on with it.
        assert_eq!(session.receive(&response), Step::Wait);
        assert_eq!(session.cancel(), None);
    }

    #[test]
    fn phone_gives_an_assertion() {
        let config = Config {
            credentials: vec![credential(1, "first")],
            ..phone_config()
        };
        let (mut session, mut phone, step) = connect(get_assertion_request(), config, Revision::One);
        let response = phone.answer(&sent(step));
        let step = session.receive(&response);
        let Outcome::Assertions(assertions) = outcome_after_shutdown(step, &mut phone) else {
            panic!("The phone gave an assertion");
        };
        assert_eq!(assertions.len(), 1);
        assert_eq!(assertions[0].credential_id, [1; 4]);
    }

    #[test]
    fn phone_gives_the_assertions_of_all_its_credentials() {
        let config = Config {
            credentials: vec![credential(1, "first"), credential(2, "second"), credential(3, "third")],
            ..phone_config()
        };
        let (mut session, mut phone, step) = connect(get_assertion_request(), config, Revision::One);
        let mut step = session.receive(&phone.answer(&sent(step)));
        for _ in 0..2 {
            step = session.receive(&phone.answer(&sent(step)));
        }
        let Outcome::Assertions(assertions) = outcome_after_shutdown(step, &mut phone) else {
            panic!("The phone gave assertions");
        };
        let mut credential_ids: Vec<_> = assertions.iter().map(|assertion| assertion.credential_id[0]).collect();
        credential_ids.sort_unstable();
        assert_eq!(credential_ids, [1, 2, 3]);
        assert_eq!(
            phone.key.borrow().record.commands,
            [
                ctap::AUTHENTICATOR_GET_INFO,
                ctap::AUTHENTICATOR_GET_ASSERTION,
                ctap::AUTHENTICATOR_GET_NEXT_ASSERTION,
                ctap::AUTHENTICATOR_GET_NEXT_ASSERTION
            ]
        );
    }

    #[test]
    fn phone_without_a_credential_ends_the_ceremony() {
        let (mut session, mut phone, step) = connect(get_assertion_request(), phone_config(), Revision::One);
        let step = session.receive(&phone.answer(&sent(step)));
        assert_eq!(
            outcome_after_shutdown(step, &mut phone),
            Outcome::Failed(SecurityKeyError::NoCredentials)
        );
    }

    #[test]
    fn phone_with_the_first_form_of_the_protocol_has_no_message_types() {
        let (mut session, mut phone, step) = connect(make_credential_request(), phone_config(), Revision::Zero);
        let step = session.receive(&phone.answer(&sent(step)));
        let Step::Done {
            outcome: Outcome::Attestation(_),
            last_message: None,
        } = step
        else {
            panic!("The phone made a credential, and the client does not {step:?}");
        };
    }

    #[test]
    fn phone_that_cannot_do_the_request_gets_none() {
        // The phone does not do CTAP2.
        let (_, _, step) = connect(make_credential_request(), phone_config(), Revision::OneWithoutCtap);
        assert_eq!(
            step,
            Step::Done {
                outcome: Outcome::Failed(SecurityKeyError::Failed),
                last_message: None
            }
        );

        // The phone cannot verify the user, and the request calls for that.
        let config = Config {
            user_verification: None,
            ..phone_config()
        };
        let (_, mut phone, step) = connect(make_credential_request(), config, Revision::One);
        assert_eq!(
            outcome_after_shutdown(step, &mut phone),
            Outcome::Failed(SecurityKeyError::NotSupported)
        );

        // The phone could do so with a PIN, which the client does not ask for.
        let config = Config {
            user_verification: None,
            can_take_pin: true,
            pin: Some(b"1234"),
            ..phone_config()
        };
        let (_, mut phone, step) = connect(make_credential_request(), config, Revision::One);
        assert_eq!(
            outcome_after_shutdown(step, &mut phone),
            Outcome::Failed(SecurityKeyError::NotSupported)
        );
        assert_eq!(phone.key.borrow().record.commands, [ctap::AUTHENTICATOR_GET_INFO]);
    }

    #[test]
    fn update_of_the_phone_does_not_end_the_wait() {
        let (mut session, mut phone, step) = connect(make_credential_request(), phone_config(), Revision::One);
        let request = sent(step);
        let update = phone.seal(message_type::UPDATE, &cbor::encode(&Value::Map(Vec::new())));
        assert_eq!(session.receive(&update), Step::Wait);
        let step = session.receive(&phone.answer(&request));
        assert!(matches!(
            outcome_after_shutdown(step, &mut phone),
            Outcome::Attestation(_)
        ));
    }

    #[test]
    fn message_that_the_phone_cannot_send_ends_the_ceremony() {
        let failed = Step::Done {
            outcome: Outcome::Failed(SecurityKeyError::Failed),
            last_message: None,
        };

        // A message that the phone did not encrypt.
        let (mut session, mut phone, step) = connect(make_credential_request(), phone_config(), Revision::One);
        let mut response = phone.answer(&sent(step));
        response[0] ^= 1;
        assert_eq!(session.receive(&response), failed);

        // A message of a type that the phone does not send.
        for message_type in [message_type::SHUTDOWN, 3, 200] {
            let (mut session, mut phone, _) = connect(make_credential_request(), phone_config(), Revision::One);
            let message = phone.seal(message_type, &[]);
            assert_eq!(session.receive(&message), failed);
        }

        // A message with nothing in it.
        let (mut session, mut phone, _) = connect(make_credential_request(), phone_config(), Revision::One);
        let message = phone.crypter.encrypt(&[]).unwrap();
        assert_eq!(session.receive(&message), failed);
    }

    #[test]
    fn response_that_is_no_ctap2_response_ends_the_ceremony() {
        let (mut session, mut phone, step) = connect(make_credential_request(), phone_config(), Revision::One);
        phone.crypter.decrypt(&sent(step)).unwrap();
        // NB: The status says that all is well, and the value is no attestation.
        let message = phone.seal(message_type::CTAP, &[status::OK, 0xa0]);
        let step = session.receive(&message);
        assert_eq!(
            outcome_after_shutdown(step, &mut phone),
            Outcome::Failed(SecurityKeyError::Failed)
        );
    }

    #[test]
    fn other_side_that_did_not_scan_the_qr_code_gets_no_request() {
        let failed = Step::Done {
            outcome: Outcome::Failed(SecurityKeyError::Failed),
            last_message: None,
        };

        let Handshaken {
            mut session,
            mut handshake_response,
            ..
        } = handshake_with(make_credential_request(), phone_config());
        handshake_response[70] ^= 1;
        assert_eq!(session.receive(&handshake_response), failed);

        // What the phone says after the handshake is not what a phone says there.
        let Handshaken {
            mut session,
            mut phone,
            handshake_response,
        } = handshake_with(make_credential_request(), phone_config());
        assert_eq!(session.receive(&handshake_response), Step::Wait);
        let message = phone.crypter.encrypt(b"not a map").unwrap();
        assert_eq!(session.receive(&message), failed);
    }

    #[test]
    fn advert_for_another_qr_code_is_not_read() {
        let discovery = Discovery::new(make_credential_request()).unwrap();
        let other = Discovery::new(make_credential_request()).unwrap();
        let scanned = qr::tests::scan(&other.qr_url(0).unwrap());
        let eid_key = derive(&scanned.secret, &[], Purpose::EidKey, EID_KEY_SIZE).unwrap();
        let advert = advert::tests::encrypt(&advert::tests::plaintext([1, 2, 3], 0), &eid_key);
        assert!(other.read_advert(&advert).is_some());
        assert!(discovery.read_advert(&advert).is_none());
    }

    #[test]
    fn client_that_ends_the_ceremony_tells_the_phone() {
        let (mut session, mut phone, step) = connect(make_credential_request(), phone_config(), Revision::One);
        let request = sent(step);
        let last_message = session.cancel().unwrap();
        phone.crypter.decrypt(&request).unwrap();
        assert!(phone.is_shutdown_message(&last_message));
        assert_eq!(session.cancel(), None);

        // Before the phone said what it is, there is no message for it.
        let Handshaken { mut session, .. } = handshake_with(make_credential_request(), phone_config());
        assert_eq!(session.cancel(), None);
    }
}
