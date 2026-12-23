/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Subresource Integrity, https://w3c.github.io/webappsec-subresource-integrity/

use ak::{Base64Alphabet, encode_base64};
use libcrypto_rust::{ShaHashKind, sha_digest};

/// The hash functions of the valid SRI hash algorithm token set, sorted by strength, low to high.
/// NOTE: We are specifically told to refuse MD5 and SHA1.
///       https://w3c.github.io/webappsec-subresource-integrity/#hash-functions
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HashAlgorithm {
    Sha256,
    Sha384,
    Sha512,
}

impl HashAlgorithm {
    const ALL: [Self; 3] = [Self::Sha256, Self::Sha384, Self::Sha512];

    pub fn name(self) -> &'static str {
        match self {
            Self::Sha256 => "sha256",
            Self::Sha384 => "sha384",
            Self::Sha512 => "sha512",
        }
    }

    fn kind(self) -> ShaHashKind {
        match self {
            Self::Sha256 => ShaHashKind::Sha256,
            Self::Sha384 => ShaHashKind::Sha384,
            Self::Sha512 => ShaHashKind::Sha512,
        }
    }
}

/// https://w3c.github.io/webappsec-subresource-integrity/#integrity-metadata
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Metadata {
    /// "alg"
    pub algorithm: HashAlgorithm,
    /// "val"
    pub base64_value: Vec<u8>,
}

/// https://infra.spec.whatwg.org/#ascii-whitespace
fn is_ascii_whitespace(code_unit: u16) -> bool {
    matches!(code_unit, 0x09 | 0x0A | 0x0C | 0x0D | 0x20)
}

/// https://w3c.github.io/webappsec-subresource-integrity/#valid-sri-hash-algorithm-token
fn valid_sri_hash_algorithm_token(string: &[u16]) -> Option<HashAlgorithm> {
    // A string is a valid SRI hash algorithm token if its ASCII lowercase is contained in the valid SRI hash algorithm
    // token set.
    HashAlgorithm::ALL.into_iter().find(|algorithm| {
        let name = algorithm.name().as_bytes();
        string.len() == name.len()
            && string
                .iter()
                .zip(name)
                .all(|(&code_unit, &byte)| u8::try_from(code_unit).is_ok_and(|unit| unit.eq_ignore_ascii_case(&byte)))
    })
}

/// https://w3c.github.io/webappsec-subresource-integrity/#apply-algorithm-to-response
pub fn apply_algorithm_to_bytes(algorithm: HashAlgorithm, bytes: &[u8]) -> String {
    // 1. Let result be the result of applying algorithm to bytes.
    let result = sha_digest(algorithm.kind(), bytes).expect("Computing a digest of SHA-2 does not fail");

    // 2. Return the result of base64 encoding result.
    let base64 = encode_base64(&result, Base64Alphabet::Base64, false);
    String::from_utf16_lossy(&base64.to_utf16())
}

