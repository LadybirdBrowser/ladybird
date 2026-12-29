/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Mozilla's detached PKCS#7 XPI signature covers mozilla.sf, which authenticates manifest.mf,
//! which in turn authenticates the uncompressed bytes of every other file (including COSE metadata).
//! https://github.com/mozilla-services/autograph/blob/main/signer/xpi/README.md

mod cose;

use std::collections::{HashMap, HashSet};

use ak::{Base64Alphabet, encode_base64};
use libcrypto_rust::{ShaHashKind, XpiDigest, sha_digest, verify_detached_xpi_signature};

use super::manifest;
use super::registry::LoadError;
use super::zip_archive::ZipArchive;

// DER from https://github.com/mozilla-firefox/firefox/blob/main/security/manager/ssl/addons-public.pem
const ROOT: &[u8] = include_bytes!("addons-public.der");
const ISSUERS: &[&[u8]] = &[
    include_bytes!("addons-public-intermediate.der"),
    include_bytes!("addons-public-2018-intermediate.der"),
];
const COSE_SIGNATURE: &str = "META-INF/cose.sig";
const COSE_MANIFEST: &str = "META-INF/cose.manifest";
const MAX_SIGNATURE: u64 = 256 * 1024;
const MAX_MANIFEST: u64 = 32 * 1024 * 1024;
const SIGNATURE: &str = "META-INF/mozilla.rsa";
const SIGNED_FILE: &str = "META-INF/mozilla.sf";
const MANIFEST: &str = "META-INF/manifest.mf";

struct CoseFiles {
    signature: cose::SignedManifest,
    signature_bytes: Vec<u8>,
    manifest: Vec<u8>,
}

fn to_base64(bytes: &[u8]) -> String {
    String::from_utf16_lossy(&encode_base64(bytes, Base64Alphabet::Base64, false).to_utf16())
}

pub(super) fn digest(bytes: &[u8]) -> Result<String, LoadError> {
    sha_digest(ShaHashKind::Sha256, bytes)
        .map(|hash| to_base64(&hash))
        .map_err(|_| LoadError::InvalidSignature)
}

// A partial signature must never turn into an unsigned package that the user can approve.
pub(super) fn verify<'a>(
    archive: &ZipArchive,
    declared_id: Option<&str>,
    known_ids: impl Iterator<Item = &'a str>,
) -> Result<Option<String>, LoadError> {
    #[cfg(test)]
    let root = TEST_TRUST_ANCHOR.get();
    #[cfg(not(test))]
    let root = ROOT;
    verify_with_root(archive, declared_id, root, ISSUERS, known_ids)
}

fn verify_with_root<'a>(
    archive: &ZipArchive,
    declared_id: Option<&str>,
    root: &[u8],
    issuers: &[&[u8]],
    known_ids: impl Iterator<Item = &'a str>,
) -> Result<Option<String>, LoadError> {
    let mut signed = false;
    let mut has_cose = false;
    for name in archive.file_names() {
        if name.eq_ignore_ascii_case(COSE_SIGNATURE) || name.eq_ignore_ascii_case(COSE_MANIFEST) {
            if !matches!(name, COSE_SIGNATURE | COSE_MANIFEST) {
                return Err(LoadError::InvalidSignature);
            }
            has_cose = true;
        } else if [SIGNATURE, SIGNED_FILE, MANIFEST]
            .iter()
            .any(|file| name.eq_ignore_ascii_case(file))
        {
            signed = true;
        }
    }
    if !signed && !has_cose {
        return Ok(None);
    }
    let read = |name: &str, limit| {
        if archive.file_length(name).is_none_or(|size| size > limit) {
            return Err(LoadError::InvalidSignature);
        }
        archive
            .read(name)
            .and_then(Result::ok)
            .ok_or(LoadError::InvalidSignature)
    };
    let cose = if has_cose {
        let signature_bytes = read(COSE_SIGNATURE, MAX_SIGNATURE)?;
        let signature = cose::SignedManifest::parse(&signature_bytes).ok_or(LoadError::InvalidSignature)?;
        Some(CoseFiles {
            signature,
            signature_bytes,
            manifest: read(COSE_MANIFEST, MAX_MANIFEST)?,
        })
    } else {
        None
    };
    let signature = read(SIGNATURE, MAX_SIGNATURE)?;
    let signed_file = read(SIGNED_FILE, 4096)?;
    let (signer, algorithm) = verify_detached_xpi_signature(&signature, &signed_file, root, issuers)
        .map_err(|_| LoadError::InvalidSignature)?;
    if matches!(algorithm, XpiDigest::Sha1) && cose.is_none() {
        return Err(LoadError::InvalidSignature);
    }
    let id = signer_id(&signer, declared_id, known_ids)?;
    let manifest = read(MANIFEST, MAX_MANIFEST)?;
    let signed_file = str::from_utf8(&signed_file).map_err(|_| LoadError::InvalidSignature)?;
    let manifest_field = match algorithm {
        XpiDigest::Sha1 => "SHA1-Digest-Manifest: ",
        XpiDigest::Sha256 => "SHA256-Digest-Manifest: ",
    };
    if signed_file.lines().next() != Some("Signature-Version: 1.0")
        || field(signed_file, manifest_field) != Some(manifest_digest(algorithm, &manifest)?.as_str())
    {
        return Err(LoadError::InvalidSignature);
    }
    let mut cose_digests =
        verify_jar_manifest(archive, &manifest, algorithm, cose.as_ref()).ok_or(LoadError::InvalidSignature)?;
    if let Some(cose) = cose {
        cose.signature
            .verify(&cose.manifest, &signer, root, issuers)
            .ok_or(LoadError::InvalidSignature)?;
        verify_manifest_entries(&cose.manifest, XpiDigest::Sha256, |name, expected| {
            (cose_digests.remove(name)? == expected).then_some(())
        })
        .ok_or(LoadError::InvalidSignature)?;
        if !cose_digests.is_empty() {
            return Err(LoadError::InvalidSignature);
        }
    }
    Ok(Some(id))
}

