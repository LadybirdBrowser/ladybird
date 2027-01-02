/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The types of LibURL as they go over IPC, each encoded exactly like its C++ namesake.

use crate::wire::{ByteString, Decode, DecodeError, Decoder, Encode, EncodeError, Encoder, Utf8String};

/// `URL::Host`, encoded as the `AK::Variant` it holds.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub enum Host {
    IPv4Address(u32),
    IPv6Address(Vec<u8>),
    Domain(Utf8String),
    Opaque(Utf8String),
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum OpaqueOriginType {
    Standard,
    File,
    SandboxedFile,
}

/// `URL::Origin::Tuple`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct OriginTuple {
    pub scheme: Option<Utf8String>,
    pub host: Host,
    pub port: Option<u16>,
    pub domain: Option<Host>,
}

/// `URL::Origin`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    Opaque {
        nonce: [u8; 16],
        kind: OpaqueOriginType,
        precursor: Option<OriginTuple>,
    },
    Tuple(OriginTuple),
}

impl Encode for Origin {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        match self {
            Self::Opaque { nonce, kind, precursor } => {
                encoder.encode(&true)?;
                encoder.encode(nonce)?;
                encoder.encode(kind)?;
                encoder.encode(precursor)
            }
            Self::Tuple(tuple) => {
                encoder.encode(&false)?;
                encoder.encode(tuple)
            }
        }
    }
}

impl Decode for Origin {
    const MIN_ENCODED_SIZE: usize = size_of::<bool>();

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        if decoder.decode::<bool>()? {
            return Ok(Self::Opaque {
                nonce: decoder.decode()?,
                kind: decoder.decode()?,
                precursor: decoder.decode()?,
            });
        }
        Ok(Self::Tuple(decoder.decode()?))
    }
}

/// `URL::BlobURLEntry`, of which only the token of a blob and the origin of the environment are sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlobUrlEntry {
    pub blob_token: Option<u64>,
    pub origin: Origin,
}

impl Encode for BlobUrlEntry {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.blob_token.is_some())?;
        if let Some(token) = &self.blob_token {
            encoder.encode(token)?;
        }
        encoder.encode(&self.origin)
    }
}

impl Decode for BlobUrlEntry {
    const MIN_ENCODED_SIZE: usize = size_of::<bool>();

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let blob_token = if decoder.decode::<bool>()? {
            Some(decoder.decode()?)
        } else {
            None
        };
        Ok(Self {
            blob_token,
            origin: decoder.decode()?,
        })
    }
}

/// `URL::URL`, encoded as its serialization and its blob URL entry, if any.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Url {
    pub serialized: ByteString,
    pub blob_url_entry: Option<BlobUrlEntry>,
}

impl Url {
    /// A URL without a blob URL entry.
    pub fn from_serialization(serialization: &str) -> Self {
        Self {
            serialized: ByteString(serialization.as_bytes().to_vec()),
            blob_url_entry: None,
        }
    }
}
