/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The handshake between the client and a phone that scanned the QR code, and the encryption of the messages after
//! it. The handshake is the pattern KNpsk0 of the Noise Protocol Framework, <https://noiseprotocol.org/noise.html>,
//! with P-256, AES-GCM and SHA-256: The phone knows the static key of the client from the QR code, and both have the
//! pre-shared key that comes from the secret of the QR code and from the advert of the phone.

use super::CryptoFailure;
use super::qr::PSK_SIZE;
use crate::security_key::Secret;
use libcrypto_rust::{
    EcCurve, KeyHandle, KeyPair, ShaHashKind, aes_gcm_cipher, ec_compute_coordinate, ec_export_uncompressed,
    ec_generate_key_pair, ec_key_is_valid, ec_parse_raw_public_key, hmac_sign, sha_digest,
};

const PROTOCOL_NAME: &[u8] = b"Noise_KNpsk0_P256_AESGCM_SHA256";
/// What the handshake starts with when the client shows a key of a QR code.
const PROLOGUE_FOR_QR_CODE: [u8; 1] = [1];

const HASH_SIZE: usize = 32;
/// A P-256 public key in the uncompressed form of X9.62.
const POINT_SIZE: usize = 65;
const TAG_SIZE: usize = 16;
const NONCE_SIZE: usize = 12;

/// The message of the phone that ends the handshake: its ephemeral public key, and the tag of an empty ciphertext.
const RESPONSE_SIZE: usize = POINT_SIZE + TAG_SIZE;

/// The hash of all that the two sides said in the handshake.
pub type HandshakeHash = [u8; HASH_SIZE];

/// The symmetric state of a Noise handshake.
struct Noise {
    chaining_key: Secret,
    hash: HandshakeHash,
    key: Secret,
    nonce: u32,
}

/// HKDF as Noise has it, which gives so many outputs of the size of the hash.
fn hkdf<const OUTPUTS: usize>(chaining_key: &[u8], input: &[u8]) -> Result<[Secret; OUTPUTS], CryptoFailure> {
    let temporary_key = Secret::new(hmac_sign(ShaHashKind::Sha256, chaining_key, input)?);
    let mut outputs: [Secret; OUTPUTS] = core::array::from_fn(|_| Secret::default());
    let mut previous = Secret::default();
    for (index, output) in outputs.iter_mut().enumerate() {
        let message = Secret::new([&previous[..], &[index as u8 + 1]].concat());
        *output = Secret::new(hmac_sign(ShaHashKind::Sha256, &temporary_key, &message)?);
        previous = Secret::new(output.to_vec());
    }
    Ok(outputs)
}

impl Noise {
    fn new() -> Self {
        // NB: A name that is not longer than a hash is the first hash, with zeros after it.
        let mut hash = [0; HASH_SIZE];
        hash[..PROTOCOL_NAME.len()].copy_from_slice(PROTOCOL_NAME);
        Self {
            chaining_key: Secret::new(hash.to_vec()),
            hash,
            key: Secret::default(),
            nonce: 0,
        }
    }

    fn mix_hash(&mut self, data: &[u8]) -> Result<(), CryptoFailure> {
        let digest = sha_digest(ShaHashKind::Sha256, &[&self.hash[..], data].concat())?;
        self.hash = digest.try_into().map_err(|_| CryptoFailure)?;
        Ok(())
    }

    fn mix_key(&mut self, input: &[u8]) -> Result<(), CryptoFailure> {
        let [chaining_key, key] = hkdf(&self.chaining_key, input)?;
        self.chaining_key = chaining_key;
        self.key = key;
        self.nonce = 0;
        Ok(())
    }

    fn mix_key_and_hash(&mut self, input: &[u8]) -> Result<(), CryptoFailure> {
        let [chaining_key, hash, key] = hkdf(&self.chaining_key, input)?;
        self.chaining_key = chaining_key;
        self.mix_hash(&hash)?;
        self.key = key;
        self.nonce = 0;
        Ok(())
    }

    fn next_nonce(&mut self) -> [u8; NONCE_SIZE] {
        // NB: The counter is at the start of the nonce in the handshake of this protocol, in big-endian.
        let mut nonce = [0; NONCE_SIZE];
        nonce[..4].copy_from_slice(&self.nonce.to_be_bytes());
        self.nonce += 1;
        nonce
    }

