/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The vault of the passkeys of the browser, on a platform that cannot verify the user by itself. The user has a PIN
//! for the passkeys, and the private key of each passkey is kept encrypted with the key of the vault, which only the
//! PIN gives. A PIN that opens the vault is how the user is verified.
//!
//! The record of the vault has the key of the vault, encrypted with a key that Argon2id makes from the PIN. It is no
//! secret, but who has it can try PINs for as long as they like, so the PIN is not a short one.

use crate::ffi_bytes::FfiBytes;
use crate::rust_panic::abort_on_panic;
use crate::security_key::Secret;
use libcrypto_rust::{Argon2Inputs, Argon2Type, aes_gcm_cipher, argon2_derive_key, fill_with_random};
use std::ffi::c_void;

/// The fewest code points that a PIN has.
pub const SHORTEST_PIN: usize = 6;

const VERSION: u8 = 1;
const KEY_LENGTH: usize = 32;
const SALT_LENGTH: usize = 16;
const NONCE_LENGTH: usize = 12;
const TAG_LENGTH: usize = 16;

// https://www.rfc-editor.org/rfc/rfc9106#section-4
// NB: These are the second recommended option of the RFC, for where 2 GiB of memory is too much to ask for.
const ARGON2_MEMORY_IN_KIBIBYTES: u32 = 64 * 1024;
const ARGON2_PASSES: u32 = 3;
const ARGON2_PARALLELISM: u32 = 4;
// NB: A record from somewhere else must not make the browser take all the memory of the machine.
const ARGON2_MOST_MEMORY_IN_KIBIBYTES: u32 = 1024 * 1024;
const ARGON2_MOST_PASSES: u32 = 16;
const ARGON2_MOST_PARALLELISM: u32 = 16;

const RECORD_HEADER_LENGTH: usize = 1 + 3 * 4 + SALT_LENGTH + NONCE_LENGTH;
const RECORD_LENGTH: usize = RECORD_HEADER_LENGTH + KEY_LENGTH + TAG_LENGTH;
const SEALED_HEADER_LENGTH: usize = 1 + NONCE_LENGTH;

#[derive(Debug, PartialEq, Eq)]
pub enum OpenError {
    WrongPin,
    /// The record is not one that this code made.
    Malformed,
}

fn random_bytes<const N: usize>() -> Option<[u8; N]> {
    let mut bytes = [0; N];
    fill_with_random(&mut bytes).ok()?;
    Some(bytes)
}

fn key_from_pin(pin: &[u8], salt: &[u8], memory: u32, passes: u32, parallelism: u32) -> Option<Secret> {
    let inputs = Argon2Inputs {
        password: pin,
        nonce: salt,
        memory,
        passes,
        parallelism,
        secret_value: None,
        associated_data: None,
        tag_length: KEY_LENGTH as u32,
    };
    let key = argon2_derive_key(Argon2Type::Argon2id, &inputs).ok()?;
    Some(Secret::new(key.into_vec()))
}

/// Makes a vault that the PIN opens. Gives its record, for the caller to keep, and its key.
pub fn create(pin: &[u8]) -> Option<(Vec<u8>, Secret)> {
    // NB: The key is made in the memory that keeps it, so that no copy of it stays behind on the stack.
    let mut vault_key = vec![0; KEY_LENGTH];
    fill_with_random(&mut vault_key).ok()?;
    let vault_key = Secret::new(vault_key);
    let salt = random_bytes::<SALT_LENGTH>()?;
    let nonce = random_bytes::<NONCE_LENGTH>()?;

    let mut record = Vec::with_capacity(RECORD_LENGTH);
    record.push(VERSION);
    record.extend_from_slice(&ARGON2_MEMORY_IN_KIBIBYTES.to_le_bytes());
    record.extend_from_slice(&ARGON2_PASSES.to_le_bytes());
    record.extend_from_slice(&ARGON2_PARALLELISM.to_le_bytes());
    record.extend_from_slice(&salt);
    record.extend_from_slice(&nonce);

    let pin_key = key_from_pin(
        pin,
        &salt,
        ARGON2_MEMORY_IN_KIBIBYTES,
        ARGON2_PASSES,
        ARGON2_PARALLELISM,
    )?;
    // NB: The header is authenticated with the key, so a record with other parameters does not open.
    let wrapped_key = aes_gcm_cipher(true, &pin_key, &vault_key, &nonce, &record, TAG_LENGTH).ok()?;
    record.extend_from_slice(&wrapped_key);
    Some((record, vault_key))
}