// Autograph uses the lowercase hex SHA-256 for IDs too long for an X.509 common name.
// Only an existing ID can identify an update that omits its long ID from the manifest.
fn signer_id<'a>(
    signer: &str,
    declared_id: Option<&str>,
    known_ids: impl Iterator<Item = &'a str>,
) -> Result<String, LoadError> {
    let valid = |id: &str| manifest::is_valid_extension_id(id) && !id.ends_with(manifest::UNDECLARED_ID_SUFFIX);
    let matches_hash = |id: &str| -> Result<bool, LoadError> {
        if id.len() <= 64 || signer.len() != 64 {
            return Ok(false);
        }
        let hash = sha_digest(ShaHashKind::Sha256, id.as_bytes()).map_err(|_| LoadError::InvalidSignature)?;
        Ok(signer == hash.iter().map(|byte| format!("{byte:02x}")).collect::<String>())
    };
    if let Some(id) = declared_id {
        if valid(id) && ((id.len() <= 64 && signer == id) || matches_hash(id)?) {
            return Ok(id.to_owned());
        }
    } else if signer.len() <= 64 && valid(signer) {
        return Ok(signer.to_owned());
    } else {
        for id in known_ids {
            if matches_hash(id)? && valid(id) {
                return Ok(id.to_owned());
            }
        }
    }
    Err(LoadError::InvalidSignature)
}

fn manifest_digest(algorithm: XpiDigest, bytes: &[u8]) -> Result<String, LoadError> {
    match algorithm {
        XpiDigest::Sha1 => sha_digest(ShaHashKind::Sha1, bytes)
            .map(|hash| to_base64(&hash))
            .map_err(|_| LoadError::InvalidSignature),
        XpiDigest::Sha256 => digest(bytes),
    }
}

fn verify_jar_manifest<'a>(
    archive: &'a ZipArchive,
    manifest: &[u8],
    algorithm: XpiDigest,
    cose: Option<&CoseFiles>,
) -> Option<HashMap<&'a str, String>> {
    let mut remaining: HashSet<_> = archive
        .file_names()
        .filter(|name| !matches!(*name, SIGNATURE | SIGNED_FILE | MANIFEST))
        .collect();
    let mut cose_digests = HashMap::new();
    verify_manifest_entries(manifest, algorithm, |name, expected| {
        let name = remaining.take(name)?;
        let contents = match name {
            COSE_SIGNATURE => &cose?.signature_bytes,
            COSE_MANIFEST => &cose?.manifest,
            _ => &archive.read(name)?.ok()?,
        };
        let actual = manifest_digest(algorithm, contents).ok()?;
        if actual != expected {
            return None;
        }
        // OPTIMIZATION: The COSE manifest covers the same files except the COSE metadata. Keep each file's
        //               SHA-256 digest so we can check both manifests with one ZIP read, even when the JAR uses SHA-1.
        if cose.is_some() && !matches!(name, COSE_SIGNATURE | COSE_MANIFEST) {
            let sha256 = match algorithm {
                XpiDigest::Sha256 => actual,
                XpiDigest::Sha1 => digest(contents).ok()?,
            };
            cose_digests.insert(name, sha256);
        }
        Some(())
    })?;
    remaining.is_empty().then_some(cose_digests)
}

