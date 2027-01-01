/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The file of a saved page: a header that says which build of the browser wrote it and when, and a body with
//! everything that the page is made of. The body can be large, and it holds what the user typed and every secret of the
//! page's scripts, so it is compressed and sealed. What its bytes mean is not known here.
//!
//! | Bytes | |
//! |---|---|
//! | 6 | `LBPAGE` |
//! | 2 | the version of this format |
//! | 32 | the salt, which is random |
//! | 8 | when the page was saved, in seconds since the Unix epoch |
//! | 8 | the size of the body |
//! | 1 | the length of the release |
//! | 1 | the length of the commit |
//! | | the release |
//! | | the commit |
//! | | the chunks, each with its length in 4 bytes before it |
//!
//! Numbers are little endian. Each chunk has the next mebibyte of the body, and the last one what is left of it, as raw
//! deflate that is sealed with AES-256-GCM and ends with the tag. An empty body has one chunk as well.
//!
//! Whoever saves a page makes a key for its file and keeps that key elsewhere. Someone who has only the file learns
//! what the header says and how small each chunk became. The chunks are not sealed with that key itself, but with one
//! that HKDF-SHA-256 derives from it and the salt. So no two files are sealed with the same key, even if a caller uses
//! one for both, and the nonce of a chunk can be its number.
//!
//! Every chunk authenticates the whole header, which has the size of the body and so the number of chunks. A file is
//! refused if it was cut off or changed anywhere, if its chunks are not in their order, or if one of them is from
//! another file. The reader then gets an error and nothing of the body.

use std::io::{self, Read, Write};
use std::ops::Range;

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use libcrypto_rust::{SecretBytes, ShaHashKind, aes_gcm_cipher, fill_with_random, hkdf_derive_key};

const MAGIC: [u8; 6] = *b"LBPAGE";
const VERSION: u16 = 1;
const SALT_SIZE: usize = 32;
const NONCE_SIZE: usize = 12;
const TAG_SIZE: usize = 16;
const CHUNK_SIZE: usize = 1024 * 1024;
/// Bytes that can't be compressed grow by little more than an eighth, as fast deflate writes up to nine bits for each.
const MAX_SEALED_CHUNK_SIZE: usize = CHUNK_SIZE + CHUNK_SIZE / 4;
/// The whole body is in memory when it is written and when it is read.
const MAX_BODY_SIZE: usize = 1024 * 1024 * 1024;

pub const KEY_SIZE: usize = 32;

#[derive(Debug, PartialEq, Eq)]
pub struct Header {
    /// The build that wrote the file. Whoever reads the file has to compare it with their own, as the bytes of the body
    /// can mean something else to another build.
    pub release: String,
    pub commit: String,
    /// In seconds since the Unix epoch.
    pub saved_at: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Io(io::ErrorKind),
    CutOff,
    NotASavedPage,
    UnknownVersion,
    InvalidHeader,
    BodyTooLarge,
    InvalidChunkSize,
    /// The key is not the one of this file, or the file is no longer as it was written.
    NotAuthentic,
    CompressionFailed,
    DecompressionFailed,
    TrailingData,
    CryptographyFailed,
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::UnexpectedEof => Self::CutOff,
            kind => Self::Io(kind),
        }
    }
}

/// Writes the file of a page. If this fails, `output` can have any part of the file or all of it, and has to be thrown
/// away.
///
/// `key` is for this file alone: of two files with the same key, read() takes one for the other.
pub fn write(output: &mut impl Write, key: &[u8; KEY_SIZE], header: &Header, body: &[u8]) -> Result<(), Error> {
    let mut salt = [0; SALT_SIZE];
    fill_with_random(&mut salt).map_err(|_| Error::CryptographyFailed)?;
    let header = encode_header(header, &salt, body.len())?;
    let seal = Seal::new(key, &salt, &header)?;
    output.write_all(&header)?;
    for (number, range) in chunks_of_body(body.len()) {
        let sealed = seal.close(number, &compress(&body[range])?)?;
        output.write_all(&(sealed.len() as u32).to_le_bytes())?;
        output.write_all(&sealed)?;
    }
    output.flush()?;
    Ok(())
}

/// Reads what write() wrote, which has to be all that is left of `input`.
pub fn read(input: &mut impl Read, key: &[u8; KEY_SIZE]) -> Result<(Header, Vec<u8>), Error> {
    let EncodedHeader {
        bytes,
        salt,
        body_size,
        header,
    } = read_header(input)?;
    let seal = Seal::new(key, &salt, &bytes)?;
    let mut body = Vec::new();
    for (number, range) in chunks_of_body(body_size) {
        let mut size = [0; 4];
        input.read_exact(&mut size)?;
        let size = u32::from_le_bytes(size) as usize;
        if size > MAX_SEALED_CHUNK_SIZE {
            return Err(Error::InvalidChunkSize);
        }
        let mut sealed = vec![0; size];
        input.read_exact(&mut sealed)?;
        let compressed = seal.open(number, &sealed)?;
        body.resize(range.end, 0);
        decompress(&compressed, &mut body[range])?;
    }
    if io::copy(&mut input.take(1), &mut io::sink())? != 0 {
        return Err(Error::TrailingData);
    }
    Ok((header, body))
}