/// The key of the vault of the record, when the PIN is the one of the vault.
pub fn open(record: &[u8], pin: &[u8]) -> Result<Secret, OpenError> {
    if record.len() != RECORD_LENGTH || record[0] != VERSION {
        return Err(OpenError::Malformed);
    }
    let (header, wrapped_key) = record.split_at(RECORD_HEADER_LENGTH);
    let number_at = |offset: usize| {
        u32::from_le_bytes([
            header[offset],
            header[offset + 1],
            header[offset + 2],
            header[offset + 3],
        ])
    };
    let (memory, passes, parallelism) = (number_at(1), number_at(5), number_at(9));
    if memory > ARGON2_MOST_MEMORY_IN_KIBIBYTES || passes > ARGON2_MOST_PASSES || parallelism > ARGON2_MOST_PARALLELISM
    {
        return Err(OpenError::Malformed);
    }
    let salt = &header[13..13 + SALT_LENGTH];
    let nonce = &header[13 + SALT_LENGTH..];

    let pin_key = key_from_pin(pin, salt, memory, passes, parallelism).ok_or(OpenError::Malformed)?;
    // NB: The tag does not fit for another PIN. It also does not fit for a record that was changed, which the code
    //     cannot tell from a wrong PIN.
    aes_gcm_cipher(false, &pin_key, wrapped_key, nonce, header, TAG_LENGTH)
        .map(Secret::new)
        .map_err(|_| OpenError::WrongPin)
}

/// The private key of a credential as the platform keeps it, encrypted with the key of the vault.
pub fn seal(vault_key: &[u8], credential_id: &[u8], private_key: &[u8]) -> Option<Vec<u8>> {
    let nonce = random_bytes::<NONCE_LENGTH>()?;
    let mut sealed = Vec::with_capacity(SEALED_HEADER_LENGTH + private_key.len() + TAG_LENGTH);
    sealed.push(VERSION);
    sealed.extend_from_slice(&nonce);
    // NB: A sealed key is bound to its credential, so it does not open as the key of another one.
    let ciphertext = aes_gcm_cipher(true, vault_key, private_key, &nonce, credential_id, TAG_LENGTH).ok()?;
    sealed.extend_from_slice(&ciphertext);
    Some(sealed)
}

/// The private key of the credential, from what `seal()` made of it.
pub fn unseal(vault_key: &[u8], credential_id: &[u8], sealed: &[u8]) -> Option<Secret> {
    if sealed.len() < SEALED_HEADER_LENGTH + TAG_LENGTH || sealed[0] != VERSION {
        return None;
    }
    let (header, ciphertext) = sealed.split_at(SEALED_HEADER_LENGTH);
    aes_gcm_cipher(false, vault_key, ciphertext, &header[1..], credential_id, TAG_LENGTH)
        .ok()
        .map(Secret::new)
}

#[repr(u8)]
pub enum FfiVaultOpenResult {
    Opened,
    WrongPin,
    Malformed,
}

/// Gets bytes that live for the call.
pub type FfiTakeBytes = unsafe extern "C" fn(context: *mut c_void, bytes: FfiBytes);

/// Makes a vault that the PIN opens, and gives its record and its key. Whether that worked.
///
/// # Safety
/// `pin` is valid as `FfiBytes::as_slice()` says, and the functions take `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_passkey_vault_create(
    pin: FfiBytes,
    context: *mut c_void,
    take_record: FfiTakeBytes,
    take_key: FfiTakeBytes,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller says so.
        let Some((record, key)) = create(unsafe { pin.as_slice() }) else {
            return false;
        };
        // SAFETY: The caller says that the functions take the context.
        unsafe {
            take_record(context, FfiBytes::from_slice(&record));
            take_key(context, FfiBytes::from_slice(&key));
        }
        true
    })
}

/// Opens the vault of the record with the PIN, and gives its key when the PIN is the one of the vault.
///
/// # Safety
/// `record` and `pin` are valid as `FfiBytes::as_slice()` says, and `take_key` takes `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_passkey_vault_open(
    record: FfiBytes,
    pin: FfiBytes,
    context: *mut c_void,
    take_key: FfiTakeBytes,
) -> FfiVaultOpenResult {
    abort_on_panic(|| {
        // SAFETY: The caller says so.
        match open(unsafe { record.as_slice() }, unsafe { pin.as_slice() }) {
            Ok(key) => {
                // SAFETY: The caller says that the function takes the context.
                unsafe { take_key(context, FfiBytes::from_slice(&key)) };
                FfiVaultOpenResult::Opened
            }
            Err(OpenError::WrongPin) => FfiVaultOpenResult::WrongPin,
            Err(OpenError::Malformed) => FfiVaultOpenResult::Malformed,
        }
    })
}

