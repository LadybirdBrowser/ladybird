/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Bluetooth advert of a phone that scanned the QR code, which says where the client finds the tunnel to it.

use super::CryptoFailure;
use super::qr::{EID_KEY_SIZE, TUNNEL_ID_SIZE};
use libcrypto_rust::{ShaHashKind, aes_cbc_cipher_without_padding, hmac_sign, sha_digest, timing_safe_compare};

/// The 16-bit UUID of the service data that has the advert.
pub const SERVICE_DATA_UUID: u16 = 0xfff9;
/// The UUID that phones from before the protocol was a standard use for the same.
pub const LEGACY_SERVICE_DATA_UUID: u16 = 0xfde2;

/// An advert is one AES block, and the first four bytes of an HMAC of the block.
pub const ADVERT_SIZE: usize = 20;
pub const ADVERT_PLAINTEXT_SIZE: usize = 16;
const TAG_SIZE: usize = ADVERT_SIZE - ADVERT_PLAINTEXT_SIZE;
const ROUTING_ID_SIZE: usize = 3;

/// The tunnel services that have a number below 256, by number.
pub const ASSIGNED_TUNNEL_SERVER_DOMAINS: [&str; 2] = ["cable.ua5v.com", "cable.auth.com"];

/// The WebSocket subprotocol of a tunnel.
pub const TUNNEL_SUBPROTOCOL: &str = "fido.cable";

/// What the advert of a phone says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Advert {
    /// The whole of the advert as the phone made it, which the handshake has a part in.
    pub plaintext: [u8; ADVERT_PLAINTEXT_SIZE],
    /// What the tunnel service gave the phone to find it by.
    pub routing_id: [u8; ROUTING_ID_SIZE],
    /// The number of the tunnel service.
    pub tunnel_server_domain: u16,
}

impl Advert {
    /// What the advert says when it is from a phone that has the key, and nothing otherwise. Many devices advertise
    /// near a machine, and other phones in other ceremonies do with the same UUID.
    pub fn decrypt(advert: &[u8], eid_key: &[u8]) -> Result<Option<Self>, CryptoFailure> {
        if advert.len() != ADVERT_SIZE || eid_key.len() != EID_KEY_SIZE {
            return Ok(None);
        }
        // NB: The key is an AES-256 key, and after it an HMAC key.
        let (aes_key, hmac_key) = eid_key.split_at(EID_KEY_SIZE / 2);
        let (ciphertext, tag) = advert.split_at(ADVERT_PLAINTEXT_SIZE);

        let expected_tag = hmac_sign(ShaHashKind::Sha256, hmac_key, ciphertext)?;
        if !timing_safe_compare(&expected_tag[..TAG_SIZE], tag) {
            return Ok(None);
        }

        // NB: With one block and an IV of zeros, CBC is the block cipher itself.
        let decrypted = aes_cbc_cipher_without_padding(false, aes_key, ciphertext, &[0; ADVERT_PLAINTEXT_SIZE])?;
        let Ok(plaintext) = <[u8; ADVERT_PLAINTEXT_SIZE]>::try_from(decrypted.as_slice()) else {
            return Err(CryptoFailure);
        };

        // NB: The plaintext is a byte of flags that all are reserved, a nonce of ten bytes, the routing ID, and the
        //     number of the tunnel service in little-endian.
        if plaintext[0] != 0 {
            return Ok(None);
        }
        let mut routing_id = [0; ROUTING_ID_SIZE];
        routing_id.copy_from_slice(&plaintext[11..14]);
        let tunnel_server_domain = u16::from_le_bytes([plaintext[14], plaintext[15]]);
        if tunnel_server_domain_name(tunnel_server_domain).is_none() {
            return Ok(None);
        }
        Ok(Some(Self {
            plaintext,
            routing_id,
            tunnel_server_domain,
        }))
    }

    /// The URL of the WebSocket that connects the client to the tunnel of the phone.
    pub fn tunnel_url(&self, tunnel_id: &[u8; TUNNEL_ID_SIZE]) -> Result<String, CryptoFailure> {
        let domain = tunnel_server_domain_name(self.tunnel_server_domain).ok_or(CryptoFailure)?;
        Ok(format!(
            "wss://{domain}/cable/connect/{}/{}",
            hex(&self.routing_id),
            hex(tunnel_id)
        ))
    }
}

/// INTEROP: The digits above nine are uppercase letters, as the clients that the tunnel services already serve send
///          them.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

