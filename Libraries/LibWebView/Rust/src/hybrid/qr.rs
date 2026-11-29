/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the client shows in the QR code of a ceremony, and the secrets that it keeps for it.

use super::advert::{ADVERT_PLAINTEXT_SIZE, ASSIGNED_TUNNEL_SERVER_DOMAINS};
use super::{CryptoFailure, Purpose, derive};
use crate::cbor::{self, Value};
use crate::security_key::Secret;
use libcrypto_rust::{EcCurve, KeyPair, ec_export_public_coordinates, ec_generate_key_pair, fill_with_random};

pub const QR_SECRET_SIZE: usize = 16;
pub const EID_KEY_SIZE: usize = 64;
pub const TUNNEL_ID_SIZE: usize = 16;
pub const PSK_SIZE: usize = 32;

const URL_PREFIX: &str = "FIDO:/";

/// What the phone is going to be asked for, so that it can tell the user before the request is there.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestKind {
    GetAssertion,
    MakeCredential,
}

impl RequestKind {
    fn hint(self) -> &'static str {
        match self {
            Self::GetAssertion => "ga",
            Self::MakeCredential => "mc",
        }
    }
}

/// The bytes as decimal digits, which take the least room in a QR code: each seven bytes are a little-endian number
/// of seventeen digits, and the bytes that are left over at the end are a number of fewer digits.
pub fn bytes_to_digits(bytes: &[u8]) -> String {
    const DIGITS_FOR_BYTES: [usize; 8] = [0, 3, 5, 8, 10, 13, 15, 17];

    let mut digits = String::with_capacity(bytes.len().div_ceil(7) * 17);
    for chunk in bytes.chunks(7) {
        let mut number = [0; 8];
        number[..chunk.len()].copy_from_slice(chunk);
        let number = u64::from_le_bytes(number);
        digits.push_str(&format!("{number:0width$}", width = DIGITS_FOR_BYTES[chunk.len()]));
    }
    digits
}

/// The keys of one QR code. They are for one ceremony, and are gone with it.
pub struct QrKey {
    /// The key pair that the client shows it has in the handshake. The QR code has the public key.
    pub identity: KeyPair,
    secret: Secret,
}

impl QrKey {
    pub fn generate() -> Result<Self, CryptoFailure> {
        let mut secret = vec![0; QR_SECRET_SIZE];
        fill_with_random(&mut secret)?;
        Ok(Self {
            identity: ec_generate_key_pair(EcCurve::P256)?,
            secret: Secret::new(secret),
        })
    }

    /// The text of the QR code. The time is in seconds since the Unix epoch.
    pub fn url(&self, request_kind: RequestKind, time: u64) -> Result<String, CryptoFailure> {
        // NB: The public key is in the compressed form of X9.62: the x coordinate, after a byte that says whether
        //     the y coordinate is odd.
        let (x, y) = ec_export_public_coordinates(&self.identity.public_key)?;
        let is_y_odd = y.last().is_some_and(|byte| byte & 1 != 0);
        let mut compressed_public_key = vec![if is_y_odd { 0x03 } else { 0x02 }];
        compressed_public_key.extend_from_slice(&x);

        let contents = Value::Map(vec![
            (Value::Integer(0), Value::Bytes(compressed_public_key)),
            (Value::Integer(1), Value::Bytes(self.secret.to_vec())),
            // How many of the assigned tunnel server domains the client knows.
            (
                Value::Integer(2),
                Value::Integer(ASSIGNED_TUNNEL_SERVER_DOMAINS.len() as i64),
            ),
            (Value::Integer(3), Value::Integer(time.min(i64::MAX as u64) as i64)),
            // Whether the client can keep what the phone gives to connect again without a QR code.
            // FIXME: Keep the phones that the user linked.
            (Value::Integer(4), Value::Boolean(false)),
            (Value::Integer(5), Value::from(request_kind.hint())),
        ]);
        Ok(format!("{URL_PREFIX}{}", bytes_to_digits(&cbor::encode(&contents))))
    }

    /// The key that the phone encrypts its advert with.
    pub fn eid_key(&self) -> Result<Secret, CryptoFailure> {
        derive(&self.secret, &[], Purpose::EidKey, EID_KEY_SIZE)
    }

    /// What names the tunnel of the ceremony to the tunnel service.
    pub fn tunnel_id(&self) -> Result<[u8; TUNNEL_ID_SIZE], CryptoFailure> {
        let derived = derive(&self.secret, &[], Purpose::TunnelId, TUNNEL_ID_SIZE)?;
        let mut tunnel_id = [0; TUNNEL_ID_SIZE];
        tunnel_id.copy_from_slice(&derived);
        Ok(tunnel_id)
    }