/// Encrypts the private key of the credential with the key of the vault, and gives the result. Whether that worked.
///
/// # Safety
/// The bytes are valid as `FfiBytes::as_slice()` says, and `take_sealed` takes `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_passkey_vault_seal(
    vault_key: FfiBytes,
    credential_id: FfiBytes,
    private_key: FfiBytes,
    context: *mut c_void,
    take_sealed: FfiTakeBytes,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller says so.
        let sealed = unsafe { seal(vault_key.as_slice(), credential_id.as_slice(), private_key.as_slice()) };
        let Some(sealed) = sealed else {
            return false;
        };
        // SAFETY: The caller says that the function takes the context.
        unsafe { take_sealed(context, FfiBytes::from_slice(&sealed)) };
        true
    })
}

/// Decrypts what `webview_passkey_vault_seal()` gave for the credential, and gives the private key. Whether that
/// worked.
///
/// # Safety
/// The bytes are valid as `FfiBytes::as_slice()` says, and `take_private_key` takes `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_passkey_vault_unseal(
    vault_key: FfiBytes,
    credential_id: FfiBytes,
    sealed: FfiBytes,
    context: *mut c_void,
    take_private_key: FfiTakeBytes,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller says so.
        let private_key = unsafe { unseal(vault_key.as_slice(), credential_id.as_slice(), sealed.as_slice()) };
        let Some(private_key) = private_key else {
            return false;
        };
        // SAFETY: The caller says that the function takes the context.
        unsafe { take_private_key(context, FfiBytes::from_slice(&private_key)) };
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pin_of_a_vault_opens_it_and_no_other_pin_does() {
        let (record, key) = create(b"correct horse").unwrap();
        assert_eq!(record.len(), RECORD_LENGTH);
        assert_eq!(&*open(&record, b"correct horse").unwrap(), &*key);
        assert_eq!(open(&record, b"correct horsf").err(), Some(OpenError::WrongPin));
        assert_eq!(open(&record, b"").err(), Some(OpenError::WrongPin));
    }

    #[test]
    fn two_vaults_of_one_pin_have_different_keys() {
        let (first_record, first_key) = create(b"123456").unwrap();
        let (second_record, second_key) = create(b"123456").unwrap();
        assert_ne!(first_record, second_record);
        assert_ne!(&*first_key, &*second_key);
    }

    #[test]
    fn a_record_that_this_code_did_not_make_does_not_open() {
        let (record, _) = create(b"123456").unwrap();
        assert_eq!(open(&[], b"123456").err(), Some(OpenError::Malformed));
        assert_eq!(open(&record[1..], b"123456").err(), Some(OpenError::Malformed));
        let mut other_version = record.clone();
        other_version[0] = VERSION + 1;
        assert_eq!(open(&other_version, b"123456").err(), Some(OpenError::Malformed));
        // NB: A record that asks for too much memory is not tried.
        let mut greedy = record.clone();
        greedy[1..5].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(open(&greedy, b"123456").err(), Some(OpenError::Malformed));
        // NB: Other parameters, or another wrapped key, look like a wrong PIN.
        let mut fewer_passes = record.clone();
        fewer_passes[5] = 1;
        assert_eq!(open(&fewer_passes, b"123456").err(), Some(OpenError::WrongPin));
        let mut changed = record;
        *changed.last_mut().unwrap() ^= 1;
        assert_eq!(open(&changed, b"123456").err(), Some(OpenError::WrongPin));
    }

    #[test]
    fn a_sealed_key_opens_for_its_vault_and_its_credential_only() {
        let key = [7; KEY_LENGTH];
        let sealed = seal(&key, b"credential", b"private key").unwrap();
        assert_ne!(seal(&key, b"credential", b"private key").unwrap(), sealed);
        assert!(!sealed.windows(11).any(|window| window == b"private key"));
        assert_eq!(&*unseal(&key, b"credential", &sealed).unwrap(), b"private key");
        assert!(unseal(&[8; KEY_LENGTH], b"credential", &sealed).is_none());
        assert!(unseal(&key, b"another credential", &sealed).is_none());
        assert!(unseal(&key, b"credential", &sealed[..sealed.len() - 1]).is_none());
        assert!(unseal(&key, b"credential", b"private key").is_none());
        assert!(unseal(&key, b"credential", &[]).is_none());
    }
}