fn verify_manifest_entries(
    manifest: &[u8],
    algorithm: XpiDigest,
    mut verify_entry: impl FnMut(&str, &str) -> Option<()>,
) -> Option<()> {
    let digest_field = match algorithm {
        XpiDigest::Sha1 => "SHA1-Digest: ",
        XpiDigest::Sha256 => "SHA256-Digest: ",
    };
    // JAR names can wrap in the middle of a UTF-8 character. Unfold before decoding.
    let mut unfolded = Vec::with_capacity(manifest.len());
    for line in manifest.split(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if let Some(rest) = line.strip_prefix(b" ") {
            unfolded.extend_from_slice(rest);
        } else {
            if !unfolded.is_empty() {
                unfolded.push(b'\n');
            }
            unfolded.extend_from_slice(line);
        }
    }
    let mut sections = str::from_utf8(&unfolded).ok()?.trim_end_matches('\n').split("\n\n");
    if sections.next()? != "Manifest-Version: 1.0" {
        return None;
    }
    for section in sections {
        verify_entry(field(section, "Name: ")?, field(section, digest_field)?)?;
    }
    Some(())
}

fn field<'a>(section: &'a str, prefix: &str) -> Option<&'a str> {
    let mut values = section.lines().filter_map(|line| line.strip_prefix(prefix));
    let value = values.next()?;
    values.next().is_none().then_some(value)
}

#[cfg(test)]
thread_local! {
    static TEST_TRUST_ANCHOR: std::cell::Cell<&'static [u8]> = const { std::cell::Cell::new(ROOT) };
}

#[cfg(test)]
pub(super) fn with_test_root(test: impl FnOnce()) {
    let old = TEST_TRUST_ANCHOR.replace(include_bytes!("testdata/root.der"));
    test();
    TEST_TRUST_ANCHOR.set(old);
}

#[cfg(test)]
mod tests {
    use super::super::zip_archive::tests::{TestEntry, archive_of};
    use super::*;

    // A detached SHA-256 signature by test@example.com, issued by a private test CA.
    // The leaf expired in 2021 and uses a BMPString common name. The CA is valid until 2120.
    // The test XPI has a folded manifest entry and no declared extension ID.
    const TEST_ROOT: &[u8] = include_bytes!("testdata/root.der");
    const PACKAGE: &[u8] = include_bytes!("testdata/signed.xpi");

    #[test]
    fn a_hashed_signer_needs_a_matching_declared_or_known_long_id() {
        let id = "a".repeat(65) + "@example.com";
        let hash = sha_digest(ShaHashKind::Sha256, id.as_bytes()).unwrap();
        let signer = hash.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        let known = [id.as_str()];
        assert_eq!(signer_id(&signer, None, known.into_iter()), Ok(id.clone()));
        assert_eq!(signer_id(&signer, Some(&id), std::iter::empty()), Ok(id.clone()));
        assert!(signer_id(&signer, Some("another@example.com"), known.into_iter()).is_err());
        assert!(signer_id(&signer, None, std::iter::empty()).is_err());
    }

    #[test]
    fn only_the_trusted_signer_can_supply_the_id() {
        let archive = ZipArchive::new(PACKAGE.to_vec()).unwrap();
        assert_eq!(
            verify(&archive, None, std::iter::empty()),
            Err(LoadError::InvalidSignature)
        );
        // Same CA key and subject, but with an expired trust anchor.
        assert_eq!(
            verify_with_root(
                &archive,
                None,
                include_bytes!("testdata/expired-root.der"),
                &[],
                std::iter::empty()
            ),
            Err(LoadError::InvalidSignature)
        );
        for declared in [None, Some("test@example.com")] {
            assert_eq!(
                verify_with_root(&archive, declared, TEST_ROOT, &[], std::iter::empty())
                    .unwrap()
                    .as_deref(),
                Some("test@example.com")
            );
        }
        assert_eq!(
            verify_with_root(&archive, Some("other@example.com"), TEST_ROOT, &[], std::iter::empty()),
            Err(LoadError::InvalidSignature)
        );
    }

    #[test]
    fn every_file_must_be_authenticated() {
        let archive = ZipArchive::new(PACKAGE.to_vec()).unwrap();
        let check = |entries: &[TestEntry]| {
            let modified = ZipArchive::new(archive_of(entries)).unwrap();
            assert_eq!(
                verify_with_root(&modified, None, TEST_ROOT, &[], std::iter::empty()),
                Err(LoadError::InvalidSignature)
            );
        };
        let mut entries: Vec<_> = archive
            .file_names()
            .map(|name| TestEntry::new(name, &archive.read(name).unwrap().unwrap(), true))
            .collect();
        for index in 0..entries.len() {
            let mut entry = entries.remove(index);
            check(&entries);
            entry.contents[0] ^= 1;
            entries.insert(index, entry);
            check(&entries);
            entries[index].contents[0] ^= 1;
        }
        entries.push(TestEntry::new("extra.js", b"unexpected", false));
        check(&entries);
    }