/// The domain of the tunnel service with the number, or nothing when the number is one of the assigned ones and the
/// client does not know it.
pub fn tunnel_server_domain_name(number: u16) -> Option<String> {
    if let Some(domain) = ASSIGNED_TUNNEL_SERVER_DOMAINS.get(usize::from(number)) {
        return Some((*domain).to_owned());
    }
    if number < 256 {
        return None;
    }

    // NB: The other numbers have a domain that comes from a hash of the number, so that a new tunnel service needs no
    //     new client.
    let mut input = b"caBLEv2 tunnel server domain".to_vec();
    input.extend_from_slice(&number.to_le_bytes());
    input.push(0);
    let digest = sha_digest(ShaHashKind::Sha256, &input).ok()?;
    let mut value = u64::from_le_bytes(digest[..8].try_into().ok()?);

    const TOP_LEVEL_DOMAINS: [&str; 4] = ["com", "org", "net", "info"];
    const BASE32_CHARACTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let top_level_domain = TOP_LEVEL_DOMAINS[(value & 3) as usize];
    value >>= 2;

    let mut domain = String::from("cable.");
    while value != 0 {
        domain.push(char::from(BASE32_CHARACTERS[(value & 31) as usize]));
        value >>= 5;
    }
    domain.push('.');
    domain.push_str(top_level_domain);
    Some(domain)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The advert that a phone with the key sends.
    pub(crate) fn encrypt(plaintext: &[u8; ADVERT_PLAINTEXT_SIZE], eid_key: &[u8]) -> Vec<u8> {
        let (aes_key, hmac_key) = eid_key.split_at(EID_KEY_SIZE / 2);
        let mut advert = aes_cbc_cipher_without_padding(true, aes_key, plaintext, &[0; ADVERT_PLAINTEXT_SIZE]).unwrap();
        let tag = hmac_sign(ShaHashKind::Sha256, hmac_key, &advert).unwrap();
        advert.extend_from_slice(&tag[..TAG_SIZE]);
        advert
    }

    pub(crate) fn plaintext(routing_id: [u8; 3], tunnel_server_domain: u16) -> [u8; ADVERT_PLAINTEXT_SIZE] {
        let mut plaintext = [0; ADVERT_PLAINTEXT_SIZE];
        plaintext[1..11].copy_from_slice(&[0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9]);
        plaintext[11..14].copy_from_slice(&routing_id);
        plaintext[14..].copy_from_slice(&tunnel_server_domain.to_le_bytes());
        plaintext
    }

    fn eid_key(seed: u8) -> Vec<u8> {
        (0..EID_KEY_SIZE as u8).map(|index| index ^ seed).collect()
    }

    #[test]
    fn advert_of_a_phone_with_the_key_is_read() {
        let key = eid_key(0);
        let plaintext = plaintext([0x12, 0xab, 0xef], 1);
        let advert = encrypt(&plaintext, &key);
        assert_eq!(advert.len(), ADVERT_SIZE);

        let decrypted = Advert::decrypt(&advert, &key).unwrap().unwrap();
        assert_eq!(decrypted.plaintext, plaintext);
        assert_eq!(decrypted.routing_id, [0x12, 0xab, 0xef]);
        assert_eq!(decrypted.tunnel_server_domain, 1);
        assert_eq!(
            decrypted.tunnel_url(&[0x0f; 16]).unwrap(),
            "wss://cable.auth.com/cable/connect/12ABEF/0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F"
        );
    }

    #[test]
    fn advert_of_another_ceremony_is_not_read() {
        let plaintext = plaintext([1, 2, 3], 0);
        let advert = encrypt(&plaintext, &eid_key(0));
        assert_eq!(Advert::decrypt(&advert, &eid_key(1)), Ok(None));

        for index in 0..ADVERT_SIZE {
            let mut changed = advert.clone();
            changed[index] ^= 1;
            assert_eq!(Advert::decrypt(&changed, &eid_key(0)), Ok(None));
        }
        assert_eq!(Advert::decrypt(&advert[..ADVERT_SIZE - 1], &eid_key(0)), Ok(None));
        assert_eq!(Advert::decrypt(&[], &eid_key(0)), Ok(None));
    }

    #[test]
    fn advert_with_what_the_client_does_not_know_is_not_read() {
        let key = eid_key(0);
        // A flag that is reserved.
        let mut with_flag = plaintext([1, 2, 3], 0);
        with_flag[0] = 1;
        assert_eq!(Advert::decrypt(&encrypt(&with_flag, &key), &key), Ok(None));
        // An assigned number of a tunnel service that the client does not have.
        for number in [2, 255] {
            let advert = encrypt(&plaintext([1, 2, 3], number), &key);
            assert_eq!(Advert::decrypt(&advert, &key), Ok(None));
        }
        assert!(
            Advert::decrypt(&encrypt(&plaintext([1, 2, 3], 256), &key), &key)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn tunnel_services_have_their_domains() {
        assert_eq!(tunnel_server_domain_name(0).as_deref(), Some("cable.ua5v.com"));
        assert_eq!(tunnel_server_domain_name(1).as_deref(), Some("cable.auth.com"));
        assert_eq!(tunnel_server_domain_name(2), None);
        assert_eq!(tunnel_server_domain_name(255), None);
        // NB: The domain of a number that is not assigned is what the other clients of the protocol make of it too.
        assert_eq!(
            tunnel_server_domain_name(266).as_deref(),
            Some("cable.wufkweyy3uaxb.com")
        );
    }
}
