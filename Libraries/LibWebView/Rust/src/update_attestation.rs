/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A release signs an attestation of each AppImage, which gives the name and the SHA-256 of the file. It is a Sigstore
//! bundle around an in-toto statement.
//! https://github.com/sigstore/protobuf-specs/blob/main/protos/sigstore_bundle.proto
//! https://github.com/in-toto/attestation/blob/main/spec/v1/statement.md

use ak::{Base64Alphabet, LastChunkHandling, Utf16StringUnits, decode_base64};
use libcrypto_rust::{
    EcCurve, KeyHandle, KeyMaterial, ShaHashKind, ec_verify_der, parse_subject_public_key_info, sha_digest,
};
use serde_json::Value;

use crate::system_description::{Architecture, InstallMethod};

const PAYLOAD_TYPE: &str = "application/vnd.in-toto+json";

fn base64_bytes(encoded: &str) -> Option<Vec<u8>> {
    let units = encoded
        .is_ascii()
        .then_some(Utf16StringUnits::Ascii(encoded.as_bytes()))?;
    let result = decode_base64(units, Base64Alphabet::Base64, LastChunkHandling::Strict, None);
    result.error.is_none().then_some(result.bytes)
}

fn parse_public_key(encoded: &str) -> Option<KeyHandle> {
    let (key_info, takes_all_bytes) = parse_subject_public_key_info(&base64_bytes(encoded)?).ok()?;
    if !takes_all_bytes || key_info.named_curve() != Some(EcCurve::P256) {
        return None;
    }
    match key_info.into_material() {
        KeyMaterial::Key(key) => Some(key),
        _ => None,
    }
}

/// The signature is of this encoding of the payload.
/// https://github.com/secure-systems-lab/dsse/blob/master/protocol.md
fn pre_authentication_encoding(payload: &[u8]) -> Vec<u8> {
    let mut encoding = format!("DSSEv1 {} {PAYLOAD_TYPE} {} ", PAYLOAD_TYPE.len(), payload.len()).into_bytes();
    encoding.extend_from_slice(payload);
    encoding
}

/// The statement in the bundle, if the key signed it.
fn signed_statement(bundle: &[u8], public_key: &KeyHandle) -> Result<Value, &'static str> {
    const INVALID: &str = "The attestation is not a Sigstore bundle of an in-toto statement";

    let bundle: Value = serde_json::from_slice(bundle).map_err(|_| INVALID)?;
    let envelope = &bundle["dsseEnvelope"];
    if envelope["payloadType"] != PAYLOAD_TYPE {
        return Err(INVALID);
    }
    let payload = envelope["payload"].as_str().and_then(base64_bytes).ok_or(INVALID)?;
    let signatures = envelope["signatures"].as_array().ok_or(INVALID)?;
    let digest = sha_digest(ShaHashKind::Sha256, &pre_authentication_encoding(&payload))
        .map_err(|_| "The attestation could not be hashed")?;

    let is_signed = signatures
        .iter()
        .filter_map(|signature| base64_bytes(signature["sig"].as_str()?))
        .any(|signature| ec_verify_der(public_key, &digest, &signature).unwrap_or(false));
    if !is_signed {
        return Err("The attestation has no signature of the key that Ladybird knows");
    }
    serde_json::from_slice(&payload).map_err(|_| INVALID)
}

fn check_attestation(bundle: &[u8], public_key: &str, name: &str, sha256: &str) -> Result<(), &'static str> {
    let public_key = parse_public_key(public_key).ok_or("The public key for attestations is not a P-256 key")?;
    let statement = signed_statement(bundle, &public_key)?;
    let is_about_file = |subject: &Value| {
        let digest = subject["digest"]["sha256"].as_str();
        subject["name"] == name && digest.is_some_and(|digest| digest.eq_ignore_ascii_case(sha256))
    };
    if !statement["subject"]
        .as_array()
        .is_some_and(|subjects| subjects.iter().any(is_about_file))
    {
        return Err("The attestation is of another file");
    }
    Ok(())
}

/// The name holds the version, so the attestation of another release does not pass for this one.
pub fn check_appimage_attestation(
    bundle: &[u8],
    public_key: &str,
    version: &str,
    sha256: &str,
) -> Result<(), &'static str> {
    let architecture = InstallMethod::AppImage
        .traits()
        .architecture_name(Architecture::current())
        .ok_or("There are no AppImages for this architecture")?;
    let name = format!("ladybird-{version}-Linux-{architecture}.AppImage");
    check_attestation(bundle, public_key, &name, sha256)
}

#[cfg(test)]
mod tests;
