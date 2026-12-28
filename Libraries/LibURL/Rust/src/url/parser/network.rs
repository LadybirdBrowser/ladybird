/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Network-path references inherit the base scheme. Special schemes
//! with missing or extra slashes use the same authority parser.

use std::borrow::Cow;

use super::authority::{authority_components, file_url, finish_clean_authority, split_credentials, split_port};
use super::{Parser, starts_with_windows_drive_letter};
#[cfg(feature = "debug-validation-errors")]
use crate::url::State;
use crate::url::host::{ends_in_a_number_checker, ipv4_serialization};
use crate::url::scan::{self, HOST, LOWERCASE_HOST};
use crate::url::{HostKind, ParsedUrl, SchemeType, URL_OFFSET_NONE, Url};

impl Parser {
    // Without a base, a special scheme followed by missing or extra
    // slashes has the same authority and path as a network reference.
    pub(super) fn special_network<'a>(self, authority: &str, scheme_type: SchemeType) -> Option<ParsedUrl<'a>> {
        let prefix = scheme_type.authority_prefix()?;
        self.authority_with_prefix(authority, scheme_type, prefix, prefix.len() - 3)
    }

    pub(super) fn authority_with_prefix<'a>(
        self,
        authority: &str,
        scheme_type: SchemeType,
        prefix: &str,
        scheme_end: usize,
    ) -> Option<ParsedUrl<'a>> {
        // The raw reference can lose slashes, credentials, a port or whole
        // path segments. Only the scheme and "://" are fixed at this point.
        let start = super::checked_offset(scheme_end, 3)? as usize;
        let special = scheme_type.is_special();
        let file = scheme_type == SchemeType::File;
        let mut authority = authority;
        if file && matches!(authority.as_bytes().first(), None | Some(b'/' | b'\\' | b'?' | b'#')) {
            return self.finish_url(file_url(authority), authority);
        }
        if file && starts_with_windows_drive_letter(authority) {
            #[cfg(feature = "debug-validation-errors")]
            self.error(
                State::FileHost,
                &authority[2..],
                "file-invalid-Windows-drive-letter-host",
            );
            return self.finish_url(file_url(authority), authority);
        }
        if special && !file {
            while matches!(authority.as_bytes().first(), Some(b'/' | b'\\')) {
                #[cfg(feature = "debug-validation-errors")]
                self.error(
                    State::SpecialAuthorityIgnoreSlashes,
                    authority,
                    "special-scheme-missing-following-solidus",
                );
                authority = &authority[1..];
            }
        }
        if authority.starts_with('[') {
            return self.authority_url(None, prefix, scheme_end, scheme_type, authority, 0);
        }
        // A leading empty userinfo field serializes to nothing. It cannot
        // be dropped if the hostname is empty or another @ follows.
        if !file
            && let Some(rest) = authority.strip_prefix('@').or_else(|| authority.strip_prefix(":@"))
            && !matches!(rest.as_bytes().first(), None | Some(b'/' | b'\\' | b':' | b'?' | b'#'))
            && memchr::memchr(b'@', rest.as_bytes()).is_none_or(|next| {
                let delimiters = if special {
                    &scan::SPECIAL_AUTHORITY_END
                } else {
                    &scan::OPAQUE_AUTHORITY_END
                };
                delimiters.find(&rest.as_bytes()[..next]) != next
            })
        {
            #[cfg(feature = "debug-validation-errors")]
            self.error(State::Authority, authority, "invalid-credentials");
            authority = rest;
        }
        let bytes = authority.as_bytes();
        let lower_length = if special {
            LOWERCASE_HOST.find_short(bytes)
        } else {
            scan::OPAQUE_HOST.find_short(bytes)
        };
        let uppercase = special && bytes.get(lower_length).is_some_and(u8::is_ascii_uppercase);
        let host_len = if uppercase {
            lower_length + HOST.find_short(&bytes[lower_length..])
        } else {
            lower_length
        };
        let delimiter = bytes.get(host_len);
        let host_only = matches!(delimiter, None | Some(b'/' | b'?' | b'#')) || (special && delimiter == Some(&b'\\'));
        if host_len == 0 {
            if host_only && special && !file {
                return None;
            }
            // A port cannot follow an empty host. If this is the
            // beginning of a password, leave it to the authority parser.
            if delimiter == Some(&b':') {
                split_credentials(authority, special)?;
            }
        }
        if special && !file && host_len != 0 && delimiter == Some(&b':') {
            let port = &authority[host_len + 1..];
            if let Some((length, digits, value)) = split_port(port, scheme_type)
                && matches!(port.as_bytes().get(length), None | Some(b'/' | b'?' | b'#' | b'\\'))
            {
                let mut host = &authority[..host_len];
                #[cfg(feature = "debug-validation-errors")]
                crate::url::idna::validate_ascii_domain(host);
                let mut address = [0; 16];
                let kind = if ends_in_a_number_checker(host.as_bytes()) {
                    host = ipv4_serialization(host, &mut address)?;
                    HostKind::Ipv4
                } else {
                    HostKind::Domain
                };
                let end = super::checked_offset(start, host.len())? as usize;
                let mut components = authority_components(scheme_type, start, kind, end);
                components.has_port = !digits.is_empty();
                components.port = value;
                components.path_start = super::checked_offset(end, usize::from(components.has_port) + digits.len())?;
                let suffix = &port[length..];
                #[cfg(feature = "debug-validation-errors")]
                if suffix.starts_with('\\') {
                    self.error(State::PathStart, suffix, "invalid-reverse-solidus");
                }
                let tail = super::strip_slash(suffix);
                return self.rewrite_special_authority::<true>(prefix, Some(host), digits, tail, components, uppercase);
            }
            if !port.as_bytes().contains(&b'@') {
                return None;
            }
        }
        if host_only && !(file && bytes[..host_len].eq_ignore_ascii_case(b"localhost")) {
            #[cfg(feature = "debug-validation-errors")]
            if special {
                crate::url::idna::validate_ascii_domain(&authority[..host_len]);
            }
            // Reuse the scheme and both slashes, even if the reference
            // itself used a mix of slashes and reverse solidi.
            let mut address = [0; 16];
            let mut host = &authority[..host_len];
            let kind = if !special {
                HostKind::Opaque
            } else if ends_in_a_number_checker(host.as_bytes()) {
                host = ipv4_serialization(host, &mut address)?;
                HostKind::Ipv4
            } else {
                HostKind::Domain
            };
            let end = super::checked_offset(start, host.len())? as usize;
            let mut components = authority_components(scheme_type, start, kind, end);
            let rest = &authority[host_len..];
            if special && !file {
                #[cfg(feature = "debug-validation-errors")]
                if rest.starts_with('\\') {
                    self.error(State::PathStart, rest, "invalid-reverse-solidus");
                }
                let tail = super::strip_slash(rest);
                return self.rewrite_special_authority::<true>(prefix, Some(host), "", tail, components, uppercase);
            }
            let missing_slash = special && !rest.starts_with('/');
            let drive = file && rest.as_bytes().get(2) == Some(&b'|');
            let tail = if missing_slash {
                #[cfg(feature = "debug-validation-errors")]
                if rest.starts_with('\\') {
                    self.error(State::PathStart, rest, "invalid-reverse-solidus");
                }
                rest.strip_prefix('\\').unwrap_or(rest)
            } else {
                rest
            };
            let suffix_start = end + usize::from(missing_slash);
            let clean = !drive
                && (tail.is_empty()
                    || tail == "/"
                    || self
                        .scan_suffix(tail.as_bytes(), suffix_start, &mut components)
                        .is_some());
            let capacity = if clean {
                super::checked_offset(suffix_start, tail.len())? as usize
            } else {
                suffix_start + tail.len() + scan::escape_growth(tail.as_bytes())
            };
            let mut serialization = String::with_capacity(capacity);
            serialization.push_str(prefix);
            if prefix.len() != start {
                serialization.push_str("//");
            }
            if clean && !missing_slash && std::ptr::eq(host, &authority[..host_len]) {
                serialization.push_str(authority);
                if uppercase {
                    serialization[start..end].make_ascii_lowercase();
                }
                return Some(ParsedUrl {
                    serialization: Cow::Owned(serialization),
                    components,
                    blob_url_entry: (),
                });
            }
            serialization.push_str(host);
            if uppercase {
                serialization[start..].make_ascii_lowercase();
            }
            if clean {
                if missing_slash {
                    serialization.push('/');
                }
                return finish_clean_authority(serialization, tail, components);
            }
            let rest = if missing_slash
                && (components.query_start != URL_OFFSET_NONE || components.fragment_start != URL_OFFSET_NONE)
            {
                serialization.push('/');
                tail
            } else {
                rest
            };
            return self.finish_url(
                Url {
                    serialization,
                    components,
                    blob_url_entry: None,
                },
                rest,
            );
        }
        self.authority_url(None, prefix, scheme_end, scheme_type, authority, lower_length)
    }
}
