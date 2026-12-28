/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::{Utf16String, Utf16StringUnits};

use super::parser::Parser;
use super::{BasicParseOptions, HostKind, SchemeType, Url, UrlComponents, UrlPart, UrlRef, basic_parse_cow};

/// A URL that can share its serialization with a caller holding an AK string.
/// Keep only one representation at a time. Mutations detach a shared string, and
/// repeated reads of the complete serialization can share the same allocation.
pub struct UrlStorage(Storage);

// URLs created by the basic parser have no blob URL entry.
enum Storage {
    Shared(Url<Utf16String, ()>),
    Mutable(Url<String, ()>),
}

impl UrlStorage {
    pub fn can_parse(input: Utf16String, options: BasicParseOptions<'_>) -> bool {
        if !cfg!(feature = "debug-validation-errors")
            && options.encoding.is_none()
            && let Some(valid) = super::parser::can_parse_prefix(input.as_units(), options.base_url.as_ref())
        {
            return valid;
        }
        Self::parse(input, options).is_some()
    }

    pub fn parse(input: Utf16String, options: BasicParseOptions<'_>) -> Option<Self> {
        let units = input.as_units();
        if let Utf16StringUnits::Ascii(bytes) = units {
            let (components, rewritten) = Parser::new(options.encoding).parse_ascii(bytes, options.base_url)?;
            let storage = match rewritten {
                Some(serialization) => Storage::Mutable(Url {
                    serialization,
                    components,
                    blob_url_entry: (),
                }),
                None => Storage::Shared(Url {
                    serialization: input,
                    components,
                    blob_url_entry: (),
                }),
            };
            let storage = Self(storage);
            #[cfg(debug_assertions)]
            storage.as_url_ref().verify_invariants();
            return Some(storage);
        }
        let parsed = basic_parse_cow(units, options)?;
        Some(Self(Storage::Mutable(
            parsed.into_owned().into_url_without_blob_url_entry(),
        )))
    }

    #[inline(always)]
    fn bytes_and_components(&self) -> (&[u8], &UrlComponents) {
        match &self.0 {
            Storage::Shared(url) => {
                let Utf16StringUnits::Ascii(bytes) = url.serialization.as_units() else {
                    unreachable!("a shared URL is always ASCII")
                };
                (bytes, &url.components)
            }
            Storage::Mutable(url) => (url.as_str().as_bytes(), &url.components),
        }
    }

    /// The full ASCII serialization, without allocating a string in either representation.
    #[inline]
    pub fn serialize_bytes(&self) -> &[u8] {
        self.bytes_and_components().0
    }

    /// Borrow just the requested bytes without converting or validating the entire URL.
    #[inline(always)]
    pub fn part(&self, part: UrlPart) -> &[u8] {
        let (bytes, components) = self.bytes_and_components();
        components.part_bytes(part, bytes)
    }

    /// Network URLs without credentials already contain the complete origin.
    /// Borrow its bytes directly, even when the path is very long.
    #[inline]
    pub fn with_serialized_origin<R>(&self, consume: impl FnOnce(&[u8]) -> R) -> R {
        let (bytes, components) = self.bytes_and_components();
        if components.scheme_type.is_special()
            && components.scheme_type != SchemeType::File
            && components.host_kind != HostKind::Null
            && components.host_start == components.scheme_end + 3
        {
            return consume(&bytes[..components.path_start as usize]);
        }
        consume(self.as_url_ref().serialize_origin().as_bytes())
    }

    pub fn as_url_ref(&self) -> UrlRef<'_> {
        match &self.0 {
            Storage::Shared(url) => {
                let Utf16StringUnits::Ascii(bytes) = url.serialization.as_units() else {
                    unreachable!("a shared URL is always ASCII")
                };
                Url {
                    serialization: super::input::validated_str(bytes),
                    components: url.components,
                    blob_url_entry: (),
                }
            }
            Storage::Mutable(url) => url.as_url_ref(),
        }
    }

    pub fn make_mut(&mut self) -> &mut Url<String, ()> {
        if let Storage::Shared(_) = self.0 {
            self.0 = Storage::Mutable(Url::from(self.as_url_ref()).into_url_without_blob_url_entry());
        }
        let Storage::Mutable(url) = &mut self.0 else {
            unreachable!()
        };
        url
    }

    /// Report a new allocation while the serialization still has a single owner.
    /// Sharing an existing string, including the original input, needs no allocation.
    pub fn share(&mut self, did_allocate: impl FnOnce(&Utf16String)) -> Utf16String {
        if let Storage::Mutable(url) = &mut self.0 {
            let serialization = Utf16String::from_ascii(url.as_str().as_bytes());
            did_allocate(&serialization);
            self.0 = Storage::Shared(Url {
                serialization,
                components: url.components,
                blob_url_entry: (),
            });
        }
        let Storage::Shared(url) = &self.0 else { unreachable!() };
        url.serialization.clone()
    }
}
