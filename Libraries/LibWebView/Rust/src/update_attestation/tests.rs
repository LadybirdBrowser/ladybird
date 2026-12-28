/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::encode_base64;

use super::*;

const BUNDLE: &str = include_str!("testdata/ladybird-2026.52.1-Linux-x86_64.AppImage.sigstore.json");
const PUBLIC_KEY: &str = "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAERzejaRKImZCpzlASDV0p2pQaZwXwp9349G1N6AMPKujD2NsFtd3t3RoKe5iEQd9w+4QcakMw2mtzlpb4zTZO2g==";
const OTHER_PUBLIC_KEY: &str = "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEr1ghY/SsZ+rgurMqu45nfirBfbGmLzjngex8p8gkqbeZrhhT79kbUIr5ByuxTNL91AayFqLdNOSPZMgFPkkAaA==";
const NAME: &str = "ladybird-2026.52.1-Linux-x86_64.AppImage";
const SHA256: &str = "5a81f1be907f5d24a3ed45a74035891f821ff0c25d998fc7e76526a11ca59ad6";

fn with_changed_payload(from: &str, to: &str) -> String {
    let mut bundle: Value = serde_json::from_str(BUNDLE).unwrap();
    let payload = &mut bundle["dsseEnvelope"]["payload"];
    let statement = String::from_utf8(base64_bytes(payload.as_str().unwrap()).unwrap()).unwrap();
    assert!(statement.contains(from));
    let statement = statement.replace(from, to);
    let encoded = encode_base64(statement.as_bytes(), Base64Alphabet::Base64, false);
    *payload = String::from_utf16_lossy(&encoded.to_utf16()).into();
    bundle.to_string()
}

#[test]
fn the_attestation_of_a_release_proves_its_file() {
    let check = |name: &str, sha256: &str| check_attestation(BUNDLE.as_bytes(), PUBLIC_KEY, name, sha256);
    assert_eq!(check(NAME, SHA256), Ok(()));
    assert_eq!(check(NAME, &SHA256.to_ascii_uppercase()), Ok(()));
    assert!(check("ladybird-2026.52.2-Linux-x86_64.AppImage", SHA256).is_err());
    assert!(check("ladybird-2026.52.1-Linux-aarch64.AppImage", SHA256).is_err());
    assert!(check(NAME, &SHA256.replace('5', "6")).is_err());
}

#[test]
fn a_changed_attestation_proves_nothing() {
    let other_sha256 = SHA256.replace('5', "6");
    let bundle = with_changed_payload(SHA256, &other_sha256);
    assert!(check_attestation(bundle.as_bytes(), PUBLIC_KEY, NAME, &other_sha256).is_err());

    let bundle = with_changed_payload("2026.52.1", "2026.52.2");
    let name = NAME.replace("2026.52.1", "2026.52.2");
    assert!(check_attestation(bundle.as_bytes(), PUBLIC_KEY, &name, SHA256).is_err());
}

#[test]
fn only_the_known_key_signs_attestations() {
    assert!(parse_public_key(OTHER_PUBLIC_KEY).is_some());
    assert!(check_attestation(BUNDLE.as_bytes(), OTHER_PUBLIC_KEY, NAME, SHA256).is_err());
    assert!(check_attestation(BUNDLE.as_bytes(), "", NAME, SHA256).is_err());
}

#[test]
fn a_file_that_is_no_attestation_proves_nothing() {
    let bundle_of_text = BUNDLE.replace("application/vnd.in-toto+json", "text/plain");
    for bundle in [
        "",
        "[]",
        "{}",
        r#"{ "dsseEnvelope": { "payloadType": "application/vnd.in-toto+json", "payload": "e30=", "signatures": [] } }"#,
        &bundle_of_text,
        &BUNDLE[..BUNDLE.len() / 2],
    ] {
        assert!(check_attestation(bundle.as_bytes(), PUBLIC_KEY, NAME, SHA256).is_err());
    }
}