/// The number of each chunk and its place in the body. There is always one, as only a chunk authenticates the header.
fn chunks_of_body(body_size: usize) -> impl Iterator<Item = (u32, Range<usize>)> {
    (0..body_size.div_ceil(CHUNK_SIZE).max(1)).map(move |number| {
        let start = number * CHUNK_SIZE;
        (number as u32, start..body_size.min(start + CHUNK_SIZE))
    })
}

fn encode_header(header: &Header, salt: &[u8; SALT_SIZE], body_size: usize) -> Result<Vec<u8>, Error> {
    if body_size > MAX_BODY_SIZE {
        return Err(Error::BodyTooLarge);
    }
    let length_of = |string: &str| u8::try_from(string.len()).map_err(|_| Error::InvalidHeader);
    let mut bytes = MAGIC.to_vec();
    bytes.extend(VERSION.to_le_bytes());
    bytes.extend(salt);
    bytes.extend(header.saved_at.to_le_bytes());
    bytes.extend((body_size as u64).to_le_bytes());
    bytes.extend([length_of(&header.release)?, length_of(&header.commit)?]);
    bytes.extend(header.release.as_bytes());
    bytes.extend(header.commit.as_bytes());
    Ok(bytes)
}

/// A header as it is in the file. Until a chunk is opened with it, all of it can be wrong.
struct EncodedHeader {
    bytes: Vec<u8>,
    salt: [u8; SALT_SIZE],
    body_size: usize,
    header: Header,
}

fn read_header(input: &mut impl Read) -> Result<EncodedHeader, Error> {
    let mut reader = HeaderReader {
        input,
        bytes: Vec::new(),
    };
    if reader.array()? != MAGIC {
        return Err(Error::NotASavedPage);
    }
    if u16::from_le_bytes(reader.array()?) != VERSION {
        return Err(Error::UnknownVersion);
    }
    let salt = reader.array()?;
    let saved_at = u64::from_le_bytes(reader.array()?);
    let body_size = usize::try_from(u64::from_le_bytes(reader.array()?))
        .ok()
        .filter(|size| *size <= MAX_BODY_SIZE)
        .ok_or(Error::BodyTooLarge)?;
    let [length_of_release, length_of_commit] = reader.array()?;
    let header = Header {
        release: reader.string(length_of_release)?,
        commit: reader.string(length_of_commit)?,
        saved_at,
    };
    Ok(EncodedHeader {
        bytes: reader.bytes,
        salt,
        body_size,
        header,
    })
}

/// Keeps the bytes that it reads, which the chunks authenticate.
struct HeaderReader<'a, R> {
    input: &'a mut R,
    bytes: Vec<u8>,
}

impl<R: Read> HeaderReader<'_, R> {
    fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let mut array = [0; N];
        self.input.read_exact(&mut array)?;
        self.bytes.extend(array);
        Ok(array)
    }

    fn string(&mut self, length: u8) -> Result<String, Error> {
        let mut string = vec![0; usize::from(length)];
        self.input.read_exact(&mut string)?;
        self.bytes.extend(&string);
        String::from_utf8(string).map_err(|_| Error::InvalidHeader)
    }
}

/// What the chunks of one file are sealed with.
struct Seal<'a> {
    key: SecretBytes,
    header: &'a [u8],
}

impl<'a> Seal<'a> {
    fn new(key: &[u8; KEY_SIZE], salt: &[u8; SALT_SIZE], header: &'a [u8]) -> Result<Self, Error> {
        let key = hkdf_derive_key(ShaHashKind::Sha256, salt, key, b"Ladybird saved page", KEY_SIZE as u32)
            .map_err(|_| Error::CryptographyFailed)?;
        Ok(Self { key, header })
    }

    fn close(&self, number: u32, chunk: &[u8]) -> Result<Vec<u8>, Error> {
        aes_gcm_cipher(true, &self.key, chunk, &nonce_of_chunk(number), self.header, TAG_SIZE)
            .map_err(|_| Error::CryptographyFailed)
    }

    fn open(&self, number: u32, sealed: &[u8]) -> Result<Vec<u8>, Error> {
        aes_gcm_cipher(false, &self.key, sealed, &nonce_of_chunk(number), self.header, TAG_SIZE)
            .map_err(|_| Error::NotAuthentic)
    }
}

fn nonce_of_chunk(number: u32) -> [u8; NONCE_SIZE] {
    let mut nonce = [0; NONCE_SIZE];
    nonce[..size_of::<u32>()].copy_from_slice(&number.to_le_bytes());
    nonce
}

fn compress(chunk: &[u8]) -> Result<Vec<u8>, Error> {
    let mut compressed = Vec::with_capacity(MAX_SEALED_CHUNK_SIZE - TAG_SIZE);
    // NB: This writes no more than the vector has room for.
    match Compress::new(Compression::fast(), false).compress_vec(chunk, &mut compressed, FlushCompress::Finish) {
        Ok(Status::StreamEnd) => Ok(compressed),
        _ => Err(Error::CompressionFailed),
    }
}

/// Fails unless `compressed` is exactly as long as it takes to fill `chunk`.
fn decompress(compressed: &[u8], chunk: &mut [u8]) -> Result<(), Error> {
    let mut decoder = Decompress::new(false);
    let status = decoder.decompress(compressed, chunk, FlushDecompress::Finish);
    let is_exact = decoder.total_in() == compressed.len() as u64 && decoder.total_out() == chunk.len() as u64;
    match status {
        Ok(Status::StreamEnd) if is_exact => Ok(()),
        _ => Err(Error::DecompressionFailed),
    }
}

#[cfg(test)]
mod tests;