    fn encrypt_and_hash(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, CryptoFailure> {
        let nonce = self.next_nonce();
        let ciphertext = aes_gcm_cipher(true, &self.key, plaintext, &nonce, &self.hash, TAG_SIZE)?;
        self.mix_hash(&ciphertext)?;
        Ok(ciphertext)
    }

    /// The plaintext, or nothing when the ciphertext is not one of the other side of this handshake.
    fn decrypt_and_hash(&mut self, ciphertext: &[u8]) -> Result<Option<Vec<u8>>, CryptoFailure> {
        let nonce = self.next_nonce();
        let Ok(plaintext) = aes_gcm_cipher(false, &self.key, ciphertext, &nonce, &self.hash, TAG_SIZE) else {
            return Ok(None);
        };
        self.mix_hash(ciphertext)?;
        Ok(Some(plaintext))
    }

    /// The keys of the two directions, the one of the side that started the handshake first.
    fn traffic_keys(&self) -> Result<[Secret; 2], CryptoFailure> {
        hkdf(&self.chaining_key, &[])
    }
}

/// The P-256 public key in the bytes, when they are one in the uncompressed form.
fn parse_point(bytes: &[u8]) -> Option<KeyHandle> {
    if bytes.len() != POINT_SIZE || bytes[0] != 0x04 {
        return None;
    }
    let key = ec_parse_raw_public_key(bytes)?;
    ec_key_is_valid(EcCurve::P256, &key).then_some(key)
}

/// The side of the client in a handshake, between its message and the message of the phone.
pub struct Initiator {
    noise: Noise,
    ephemeral: KeyPair,
}

impl Initiator {
    /// Starts a handshake as the holder of the key of the QR code, and gives the message for the phone.
    pub fn start(identity: &KeyPair, psk: &[u8]) -> Result<(Self, Vec<u8>), CryptoFailure> {
        if psk.len() != PSK_SIZE {
            return Err(CryptoFailure);
        }
        let mut noise = Noise::new();
        noise.mix_hash(&PROLOGUE_FOR_QR_CODE)?;
        noise.mix_hash(&ec_export_uncompressed(&identity.public_key)?)?;
        noise.mix_key_and_hash(psk)?;

        let ephemeral = ec_generate_key_pair(EcCurve::P256)?;
        let ephemeral_public_key = ec_export_uncompressed(&ephemeral.public_key)?;
        noise.mix_hash(&ephemeral_public_key)?;
        noise.mix_key(&ephemeral_public_key)?;

        let mut message = ephemeral_public_key;
        message.extend_from_slice(&noise.encrypt_and_hash(&[])?);
        Ok((Self { noise, ephemeral }, message))
    }

    /// Ends the handshake with the message of the phone, as the holder of the key that started it. There is nothing
    /// when the message is not one of a phone that has the pre-shared key and the public key of the client.
    pub fn finish(
        mut self,
        identity: &KeyPair,
        response: &[u8],
    ) -> Result<Option<(Crypter, HandshakeHash)>, CryptoFailure> {
        if response.len() != RESPONSE_SIZE {
            return Ok(None);
        }
        let (peer_point, ciphertext) = response.split_at(POINT_SIZE);
        let Some(peer_key) = parse_point(peer_point) else {
            return Ok(None);
        };

        self.noise.mix_hash(peer_point)?;
        self.noise.mix_key(peer_point)?;
        self.noise
            .mix_key(&ec_compute_coordinate(&self.ephemeral.private_key, &peer_key)?)?;
        self.noise
            .mix_key(&ec_compute_coordinate(&identity.private_key, &peer_key)?)?;

        match self.noise.decrypt_and_hash(ciphertext)? {
            Some(plaintext) if plaintext.is_empty() => {}
            _ => return Ok(None),
        }

        let [write_key, read_key] = self.noise.traffic_keys()?;
        Ok(Some((Crypter::new(read_key, write_key), self.noise.hash)))
    }
}

/// A message has zeros after it up to a multiple of this size, and then a byte that says how many, so that its size
/// says little about what it is.
const PADDING_GRANULARITY: usize = 32;
/// No connection has so many messages. One that does ends.
const MAXIMUM_SEQUENCE_NUMBER: u32 = (1 << 24) - 1;

/// Encrypts and decrypts the messages of a connection after its handshake.
pub struct Crypter {
    read_key: Secret,
    write_key: Secret,
    read_sequence_number: u32,
    write_sequence_number: u32,
}

/// The message is not one of the other side, or the connection had too many messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MessageRefused;

impl Crypter {
    fn new(read_key: Secret, write_key: Secret) -> Self {
        Self {
            read_key,
            write_key,
            read_sequence_number: 0,
            write_sequence_number: 0,
        }
    }

    fn nonce(sequence_number: u32) -> Result<[u8; NONCE_SIZE], MessageRefused> {
        if sequence_number > MAXIMUM_SEQUENCE_NUMBER {
            return Err(MessageRefused);
        }
        // NB: After the handshake, the counter is at the end of the nonce.
        let mut nonce = [0; NONCE_SIZE];
        nonce[NONCE_SIZE - 4..].copy_from_slice(&sequence_number.to_be_bytes());
        Ok(nonce)
    }

