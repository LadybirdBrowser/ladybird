/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::cbor::{self, Value};
use libcrypto_rust::{ShaHashKind, sha_digest, verify_xpi_ecdsa_signature};

const MAX_HEADER: usize = 64 * 1024;
const MAX_CERTIFICATE: usize = 16 * 1024;
const MAX_ISSUERS: usize = 8;
const MAX_SIGNATURES: usize = 4;

pub(super) struct SignedManifest {
    protected: Vec<u8>,
    issuers: Vec<Vec<u8>>,
    signatures: Vec<Signature>,
}

struct Signature {
    protected: Vec<u8>,
    hash: ShaHashKind,
    certificate: Vec<u8>,
    signature: Vec<u8>,
}

fn protected_map(bytes: &[u8], size: usize) -> Option<Value> {
    if bytes.len() > MAX_HEADER {
        return None;
    }
    let map = cbor::decode_exact(bytes, None, 3 + MAX_ISSUERS)?;
    match &map {
        Value::Map(entries) if entries.len() == size => Some(map),
        _ => None,
    }
}

fn certificate(value: &Value) -> Option<Vec<u8>> {
    let bytes = value.as_bytes()?;
    (1..=MAX_CERTIFICATE).contains(&bytes.len()).then(|| bytes.to_vec())
}

impl Signature {
    fn parse(value: &Value) -> Option<Self> {
        let [
            Value::Bytes(protected),
            Value::Map(unprotected),
            Value::Bytes(signature),
        ] = value.as_array()?
        else {
            return None;
        };
        if !unprotected.is_empty() || !matches!(signature.len(), 64 | 96 | 132) {
            return None;
        }
        let header = protected_map(protected, 2)?;
        let hash = match header.get(1)?.as_integer()? {
            -7 => ShaHashKind::Sha256,
            -35 => ShaHashKind::Sha384,
            -36 => ShaHashKind::Sha512,
            _ => return None,
        };
        Some(Self {
            protected: protected.clone(),
            hash,
            certificate: certificate(header.get(4)?)?,
            signature: signature.clone(),
        })
    }
}

impl SignedManifest {
    pub(super) fn parse(bytes: &[u8]) -> Option<Self> {
        let message = cbor::decode_exact(bytes, Some(98), 5 + 4 * MAX_SIGNATURES)?;
        let [
            Value::Bytes(protected),
            Value::Map(unprotected),
            Value::Null,
            Value::Array(signatures),
        ] = message.as_array()?
        else {
            return None;
        };
        if !unprotected.is_empty() || !(1..=MAX_SIGNATURES).contains(&signatures.len()) {
            return None;
        }
        let header = protected_map(protected, 1)?;
        let issuers = header.get(4)?.as_array()?;
        if issuers.len() > MAX_ISSUERS {
            return None;
        }
        Some(Self {
            protected: protected.clone(),
            issuers: issuers.iter().map(certificate).collect::<Option<_>>()?,
            signatures: signatures.iter().map(Signature::parse).collect::<Option<_>>()?,
        })
    }

    pub(super) fn verify(&self, manifest: &[u8], signer: &str, root: &[u8], issuers: &[&[u8]]) -> Option<()> {
        let mut chain = issuers.to_vec();
        chain.extend(self.issuers.iter().map(Vec::as_slice));
        for signature in &self.signatures {
            let mut input = Vec::with_capacity(self.protected.len() + signature.protected.len() + manifest.len() + 32);
            input.extend_from_slice(b"\x85\x69Signature");
            cbor::encode_bytes_into(&mut input, &self.protected);
            cbor::encode_bytes_into(&mut input, &signature.protected);
            // https://www.rfc-editor.org/rfc/rfc9052#section-4.4
            // AD-HOC: RFC 9052 defaults external_aad to an empty byte string, but AMO signs a CBOR null in its place.
            input.push(0xf6);
            cbor::encode_bytes_into(&mut input, manifest);
            let digest = sha_digest(signature.hash, &input).ok()?;
            let name =
                verify_xpi_ecdsa_signature(&signature.signature, &digest, &signature.certificate, root, &chain).ok()?;
            if name != signer {
                return None;
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_protected_headers_are_rejected_even_with_small_certificates() {
        let issuers = Value::Array(vec![Value::Bytes(vec![1; 16 * 1024]); 4]);
        let header = cbor::encode(&Value::Map(vec![(Value::Integer(4), issuers)]));
        assert!(protected_map(&header, 1).is_none());
    }

    #[test]
    fn decode_only_complete_detached_signatures() {
        let body = Value::Bytes(vec![0xa1, 4, 0x80]);
        let header = Value::Bytes(vec![0xa2, 4, 0x41, 1, 1, 0x26]);
        let empty = Value::Map(vec![]);
        let signature = Value::Array(vec![header, empty.clone(), Value::Bytes(vec![0; 64])]);
        let message = |body: Value, payload: Value, signatures: Vec<Value>| {
            let mut bytes = vec![0xd8, 98];
            bytes.extend(cbor::encode(&Value::Array(vec![
                body,
                empty.clone(),
                payload,
                Value::Array(signatures),
            ])));
            bytes
        };
        let valid = message(body.clone(), Value::Null, vec![signature.clone()]);
        assert!(SignedManifest::parse(&valid).is_some());
        for end in 0..valid.len() {
            assert!(SignedManifest::parse(&valid[..end]).is_none());
        }
        assert!(SignedManifest::parse(&valid[2..]).is_none());
        assert!(SignedManifest::parse(&message(body.clone(), Value::Null, vec![])).is_none());
        assert!(SignedManifest::parse(&message(body.clone(), Value::Null, vec![signature.clone(); 5])).is_none());
        assert!(SignedManifest::parse(&message(body, Value::Bytes(vec![]), vec![signature.clone()])).is_none());
        for invalid in [
            vec![0xa1, 4, 0x80, 0],
            vec![0xa1, 4, 0x9f, 0xff],
            vec![0xa2, 4, 0x80, 4, 0x80],
            vec![0xa1, 4, 0x89, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40],
        ] {
            assert!(
                SignedManifest::parse(&message(Value::Bytes(invalid), Value::Null, vec![signature.clone()])).is_none()
            );
        }
    }
}
