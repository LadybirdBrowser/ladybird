/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The client side of the hybrid transport of CTAP 2.2, section 11.5,
//! <https://fidoalliance.org/specs/fido-v2.2-ps-20250714/fido-client-to-authenticator-protocol-v2.2-ps-20250714.html#sctn-hybrid>,
//! which makes a phone the authenticator of a ceremony on this machine. The client shows a QR code with a public key
//! and a secret. The phone that scans it connects to a tunnel service, and says where in a Bluetooth advert that it
//! encrypts with the secret, which also shows that the phone is near. The client connects to the same tunnel, and the
//! two do a handshake that only the holders of the secret and of the key can do. The CTAP2 messages then go through
//! the tunnel, which sees none of them.
//!
//! Nothing from the phone, the advert or the tunnel service is trusted before the handshake is done.

pub mod advert;
pub mod ffi;
pub mod handshake;
pub mod qr;
pub mod session;

use crate::security_key::Secret;
use libcrypto_rust::{ShaHashKind, hkdf_derive_key};

/// The cryptography of the platform failed, which it does not do for input of the right form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CryptoFailure;

impl From<libcrypto_rust::CryptoError> for CryptoFailure {
    fn from(_: libcrypto_rust::CryptoError) -> Self {
        Self
    }
}

/// What a value that is derived from a secret is for. The number is part of the protocol.
#[repr(u32)]
#[derive(Clone, Copy)]
pub(crate) enum Purpose {
    /// The key that the phone encrypts its advert with.
    EidKey = 1,
    /// What names the tunnel to the tunnel service.
    TunnelId = 2,
    /// The pre-shared key of the handshake.
    Psk = 3,
}

/// A value for the purpose, from the secret and from a salt that can be empty.
pub(crate) fn derive(secret: &[u8], salt: &[u8], purpose: Purpose, length: usize) -> Result<Secret, CryptoFailure> {
    let info = (purpose as u32).to_le_bytes();
    let derived = hkdf_derive_key(ShaHashKind::Sha256, salt, secret, &info, length as u32)?;
    Ok(Secret::new(derived.into_vec()))
}