/// https://w3c.github.io/webappsec-subresource-integrity/#parse-metadata
pub fn parse_metadata(metadata: &[u16]) -> Vec<Metadata> {
    // 1. Let result be the empty set.
    let mut result = Vec::new();

    // 2. For each item returned by splitting metadata on spaces:
    // AD-HOC: "spaces" is undefined, so split on ASCII whitespace.
    //         https://github.com/w3c/webappsec-subresource-integrity/issues/84
    for item in metadata.split(|&code_unit| is_ascii_whitespace(code_unit)) {
        if item.is_empty() {
            continue;
        }

        // 1. Let expression-and-options be the result of splitting item on U+003F (?).
        // 2. Let algorithm-expression be expression-and-options[0].
        let algorithm_expression = match item.iter().position(|&code_unit| code_unit == u16::from(b'?')) {
            Some(end) => &item[..end],
            None => item,
        };

        // 3. Let base64-value be the empty string.
        let mut base64_value: &[u16] = &[];

        // 4. Let algorithm-and-value be the result of splitting algorithm-expression on U+002D (-).
        // 5. Let algorithm be algorithm-and-value[0].
        let separator = algorithm_expression
            .iter()
            .position(|&code_unit| code_unit == u16::from(b'-'));
        let algorithm = match separator {
            Some(separator) => &algorithm_expression[..separator],
            None => algorithm_expression,
        };

        // 6. If algorithm is not a valid SRI hash algorithm token, then continue.
        let Some(algorithm) = valid_sri_hash_algorithm_token(algorithm) else {
            continue;
        };

        // 7. If algorithm-and-value[1] exists, set base64-value to algorithm-and-value[1].
        // INTEROP: A base64url-encoded value contains "-" itself, so like other engines, take everything after the
        //          first "-" as the value.
        if let Some(separator) = separator {
            base64_value = &algorithm_expression[separator + 1..];
        }

        // NB: Integrity metadata uses CSP's base64-value grammar: at least one alphabet character and at most two
        //     trailing padding characters. https://w3c.github.io/webappsec-csp/#grammardef-base64-value
        // INTEROP: Firefox validates this grammar; Chromium only checks for an empty digest or invalid alphabet characters.
        let mut base64_data = base64_value;
        for _ in 0..2 {
            match base64_data.split_last() {
                Some((&padding, rest)) if padding == u16::from(b'=') => base64_data = rest,
                _ => break,
            }
        }
        let is_alphabet_character = |code_unit: u16| {
            u8::try_from(code_unit)
                .is_ok_and(|unit| unit.is_ascii_alphanumeric() || matches!(unit, b'+' | b'/' | b'-' | b'_'))
        };
        if base64_data.is_empty() || !base64_data.iter().all(|&code_unit| is_alphabet_character(code_unit)) {
            continue;
        }

        // 8. Let metadata be the ordered map «["alg" → algorithm, "val" → base64-value]».
        //    Note: Since no options are defined (see the §3.1 Integrity metadata), a corresponding entry is not set in metadata.
        //    If options are defined in a future version, expression-and-options[1] can be utilized as options.
        // NB: The algorithm is kept as its token in the valid SRI hash algorithm token set, which is its ASCII lowercase.
        //     The value is ASCII, as checked above.
        let metadata = Metadata {
            algorithm,
            base64_value: base64_value.iter().map(|&code_unit| code_unit as u8).collect(),
        };

        // 9. Append metadata to result.
        result.push(metadata);
    }

    // 3. Return result.
    result
}

/// https://w3c.github.io/webappsec-subresource-integrity/#getprioritizedhashfunction
fn get_prioritized_hash_function(a: HashAlgorithm, b: HashAlgorithm) -> Option<HashAlgorithm> {
    if a == b {
        return None;
    }
    Some(a.max(b))
}

/// https://w3c.github.io/webappsec-subresource-integrity/#get-the-strongest-metadata
pub fn get_strongest_metadata_from_set(set: &[Metadata]) -> Vec<&Metadata> {
    // 1. Let result be the empty set and strongest be the empty string.
    let mut result = Vec::new();
    let mut strongest: Option<&Metadata> = None;

    // 2. For each item in set:
    for item in set {
        // 1. If result is the empty set, add item to result and set strongest to item, skip to the next item.
        let Some(current) = strongest else {
            result.push(item);
            strongest = Some(item);
            continue;
        };

        // 2. Let currentAlgorithm be the alg component of strongest.
        let current_algorithm = current.algorithm;

        // 3. Let newAlgorithm be the alg component of item.
        let new_algorithm = item.algorithm;

        // 4. If the result of getPrioritizedHashFunction(currentAlgorithm, newAlgorithm) is the empty string, add item to result.
        match get_prioritized_hash_function(current_algorithm, new_algorithm) {
            None => result.push(item),
            //    If the result is newAlgorithm, set strongest to item, set result to the empty set, and add item to result.
            Some(prioritized) if prioritized == new_algorithm => {
                strongest = Some(item);
                result.clear();
                result.push(item);
            }
            Some(_) => {}
        }
    }

    // 3. Return result.
    result
}

/// Converts a base64 or base64url-encoded value to base64 without padding, so values in either encoding compare equal.
fn normalize_base64_value(value: &[u8]) -> Vec<u8> {
    let end = value.iter().rposition(|&byte| byte != b'=').map_or(0, |last| last + 1);
    value[..end]
        .iter()
        .map(|&byte| match byte {
            b'-' => b'+',
            b'_' => b'/',
            byte => byte,
        })
        .collect()
}

