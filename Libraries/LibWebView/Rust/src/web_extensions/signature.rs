/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Mozilla's detached PKCS#7 XPI signature covers mozilla.sf, which authenticates manifest.mf,
//! which in turn authenticates the uncompressed bytes of every other file (including COSE metadata).
//! https://github.com/mozilla-services/autograph/blob/main/signer/xpi/README.md

use std::collections::HashSet;

use base64::{Engine, engine::general_purpose::STANDARD};
use libcrypto_rust::{ShaHashKind, sha_digest, verify_detached_xpi_signature};

use super::manifest;
use super::registry::LoadError;
use super::zip_archive::ZipArchive;

// DER from https://github.com/mozilla-firefox/firefox/blob/main/security/manager/ssl/addons-public.pem
const ROOT: &[u8] = include_bytes!("addons-public.der");
const SIGNATURE: &str = "META-INF/mozilla.rsa";
const SIGNED_FILE: &str = "META-INF/mozilla.sf";
const MANIFEST: &str = "META-INF/manifest.mf";

pub(super) fn digest(bytes: &[u8]) -> Result<String, LoadError> {
    sha_digest(ShaHashKind::Sha256, bytes)
        .map(|hash| STANDARD.encode(hash))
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
    verify_with_root(archive, declared_id, root, known_ids)
}

fn verify_with_root<'a>(
    archive: &ZipArchive,
    declared_id: Option<&str>,
    root: &[u8],
    known_ids: impl Iterator<Item = &'a str>,
) -> Result<Option<String>, LoadError> {
    if !archive.file_names().any(|name| {
        let Some((directory, file)) = name.split_once('/') else {
            return false;
        };
        directory.eq_ignore_ascii_case("META-INF")
            && matches!(
                file.to_ascii_lowercase().as_str(),
                "mozilla.rsa" | "mozilla.sf" | "manifest.mf" | "cose.manifest" | "cose.sig"
            )
    }) {
        return Ok(None);
    }
    let (signer, signed_file) = signed_metadata(archive, root).ok_or(LoadError::InvalidSignature)?;
    let id = signer_id(&signer, declared_id, known_ids)?;
    // Reject unrelated signers before inflating and hashing the package contents.
    verify_contents(archive, &signed_file).ok_or(LoadError::InvalidSignature)?;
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

fn signed_metadata(archive: &ZipArchive, root: &[u8]) -> Option<(String, Vec<u8>)> {
    let read = |name, limit| {
        if archive.file_length(name)? > limit {
            return None;
        }
        archive.read(name)?.ok()
    };
    let signature = read(SIGNATURE, 256 * 1024)?;
    let signed_file = read(SIGNED_FILE, 4096)?;
    let signer = verify_detached_xpi_signature(&signature, &signed_file, root).ok()?;
    Some((signer, signed_file))
}

fn verify_contents(archive: &ZipArchive, signed_file: &[u8]) -> Option<()> {
    if archive.file_length(MANIFEST)? > 32 * 1024 * 1024 {
        return None;
    }
    let manifest = archive.read(MANIFEST)?.ok()?;
    let signed_file = str::from_utf8(signed_file).ok()?;
    if signed_file.lines().next()? != "Signature-Version: 1.0"
        || field(signed_file, "SHA256-Digest-Manifest: ")? != digest(&manifest).ok()?
    {
        return None;
    }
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
    let mut remaining: HashSet<_> = archive
        .file_names()
        .filter(|name| !matches!(*name, SIGNATURE | SIGNED_FILE | MANIFEST))
        .collect();
    for section in sections {
        let name = field(section, "Name: ")?;
        if !remaining.remove(name) || field(section, "SHA256-Digest: ")? != digest(&archive.read(name)?.ok()?).ok()? {
            return None;
        }
    }
    remaining.is_empty().then_some(())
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
                std::iter::empty()
            ),
            Err(LoadError::InvalidSignature)
        );
        for declared in [None, Some("test@example.com")] {
            assert_eq!(
                verify_with_root(&archive, declared, TEST_ROOT, std::iter::empty())
                    .unwrap()
                    .as_deref(),
                Some("test@example.com")
            );
        }
        assert_eq!(
            verify_with_root(&archive, Some("other@example.com"), TEST_ROOT, std::iter::empty()),
            Err(LoadError::InvalidSignature)
        );
    }

    #[test]
    fn every_file_must_be_authenticated() {
        let archive = ZipArchive::new(PACKAGE.to_vec()).unwrap();
        let check = |entries: &[TestEntry]| {
            let modified = ZipArchive::new(archive_of(entries)).unwrap();
            assert_eq!(
                verify_with_root(&modified, None, TEST_ROOT, std::iter::empty()),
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
}