    const COSE_ROOT: &[u8] = include_bytes!("testdata/cose/root.der");
    const REPLACEMENT: &[u8] = include_bytes!("testdata/cose/issuer.der");

    const INVALID: Result<Option<String>, LoadError> = Err(LoadError::InvalidSignature);

    macro_rules! check_package {
        ($test:ident, $package:literal, $expected:expr) => {
            #[test]
            fn $test() {
                let archive =
                    ZipArchive::new(include_bytes!(concat!("testdata/cose/", $package, ".xpi")).to_vec()).unwrap();
                assert_eq!(
                    verify_with_root(&archive, None, COSE_ROOT, &[], std::iter::empty()),
                    $expected
                );
            }
        };
    }

    check_package!(sha1_with_cose, "sha1-valid", Ok(Some("test@example.com".to_owned())));
    check_package!(
        sha1_ignores_unselected_sha256_fields,
        "sha1-wrong-sha256",
        Ok(Some("test@example.com".to_owned()))
    );
    check_package!(
        all_three_ecdsa_algorithms,
        "sha256-multiple",
        Ok(Some("test@example.com".to_owned()))
    );
    check_package!(sha1_alone, "sha1-alone", INVALID);
    check_package!(sha1_requires_valid_cose, "sha1-bad-cose", INVALID);
    check_package!(sha1_checks_sf, "sha1-bad-sf", INVALID);
    check_package!(sha1_checks_entries, "sha1-bad-entry", INVALID);
    check_package!(sha256_checks_cose, "sha256-bad-cose", INVALID);
    check_package!(every_cose_signature_must_verify, "sha256-bad-second", INVALID);
    check_package!(invalid_pkcs7, "sha256-bad-cms", INVALID);
    check_package!(missing_pkcs7, "sha256-no-cms", INVALID);
    check_package!(missing_cose_manifest, "sha256-sig-only", INVALID);
    check_package!(missing_cose_signature, "sha256-manifest-only", INVALID);
    check_package!(unsigned_cose_entry, "sha256-missing", INVALID);
    check_package!(unknown_cose_entry, "sha256-extra", INVALID);
    check_package!(wrong_cose_digest, "sha256-digest", INVALID);
    check_package!(different_signers, "sha256-different-id", INVALID);
    check_package!(untrusted_cose_issuer, "sha256-untrusted", INVALID);
    check_package!(unsupported_algorithm, "sha256-algorithm", INVALID);
    check_package!(malformed_cbor, "sha256-malformed", INVALID);
    check_package!(oversized_header, "sha256-oversized", INVALID);
    check_package!(trailing_data, "sha256-trailing", INVALID);
    check_package!(expired_issuer, "sha256-expired", INVALID);

    #[test]
    fn verifying_both_signatures_reads_each_file_once() {
        for package in [
            include_bytes!("testdata/cose/sha1-valid.xpi").as_slice(),
            include_bytes!("testdata/cose/sha256-multiple.xpi").as_slice(),
        ] {
            let archive = ZipArchive::new(package.to_vec()).unwrap();
            assert_eq!(
                verify_with_root(&archive, None, COSE_ROOT, &[], std::iter::empty()),
                Ok(Some("test@example.com".to_owned()))
            );
            for name in archive.file_names() {
                assert_eq!(archive.read_count(name), 1, "{name}");
            }
        }
    }

    #[test]
    fn replacement_issuer_for_both_signatures() {
        let archive = ZipArchive::new(include_bytes!("testdata/cose/sha256-expired.xpi").to_vec()).unwrap();
        assert_eq!(
            verify_with_root(&archive, None, COSE_ROOT, &[REPLACEMENT], std::iter::empty()),
            Ok(Some("test@example.com".to_owned()))
        );
    }

    #[test]
    fn replacement_issuers_are_not_trust_anchors() {
        let archive = ZipArchive::new(include_bytes!("testdata/cose/sha256-expired.xpi").to_vec()).unwrap();
        assert_eq!(
            verify_with_root(&archive, None, TEST_ROOT, &[REPLACEMENT], std::iter::empty()),
            INVALID
        );
    }

    #[test]
    fn dual_signatures_must_match_the_declared_id() {
        let archive = ZipArchive::new(include_bytes!("testdata/cose/sha1-valid.xpi").to_vec()).unwrap();
        assert_eq!(
            verify_with_root(&archive, Some("other@example.com"), COSE_ROOT, &[], std::iter::empty()),
            INVALID
        );
    }
}