    /// The pre-shared key of the handshake with the phone that sent the advert.
    pub fn psk(&self, advert_plaintext: &[u8; ADVERT_PLAINTEXT_SIZE]) -> Result<Secret, CryptoFailure> {
        derive(&self.secret, advert_plaintext, Purpose::Psk, PSK_SIZE)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use libcrypto_rust::{ec_export_uncompressed, ec_parse_raw_public_key};

    /// What a phone reads from the text of a QR code.
    pub(crate) struct Scanned {
        /// The public key of the client, in the uncompressed form.
        pub(crate) client_identity: Vec<u8>,
        pub(crate) secret: Vec<u8>,
        pub(crate) contents: Value,
    }

    fn digits_to_bytes(digits: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        for chunk in digits.as_bytes().chunks(17) {
            let size = [0, 3, 5, 8, 10, 13, 15, 17]
                .iter()
                .position(|width| *width == chunk.len())
                .unwrap();
            let number: u64 = core::str::from_utf8(chunk).unwrap().parse().unwrap();
            assert_eq!(number >> (size * 8), 0);
            bytes.extend_from_slice(&number.to_le_bytes()[..size]);
        }
        bytes
    }

    pub(crate) fn scan(url: &str) -> Scanned {
        let digits = url.strip_prefix(URL_PREFIX).unwrap();
        let bytes = digits_to_bytes(digits);
        let (contents, size) = cbor::decode(&bytes).unwrap();
        assert_eq!(size, bytes.len());
        let public_key = ec_parse_raw_public_key(contents.get(0).unwrap().as_bytes().unwrap()).unwrap();
        Scanned {
            client_identity: ec_export_uncompressed(&public_key).unwrap(),
            secret: contents.get(1).unwrap().as_bytes().unwrap().to_vec(),
            contents,
        }
    }

    #[test]
    fn bytes_become_digits() {
        assert_eq!(bytes_to_digits(&[]), "");
        assert_eq!(bytes_to_digits(&[0]), "000");
        assert_eq!(bytes_to_digits(&[255]), "255");
        assert_eq!(bytes_to_digits(&[1, 2]), "00513");
        assert_eq!(bytes_to_digits(&[0xff; 7]), "72057594037927935");
        assert_eq!(bytes_to_digits(&[0, 0, 0, 0, 0, 0, 0, 7]), "00000000000000000007");
        for size in 0..40 {
            let bytes: Vec<u8> = (0..size).map(|index| (index * 37 + 201) as u8).collect();
            assert_eq!(digits_to_bytes(&bytes_to_digits(&bytes)), bytes);
        }
    }

    #[test]
    fn url_has_the_public_key_and_the_secret() {
        let key = QrKey::generate().unwrap();
        let url = key.url(RequestKind::MakeCredential, 1_800_000_000).unwrap();
        assert!(
            url.bytes()
                .skip(URL_PREFIX.len())
                .all(|character| character.is_ascii_digit())
        );

        let scanned = scan(&url);
        assert_eq!(
            scanned.client_identity,
            ec_export_uncompressed(&key.identity.public_key).unwrap()
        );
        assert_eq!(scanned.secret, key.secret.to_vec());
        assert_eq!(scanned.contents.get(2), Some(&Value::Integer(2)));
        assert_eq!(scanned.contents.get(3), Some(&Value::Integer(1_800_000_000)));
        assert_eq!(scanned.contents.get(4), Some(&Value::Boolean(false)));
        assert_eq!(scanned.contents.get(5), Some(&Value::from("mc")));

        let url = key.url(RequestKind::GetAssertion, 0).unwrap();
        assert_eq!(scan(&url).contents.get(5), Some(&Value::from("ga")));
    }

    #[test]
    fn each_qr_code_has_keys_of_its_own() {
        let first = QrKey::generate().unwrap();
        let second = QrKey::generate().unwrap();
        assert_ne!(first.secret.to_vec(), second.secret.to_vec());
        assert_ne!(first.tunnel_id().unwrap(), second.tunnel_id().unwrap());
        // NB: The same secret and salt give another value for another purpose.
        assert_ne!(
            derive(&first.secret, &[], Purpose::EidKey, PSK_SIZE).unwrap().to_vec(),
            derive(&first.secret, &[], Purpose::Psk, PSK_SIZE).unwrap().to_vec()
        );
        assert_ne!(
            first.psk(&[0; 16]).unwrap().to_vec(),
            first.psk(&[1; 16]).unwrap().to_vec()
        );
    }
}