/// https://w3c.github.io/webappsec-subresource-integrity/#does-response-match-metadatalist
pub fn do_bytes_match_metadata_list(bytes: &[u8], metadata_list: &[u16]) -> bool {
    // 1. Let parsedMetadata be the result of parsing metadataList.
    let parsed_metadata = parse_metadata(metadata_list);

    // 2. If parsedMetadata is empty set, return true.
    if parsed_metadata.is_empty() {
        return true;
    }

    // 3. Let metadata be the result of getting the strongest metadata from parsedMetadata.
    let metadata = get_strongest_metadata_from_set(&parsed_metadata);

    // 4. For each item in metadata:
    for item in metadata {
        // 1. Let algorithm be the item["alg"].
        let algorithm = item.algorithm;

        // 2. Let expectedValue be the item["val"].
        let expected_value = &item.base64_value;

        // 3. Let actualValue be the result of applying algorithm to bytes.
        let actual_value = apply_algorithm_to_bytes(algorithm, bytes);

        // 4. If actualValue is a case-sensitive match for expectedValue, return true.
        // INTEROP: Other engines also accept an expectedValue that is base64url-encoded or that lacks its padding.
        if normalize_base64_value(actual_value.as_bytes()) == normalize_base64_value(expected_value) {
            return true;
        }
    }

    // 5. Return false.
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(string: &str) -> Vec<u16> {
        string.encode_utf16().collect()
    }

    fn parse(string: &str) -> Vec<(HashAlgorithm, String)> {
        parse_metadata(&utf16(string))
            .into_iter()
            .map(|metadata| (metadata.algorithm, String::from_utf8(metadata.base64_value).unwrap()))
            .collect()
    }

    // SHA-256 of "Hello, world!", in base64.
    const HELLO_SHA256: &str = "MV9b23bQeMQ7isAGTkoBZGErH853yGk0W/yUx1iU7dM=";

    #[test]
    fn parses_items_split_on_ascii_whitespace() {
        assert_eq!(
            parse(" sha256-abc=\tSHA384-d+e/f_g-h==\n\x0csha512-x?opt\r "),
            vec![
                (HashAlgorithm::Sha256, "abc=".to_owned()),
                (HashAlgorithm::Sha384, "d+e/f_g-h==".to_owned()),
                (HashAlgorithm::Sha512, "x".to_owned()),
            ]
        );
    }

    #[test]
    fn skips_unsupported_algorithms_and_invalid_values() {
        assert!(parse("md5-abc sha1-abc sha-abc sha256 sha256- sha256-=").is_empty());
        assert!(parse("sha256-abc=== sha256-a*b sha256-é sha256-a\u{1F600}").is_empty());
        assert_eq!(parse("sha256-ab=="), vec![(HashAlgorithm::Sha256, "ab==".to_owned())]);
    }

    #[test]
    fn strongest_metadata_keeps_every_item_of_the_strongest_algorithm() {
        let set = parse_metadata(&utf16("sha256-a sha512-b sha384-c sha512-d"));
        let strongest: Vec<_> = get_strongest_metadata_from_set(&set)
            .into_iter()
            .map(|metadata| metadata.base64_value.clone())
            .collect();
        assert_eq!(strongest, vec![b"b".to_vec(), b"d".to_vec()]);
    }

    #[test]
    fn bytes_match_metadata_of_the_strongest_algorithm_only() {
        let bytes = b"Hello, world!";
        assert!(do_bytes_match_metadata_list(bytes, &utf16("")));
        assert!(do_bytes_match_metadata_list(bytes, &utf16("md5-abc")));
        assert!(do_bytes_match_metadata_list(
            bytes,
            &utf16(&format!("sha256-{HELLO_SHA256}"))
        ));
        assert!(!do_bytes_match_metadata_list(bytes, &utf16("sha256-AAAA")));
        assert!(!do_bytes_match_metadata_list(
            bytes,
            &utf16(&format!("sha256-{HELLO_SHA256} sha384-AAAA"))
        ));
        assert!(do_bytes_match_metadata_list(
            bytes,
            &utf16(&format!("sha256-AAAA sha256-{HELLO_SHA256}"))
        ));
    }

    #[test]
    fn bytes_match_base64url_and_unpadded_values() {
        let bytes = b"Hello, world!";
        let base64url = HELLO_SHA256.replace('+', "-").replace('/', "_");
        assert!(do_bytes_match_metadata_list(
            bytes,
            &utf16(&format!("sha256-{base64url}"))
        ));
        let unpadded = HELLO_SHA256.trim_end_matches('=');
        assert!(do_bytes_match_metadata_list(
            bytes,
            &utf16(&format!("sha256-{unpadded}"))
        ));
    }
}