    pub fn encrypt(&mut self, message: &[u8]) -> Result<Vec<u8>, MessageRefused> {
        let padded_size = (message.len() + 1).next_multiple_of(PADDING_GRANULARITY);
        let mut padded = Vec::with_capacity(padded_size);
        padded.extend_from_slice(message);
        padded.resize(padded_size - 1, 0);
        padded.push((padded_size - 1 - message.len()) as u8);
        let padded = Secret::new(padded);

        let nonce = Self::nonce(self.write_sequence_number)?;
        let ciphertext =
            aes_gcm_cipher(true, &self.write_key, &padded, &nonce, &[], TAG_SIZE).map_err(|_| MessageRefused)?;
        self.write_sequence_number += 1;
        Ok(ciphertext)
    }

    pub fn decrypt(&mut self, ciphertext: &[u8]) -> Result<Secret, MessageRefused> {
        let nonce = Self::nonce(self.read_sequence_number)?;
        let mut plaintext =
            aes_gcm_cipher(false, &self.read_key, ciphertext, &nonce, &[], TAG_SIZE).map_err(|_| MessageRefused)?;
        self.read_sequence_number += 1;

        let zeros = usize::from(*plaintext.last().ok_or(MessageRefused)?);
        let size = plaintext.len().checked_sub(zeros + 1);
        let Some(size) = size else {
            libcrypto_rust::clear_secret(&mut plaintext);
            return Err(MessageRefused);
        };
        let message = Secret::new(plaintext[..size].to_vec());
        libcrypto_rust::clear_secret(&mut plaintext);
        Ok(message)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The side of the phone in a handshake: what it answers to the message of the client, and its crypter.
    pub(crate) fn respond(
        client_identity: &[u8],
        psk: &[u8],
        message: &[u8],
    ) -> Option<(Vec<u8>, Crypter, HandshakeHash)> {
        let (peer_point, ciphertext) = message.split_at_checked(POINT_SIZE)?;
        let mut noise = Noise::new();
        noise.mix_hash(&PROLOGUE_FOR_QR_CODE).unwrap();
        noise.mix_hash(client_identity).unwrap();
        noise.mix_key_and_hash(psk).unwrap();
        noise.mix_hash(peer_point).unwrap();
        noise.mix_key(peer_point).unwrap();
        if !noise.decrypt_and_hash(ciphertext).unwrap()?.is_empty() {
            return None;
        }

        let peer_key = parse_point(peer_point)?;
        let ephemeral = ec_generate_key_pair(EcCurve::P256).unwrap();
        let ephemeral_public_key = ec_export_uncompressed(&ephemeral.public_key).unwrap();
        noise.mix_hash(&ephemeral_public_key).unwrap();
        noise.mix_key(&ephemeral_public_key).unwrap();
        noise
            .mix_key(&ec_compute_coordinate(&ephemeral.private_key, &peer_key).unwrap())
            .unwrap();
        noise
            .mix_key(&ec_compute_coordinate(&ephemeral.private_key, &parse_point(client_identity)?).unwrap())
            .unwrap();

        let mut response = ephemeral_public_key;
        response.extend_from_slice(&noise.encrypt_and_hash(&[]).unwrap());
        let [read_key, write_key] = noise.traffic_keys().unwrap();
        Some((response, Crypter::new(read_key, write_key), noise.hash))
    }

    struct Sides {
        client: Crypter,
        phone: Crypter,
    }

    fn handshake() -> Sides {
        let identity = ec_generate_key_pair(EcCurve::P256).unwrap();
        let client_identity = ec_export_uncompressed(&identity.public_key).unwrap();
        let psk = [7; PSK_SIZE];

        let (initiator, message) = Initiator::start(&identity, &psk).unwrap();
        assert_eq!(message.len(), POINT_SIZE + TAG_SIZE);
        let (response, phone, phone_hash) = respond(&client_identity, &psk, &message).unwrap();
        assert_eq!(response.len(), RESPONSE_SIZE);
        let (client, client_hash) = initiator.finish(&identity, &response).unwrap().unwrap();
        assert_eq!(client_hash, phone_hash);
        Sides { client, phone }
    }

    #[test]
    fn hkdf_is_that_of_rfc_5869() {
        // NB: Test case 3 of RFC 5869 has no info, as Noise has none. Its salt of no bytes is one of zeros to HMAC.
        let input = [0x0b; 22];
        let [first, second] = hkdf(&[0; HASH_SIZE], &input).unwrap();
        let output = [first.to_vec(), second.to_vec()].concat();
        let expected = [
            0x8d, 0xa4, 0xe7, 0x75, 0xa5, 0x63, 0xc1, 0x8f, 0x71, 0x5f, 0x80, 0x2a, 0x06, 0x3c, 0x5a, 0x31, 0xb8, 0xa1,
            0x1f, 0x5c, 0x5e, 0xe1, 0x87, 0x9e, 0xc3, 0x45, 0x4e, 0x5f, 0x3c, 0x73, 0x8d, 0x2d, 0x9d, 0x20, 0x13, 0x95,
            0xfa, 0xa4, 0xb6, 0x1a, 0x96, 0xc8,
        ];
        assert_eq!(output[..expected.len()], expected);
    }

    #[test]
    fn both_sides_get_keys_for_each_other() {
        let mut sides = handshake();
        for message in [&b"to the phone"[..], &[], &[0xff; 100]] {
            let ciphertext = sides.client.encrypt(message).unwrap();
            assert_eq!(sides.phone.decrypt(&ciphertext).unwrap().to_vec(), message);
            let ciphertext = sides.phone.encrypt(message).unwrap();
            assert_eq!(sides.client.decrypt(&ciphertext).unwrap().to_vec(), message);
        }
    }

    #[test]
    fn messages_are_padded() {
        let mut sides = handshake();
        for (size, padded_size) in [(0, 32), (1, 32), (31, 32), (32, 64), (63, 64), (64, 96)] {
            let ciphertext = sides.client.encrypt(&vec![0x61; size]).unwrap();
            assert_eq!(ciphertext.len(), padded_size + TAG_SIZE);
            assert_eq!(sides.phone.decrypt(&ciphertext).unwrap().len(), size);
        }
    }

    #[test]
    fn message_that_is_changed_or_out_of_order_is_refused() {
        let mut sides = handshake();
        sides.phone.encrypt(b"first").unwrap();
        let second = sides.phone.encrypt(b"second").unwrap();
        assert!(sides.client.decrypt(&second).is_err());

        let mut sides = handshake();
        let mut message = sides.phone.encrypt(b"first").unwrap();
        message[3] ^= 1;
        assert!(sides.client.decrypt(&message).is_err());
        assert!(sides.client.decrypt(&[]).is_err());
    }

    #[test]
    fn message_with_bad_padding_is_refused() {
        let mut sides = handshake();
        // NB: The padding of this message says that it is longer than the message.
        let nonce = Crypter::nonce(0).unwrap();
        let ciphertext = aes_gcm_cipher(true, &sides.phone.write_key, &[0, 0, 3], &nonce, &[], TAG_SIZE).unwrap();
        assert!(sides.client.decrypt(&ciphertext).is_err());
    }

    #[test]
    fn phone_without_the_pre_shared_key_gets_no_connection() {
        let identity = ec_generate_key_pair(EcCurve::P256).unwrap();
        let client_identity = ec_export_uncompressed(&identity.public_key).unwrap();

        let (_, message) = Initiator::start(&identity, &[7; PSK_SIZE]).unwrap();
        assert!(respond(&client_identity, &[8; PSK_SIZE], &message).is_none());
    }

    #[test]
    fn phone_with_another_client_key_gets_no_connection() {
        let identity = ec_generate_key_pair(EcCurve::P256).unwrap();
        let other_identity = ec_generate_key_pair(EcCurve::P256).unwrap();
        let other_public_key = ec_export_uncompressed(&other_identity.public_key).unwrap();
        let psk = [7; PSK_SIZE];

        let (_, message) = Initiator::start(&identity, &psk).unwrap();
        assert!(respond(&other_public_key, &psk, &message).is_none());
    }

    #[test]
    fn response_that_is_not_of_the_handshake_is_refused() {
        let identity = ec_generate_key_pair(EcCurve::P256).unwrap();
        let client_identity = ec_export_uncompressed(&identity.public_key).unwrap();
        let psk = [7; PSK_SIZE];
        let response = |message: &[u8]| respond(&client_identity, &psk, message).unwrap().0;

        let (initiator, message) = Initiator::start(&identity, &psk).unwrap();
        let mut changed = response(&message);
        *changed.last_mut().unwrap() ^= 1;
        assert!(initiator.finish(&identity, &changed).unwrap().is_none());

        // The response to another handshake.
        let (_, other_message) = Initiator::start(&identity, &psk).unwrap();
        let (initiator, _) = Initiator::start(&identity, &psk).unwrap();
        assert!(
            initiator
                .finish(&identity, &response(&other_message))
                .unwrap()
                .is_none()
        );

        // A point that is not on the curve, and a response of another size.
        let (initiator, message) = Initiator::start(&identity, &psk).unwrap();
        let mut not_on_curve = response(&message);
        not_on_curve[POINT_SIZE - 1] ^= 1;
        assert!(initiator.finish(&identity, &not_on_curve).unwrap().is_none());
        let (initiator, message) = Initiator::start(&identity, &psk).unwrap();
        assert!(initiator.finish(&identity, &response(&message)[1..]).unwrap().is_none());
    }
}
