/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! LibIPC's wire format, as `IPC::Encoder` and `IPC::Decoder` write and read it.
//!
//! Numbers go as their bytes in the host's order, sizes as 32-bit numbers, booleans as one byte, an optional value as a
//! boolean followed by the value, and a sequence as its size followed by its elements. File descriptors and port rights
//! go beside the bytes, as attachments, in the order they are encoded.

#[cfg(windows)]
use crate::transport_windows::OwnedDescriptor;
use std::collections::VecDeque;
#[cfg(unix)]
use std::os::fd::OwnedFd as OwnedDescriptor;

use crate::attachment::Attachment;
use crate::reply::ReplyTo;
use crate::transport::ReceivedMessage;
use crate::transport_handle::TransportHandle;

pub use libipc_rust_macros::{Decode, Encode};

mod time;

#[derive(Debug)]
pub enum EncodeError {
    SizeTooLarge(usize),
    InvalidValue(&'static str),
    Attachment(std::io::Error),
}

#[derive(Debug, PartialEq, Eq)]
pub enum DecodeError {
    UnexpectedEnd,
    SizeTooLarge(usize),
    InvalidBoolean(u8),
    InvalidUtf8,
    InvalidValue(&'static str),
    MissingAttachment,
    Attachment(String),
    AllocationFailed,
}

pub trait Encode {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError>;

    /// Encodes an owned value, moving its attachments into the encoder.
    fn encode_owned(self, encoder: &mut Encoder) -> Result<(), EncodeError>
    where
        Self: Sized,
    {
        self.encode(encoder)
    }

    fn encode_slice(elements: &[Self], encoder: &mut Encoder) -> Result<(), EncodeError>
    where
        Self: Sized,
    {
        for element in elements {
            element.encode(encoder)?;
        }
        Ok(())
    }

    fn encode_vec(elements: Vec<Self>, encoder: &mut Encoder) -> Result<(), EncodeError>
    where
        Self: Sized,
    {
        encoder.encode_size(elements.len())?;
        for element in elements {
            element.encode_owned(encoder)?;
        }
        Ok(())
    }
}

pub trait Decode: Sized {
    /// A lower bound on the bytes an encoded value occupies, excluding attachments.
    const MIN_ENCODED_SIZE: usize = 0;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError>;

    fn decode_vec(decoder: &mut Decoder<'_>, size: usize) -> Result<Vec<Self>, DecodeError> {
        decode_elements(decoder, size)
    }
}

#[derive(Default)]
pub struct Encoder {
    bytes: Vec<u8>,
    attachments: Vec<Attachment>,
}

impl Encoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// An encoder that writes into `bytes` from the start, keeping their allocation.
    pub fn with_bytes(mut bytes: Vec<u8>) -> Self {
        bytes.clear();
        Self {
            bytes,
            attachments: Vec::new(),
        }
    }

    pub fn encode<T: Encode + ?Sized>(&mut self, value: &T) -> Result<(), EncodeError> {
        value.encode(self)
    }

    pub fn encode_owned<T: Encode>(&mut self, value: T) -> Result<(), EncodeError> {
        value.encode_owned(self)
    }

    #[inline]
    pub fn append_bytes(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    #[inline]
    pub fn encode_size(&mut self, size: usize) -> Result<(), EncodeError> {
        let size = u32::try_from(size).map_err(|_| EncodeError::SizeTooLarge(size))?;
        self.append_bytes(&size.to_ne_bytes());
        Ok(())
    }

    pub fn append_attachment(&mut self, attachment: Attachment) {
        self.attachments.push(attachment);
    }

    pub fn finish(self) -> (Vec<u8>, Vec<Attachment>) {
        (self.bytes, self.attachments)
    }
}

pub struct Decoder<'a> {
    bytes: &'a [u8],
    position: usize,
    attachments: VecDeque<Attachment>,
    max_size_of_next_value: usize,
}

impl<'a> Decoder<'a> {
    pub fn new(bytes: &'a [u8], attachments: impl IntoIterator<Item = Attachment>) -> Self {
        Self {
            bytes,
            position: 0,
            attachments: attachments.into_iter().collect(),
            max_size_of_next_value: usize::MAX,
        }
    }

    pub fn decode<T: Decode>(&mut self) -> Result<T, DecodeError> {
        T::decode(self)
    }

    #[inline]
    pub fn read_bytes(&mut self, count: usize) -> Result<&'a [u8], DecodeError> {
        let end = self.position.checked_add(count).ok_or(DecodeError::UnexpectedEnd)?;
        let bytes = self.bytes.get(self.position..end).ok_or(DecodeError::UnexpectedEnd)?;
        self.position = end;
        Ok(bytes)
    }

    #[inline]
    pub fn decode_size(&mut self) -> Result<usize, DecodeError> {
        let max_size = std::mem::replace(&mut self.max_size_of_next_value, usize::MAX);
        let size = self.decode::<u32>()? as usize;
        if size > max_size {
            return Err(DecodeError::SizeTooLarge(size));
        }
        if size > self.remaining_bytes().saturating_add(self.attachments.len()) {
            return Err(DecodeError::UnexpectedEnd);
        }
        Ok(size)
    }

    /// Decodes a string, byte buffer or vector, which goes as its size and then its contents, refusing one larger than
    /// `max_size` before decoding its contents.
    pub fn decode_with_max_size<T: Decode>(&mut self, max_size: usize) -> Result<T, DecodeError> {
        // NB: Decoding a string, byte buffer or vector starts with decode_size(), which checks the size against this.
        //     The bound ends with the value, so it never applies to anything decoded after it.
        self.max_size_of_next_value = max_size;
        let value = self.decode();
        self.max_size_of_next_value = usize::MAX;
        value
    }

    pub fn take_attachment(&mut self) -> Result<Attachment, DecodeError> {
        self.attachments.pop_front().ok_or(DecodeError::MissingAttachment)
    }

    pub fn remaining_bytes(&self) -> usize {
        self.bytes.len() - self.position
    }

    pub fn remaining_attachments(&self) -> usize {
        self.attachments.len()
    }

    pub fn is_at_end(&self) -> bool {
        self.remaining_bytes() == 0
    }
}

macro_rules! impl_number {
    ($($type:ty),*) => {
        $(
            impl Encode for $type {
                #[inline]
                fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
                    encoder.append_bytes(&self.to_ne_bytes());
                    Ok(())
                }

                fn encode_slice(elements: &[Self], encoder: &mut Encoder) -> Result<(), EncodeError> {
                    let byte_count = elements.len().checked_mul(size_of::<Self>()).ok_or(EncodeError::SizeTooLarge(elements.len()))?;
                    encoder.bytes.reserve(byte_count);
                    for element in elements {
                        encoder.bytes.extend_from_slice(&element.to_ne_bytes());
                    }
                    Ok(())
                }

                fn encode_vec(elements: Vec<Self>, encoder: &mut Encoder) -> Result<(), EncodeError> {
                    elements.as_slice().encode(encoder)
                }
            }

            impl Decode for $type {
                const MIN_ENCODED_SIZE: usize = size_of::<$type>();

                #[inline]
                fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
                    let bytes = decoder.read_bytes(size_of::<$type>())?;
                    Ok(<$type>::from_ne_bytes(bytes.try_into().map_err(|_| DecodeError::UnexpectedEnd)?))
                }

                fn decode_vec(decoder: &mut Decoder<'_>, size: usize) -> Result<Vec<Self>, DecodeError> {
                    let byte_count = size.checked_mul(size_of::<$type>()).ok_or(DecodeError::SizeTooLarge(size))?;
                    let bytes = decoder.read_bytes(byte_count)?;
                    Ok(bytes.as_chunks::<{ size_of::<$type>() }>().0.iter()
                        .map(|&chunk| <$type>::from_ne_bytes(chunk))
                        .collect())
                }
            }
        )*
    };
}

impl_number!(u16, u32, u64, i8, i16, i32, i64, f32, f64);

impl Encode for u8 {
    #[inline]
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.append_bytes(&[*self]);
        Ok(())
    }

    fn encode_slice(elements: &[Self], encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.append_bytes(elements);
        Ok(())
    }

    fn encode_vec(elements: Vec<Self>, encoder: &mut Encoder) -> Result<(), EncodeError> {
        elements.as_slice().encode(encoder)
    }
}

impl Decode for u8 {
    const MIN_ENCODED_SIZE: usize = 1;

    #[inline]
    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Ok(decoder.read_bytes(1)?[0])
    }

    fn decode_vec(decoder: &mut Decoder<'_>, size: usize) -> Result<Vec<Self>, DecodeError> {
        Ok(decoder.read_bytes(size)?.to_vec())
    }
}

// NB: A size_t encodes as the 64-bit number it is on every target Ladybird supports.
impl Encode for usize {
    #[inline]
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        (*self as u64).encode(encoder)
    }
}

impl Decode for usize {
    const MIN_ENCODED_SIZE: usize = 8;

    #[inline]
    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        usize::try_from(decoder.decode::<u64>()?).map_err(|_| DecodeError::InvalidValue("size_t"))
    }

    fn decode_vec(decoder: &mut Decoder<'_>, size: usize) -> Result<Vec<Self>, DecodeError> {
        let byte_count = size.checked_mul(8).ok_or(DecodeError::SizeTooLarge(size))?;
        let bytes = decoder.read_bytes(byte_count)?;
        bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|&chunk| usize::try_from(u64::from_ne_bytes(chunk)).map_err(|_| DecodeError::InvalidValue("size_t")))
            .collect()
    }
}

impl Encode for bool {
    #[inline]
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        u8::from(*self).encode(encoder)
    }
}

impl Decode for bool {
    const MIN_ENCODED_SIZE: usize = 1;

    #[inline]
    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        match decoder.decode::<u8>()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(DecodeError::InvalidBoolean(other)),
        }
    }
}

impl Encode for () {
    fn encode(&self, _: &mut Encoder) -> Result<(), EncodeError> {
        Ok(())
    }
}

impl Decode for () {
    fn decode(_: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Ok(())
    }
}

/// `String` and `StringView`: the size of the UTF-8 bytes, then the bytes.
impl Encode for str {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        self.as_bytes().encode(encoder)
    }
}

impl Encode for String {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        self.as_str().encode(encoder)
    }
}

impl Decode for String {
    const MIN_ENCODED_SIZE: usize = 4;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let size = decoder.decode_size()?;
        let bytes = decoder.read_bytes(size)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| DecodeError::InvalidUtf8)
    }
}

/// C++ `String`: UTF-8 bytes that may include lone surrogate encodings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Utf8String(Vec<u8>);

impl Utf8String {
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, DecodeError> {
        validate_utf8(&bytes)?;
        Ok(Self(bytes))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }

    pub fn as_str(&self) -> Result<&str, std::str::Utf8Error> {
        std::str::from_utf8(&self.0)
    }

    pub fn into_string(self) -> Result<String, std::string::FromUtf8Error> {
        String::from_utf8(self.0)
    }
}

impl From<&str> for Utf8String {
    fn from(string: &str) -> Self {
        Self(string.as_bytes().to_vec())
    }
}

impl From<String> for Utf8String {
    fn from(string: String) -> Self {
        Self(string.into_bytes())
    }
}

impl From<&ak::Utf16String> for Utf8String {
    fn from(string: &ak::Utf16String) -> Self {
        Self(ak::Utf16View::from(string.as_units()).to_wtf8())
    }
}

impl From<Utf8String> for ak::Utf16String {
    fn from(string: Utf8String) -> Self {
        Self::from_wtf8(&string.0).expect("a Utf8String has valid bytes")
    }
}

impl Encode for Utf8String {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        self.as_bytes().encode(encoder)
    }
}

impl Decode for Utf8String {
    const MIN_ENCODED_SIZE: usize = 4;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let size = decoder.decode_size()?;
        let bytes = decoder.read_bytes(size)?;
        validate_utf8(bytes)?;
        Ok(Self(bytes.to_vec()))
    }
}

/// `ByteString`: bytes in no particular encoding, which go as `String` does.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ByteString(pub Vec<u8>);

impl Encode for ByteString {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        self.0.as_slice().encode(encoder)
    }
}

impl Decode for ByteString {
    const MIN_ENCODED_SIZE: usize = 4;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let size = decoder.decode_size()?;
        Ok(Self(decoder.read_bytes(size)?.to_vec()))
    }
}

/// Validates bytes as `Utf8View::validate()` does, including lonely surrogates.
pub fn validate_utf8(bytes: &[u8]) -> Result<(), DecodeError> {
    ak::validate_wtf8(bytes).then_some(()).ok_or(DecodeError::InvalidUtf8)
}

/// `Utf16String`: whether its code units are stored as Latin-1 bytes, their count, then the code units.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Utf16String(pub Vec<u16>);

impl From<&str> for Utf16String {
    fn from(string: &str) -> Self {
        Self(ak::utf16_from_utf8(string))
    }
}

impl From<&ak::Utf16String> for Utf16String {
    fn from(string: &ak::Utf16String) -> Self {
        Self(ak::Utf16View::from(string.as_units()).to_utf16())
    }
}

impl From<Utf16String> for ak::Utf16String {
    fn from(string: Utf16String) -> Self {
        Self::from_utf16(&string.0)
    }
}

impl Utf16String {
    pub fn to_string_lossy(&self) -> String {
        ak::Utf16View::Utf16(&self.0).to_utf8()
    }
}

impl Encode for Utf16String {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        ak::Utf16View::Utf16(&self.0).encode(encoder)
    }
}

impl Encode for ak::Utf16String {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        ak::Utf16View::from(self.as_units()).encode(encoder)
    }
}

impl Encode for ak::Utf16View<'_> {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        let length = u32::try_from(self.len()).map_err(|_| EncodeError::SizeTooLarge(self.len()))?;
        let is_latin1 = self.fits_in_latin1();
        // Allocate for the header and payload together. Only a wide
        // view of Latin-1 text needs a conversion.
        let bytes = self.as_storage_bytes();
        let size = if is_latin1 { self.len() } else { bytes.len() };
        encoder.bytes.reserve(Utf16String::MIN_ENCODED_SIZE + size);
        is_latin1.encode(encoder)?;
        length.encode(encoder)?;
        match self {
            Self::Utf16(units) if is_latin1 => encoder.bytes.extend(units.iter().map(|&unit| unit as u8)),
            _ => encoder.append_bytes(bytes),
        }
        Ok(())
    }
}

enum EncodedString<'a> {
    Latin1(&'a [u8]),
    Utf16(&'a [[u8; 2]]),
}

fn decode_string_units<'a>(decoder: &mut Decoder<'a>) -> Result<EncodedString<'a>, DecodeError> {
    let is_latin1 = decoder.decode::<bool>()?;
    let length = decoder.decode_size()?;
    if length > ak::MAX_LENGTH_IN_CODE_UNITS {
        return Err(DecodeError::SizeTooLarge(length));
    }
    if is_latin1 {
        return Ok(EncodedString::Latin1(decoder.read_bytes(length)?));
    }
    let byte_count = length.checked_mul(2).ok_or(DecodeError::SizeTooLarge(length))?;
    let bytes = decoder.read_bytes(byte_count)?;
    Ok(EncodedString::Utf16(bytes.as_chunks::<2>().0))
}

impl Decode for Utf16String {
    const MIN_ENCODED_SIZE: usize = 5;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Ok(Self(match decode_string_units(decoder)? {
            EncodedString::Latin1(bytes) => ak::Utf16View::Latin1(bytes).to_utf16(),
            EncodedString::Utf16(units) => units.iter().copied().map(u16::from_ne_bytes).collect(),
        }))
    }
}

impl Decode for ak::Utf16String {
    const MIN_ENCODED_SIZE: usize = Utf16String::MIN_ENCODED_SIZE;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Ok(match decode_string_units(decoder)? {
            EncodedString::Latin1(bytes) => Self::from_latin1(bytes),
            EncodedString::Utf16(units) => Self::from_utf16_ne_bytes(units),
        })
    }
}

/// `Vector` and spans: the size, then the elements.
impl<T: Encode> Encode for [T] {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode_size(self.len())?;
        T::encode_slice(self, encoder)
    }
}

impl<T: Encode> Encode for Vec<T> {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        self.as_slice().encode(encoder)
    }

    fn encode_owned(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        T::encode_vec(self, encoder)
    }
}

impl<T: Decode> Decode for Vec<T> {
    const MIN_ENCODED_SIZE: usize = 4;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let size = decoder.decode_size()?;
        T::decode_vec(decoder, size)
    }
}

fn decode_elements<T: Decode>(decoder: &mut Decoder<'_>, size: usize) -> Result<Vec<T>, DecodeError> {
    if T::MIN_ENCODED_SIZE != 0 && size > decoder.remaining_bytes() / T::MIN_ENCODED_SIZE {
        return Err(DecodeError::UnexpectedEnd);
    }
    let mut elements = Vec::new();
    for _ in 0..size {
        let element = decoder.decode()?;
        if elements.len() == elements.capacity() {
            // NB: Grow only after decoding an element, independently of the peer's count.
            elements.try_reserve(1).map_err(|_| DecodeError::AllocationFailed)?;
        }
        elements.push(element);
    }
    Ok(elements)
}

/// `Array`: the size, which must match, then the elements.
impl<T: Encode, const N: usize> Encode for [T; N] {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        self.as_slice().encode(encoder)
    }

    fn encode_owned(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode_size(N)?;
        for element in self {
            element.encode_owned(encoder)?;
        }
        Ok(())
    }
}

impl<T: Decode, const N: usize> Decode for [T; N] {
    const MIN_ENCODED_SIZE: usize = 4;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let size = decoder.decode_size()?;
        if size != N {
            return Err(DecodeError::InvalidValue("Array size"));
        }
        let elements = T::decode_vec(decoder, N)?;
        elements.try_into().map_err(|_| DecodeError::InvalidValue("Array size"))
    }
}

/// `Optional`: whether there is a value, then the value.
impl<T: Encode> Encode for Option<T> {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        self.is_some().encode(encoder)?;
        if let Some(value) = self {
            value.encode(encoder)?;
        }
        Ok(())
    }

    fn encode_owned(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        self.is_some().encode(encoder)?;
        if let Some(value) = self {
            value.encode_owned(encoder)?;
        }
        Ok(())
    }
}

impl<T: Decode> Decode for Option<T> {
    const MIN_ENCODED_SIZE: usize = 1;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        if decoder.decode::<bool>()? {
            return Ok(Some(decoder.decode()?));
        }
        Ok(None)
    }
}

/// A boxed value goes as the value.
impl<T: Encode + ?Sized> Encode for Box<T> {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        (**self).encode(encoder)
    }
}

impl<T: Decode> Decode for Box<T> {
    const MIN_ENCODED_SIZE: usize = T::MIN_ENCODED_SIZE;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Ok(Self::new(decoder.decode()?))
    }
}

/// A shared value goes as the value, and decodes to one of its own.
impl<T: Encode + ?Sized> Encode for std::sync::Arc<T> {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        (**self).encode(encoder)
    }
}

impl<T: Decode> Decode for std::sync::Arc<T> {
    const MIN_ENCODED_SIZE: usize = T::MIN_ENCODED_SIZE;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Ok(Self::new(decoder.decode()?))
    }
}

/// A shared or boxed slice goes as a `Vector` and decodes to one of its own.
impl<T: Decode> Decode for std::sync::Arc<[T]> {
    const MIN_ENCODED_SIZE: usize = Vec::<T>::MIN_ENCODED_SIZE;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Ok(decoder.decode::<Vec<T>>()?.into())
    }
}

impl<T: Decode> Decode for Box<[T]> {
    const MIN_ENCODED_SIZE: usize = Vec::<T>::MIN_ENCODED_SIZE;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Ok(decoder.decode::<Vec<T>>()?.into_boxed_slice())
    }
}

/// `IPC::File`: a file descriptor, which goes as an attachment.
#[derive(Debug)]
pub struct File(pub OwnedDescriptor);

impl File {
    /// The rest of the file, from where it was read up to.
    pub fn read_to_end(self) -> std::io::Result<Vec<u8>> {
        let mut contents = Vec::new();
        std::io::Read::read_to_end(&mut std::fs::File::from(self.0), &mut contents)?;
        Ok(contents)
    }
}

impl Encode for File {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        let fd = self.0.try_clone().map_err(EncodeError::Attachment)?;
        #[cfg(unix)]
        encoder.append_attachment(Attachment::from_fd(fd).map_err(EncodeError::Attachment)?);
        #[cfg(windows)]
        encoder.append_attachment(Attachment::from_descriptor(fd));
        Ok(())
    }

    fn encode_owned(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        #[cfg(unix)]
        encoder.append_attachment(Attachment::from_fd(self.0).map_err(EncodeError::Attachment)?);
        #[cfg(windows)]
        encoder.append_attachment(Attachment::from_descriptor(self.0));
        Ok(())
    }
}

impl Decode for File {
    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let attachment = decoder.take_attachment()?;
        #[cfg(windows)]
        return Ok(Self(attachment.into_descriptor()));
        #[cfg(unix)]
        Ok(Self(
            attachment
                .into_fd()
                .map_err(|error| DecodeError::Attachment(error.to_string()))?,
        ))
    }
}

/// A message of an endpoint, which goes as the endpoint's magic number, the message's ID and the message's fields.
pub trait EndpointMessage: Encode {
    const ENDPOINT_MAGIC: u32;
    const MESSAGE_ID: i32;
    /// The type of the endpoint that the message belongs to.
    type Endpoint;

    fn encode_message(self) -> Result<(Vec<u8>, Vec<Attachment>), EncodeError>
    where
        Self: Sized,
    {
        self.encode_message_with_capacity(0)
    }

    /// Reserve room for the entire message, including its header, before encoding it.
    fn encode_message_with_capacity(self, capacity: usize) -> Result<EncodedMessage, EncodeError>
    where
        Self: Sized,
    {
        let mut encoder = Encoder::with_bytes(Vec::with_capacity(capacity));
        encoder.encode(&MessageHeader::of::<Self>())?;
        encoder.encode_owned(self)?;
        Ok(encoder.finish())
    }
}

/// A synchronous message, and the message that answers it.
pub trait SyncMessage: EndpointMessage {
    type Response: EndpointMessage + Decode;
}

/// A request whose response comes when the peer has it, and goes to a callback.
pub trait AsyncMessage: EndpointMessage {
    type Response: EndpointMessage + Decode;
}

// A caller that needs the answer on the spot can also wait for an asynchronous reply.
impl<Request: AsyncMessage> SyncMessage for Request {
    type Response = Request::Response;
}

/// An endpoint that Rust alone speaks: the messages it receives, and what handles them.
pub trait Endpoint: 'static {
    const MAGIC: u32;
    /// `ChannelEnd<MAGIC>`, for a holder that receives the messages of this endpoint.
    type End: From<TransportHandle> + Into<TransportHandle>;
    type Message;
    type Handler: ?Sized;

    /// Decodes a message of this endpoint, allowing unused bytes and attachments as C++ does.
    fn decode(message: ReceivedMessage) -> Result<Self::Message, DecodeError>;

    /// Answers with the encoded response of a synchronous message, unless its handler answers `reply_to` later, as that
    /// of an asynchronous request does.
    fn handle(
        handler: &mut Self::Handler,
        message: Self::Message,
        reply_to: ReplyTo,
    ) -> Result<Option<EncodedMessage>, DispatchError>;

    fn peer_disconnected(handler: &mut Self::Handler);
}

/// What a message starts with: `IPC::MessageHeader`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct MessageHeader {
    pub endpoint_magic: u32,
    pub message_id: i32,
    /// The number that the sender of a request gave it, which the response carries back. 0 in any other message.
    pub request_id: u64,
}

/// The message ID of a response, on any endpoint, that says that the peer let go of the request without answering it.
pub const ABANDONED_REQUEST_MESSAGE_ID: i32 = 0;
/// The message ID, on the endpoint of a request, that says that the peer waits for the response no longer:
/// `IPC::CANCELLED_REQUEST_MESSAGE_ID`.
pub const CANCELLED_REQUEST_MESSAGE_ID: i32 = -1;

impl MessageHeader {
    pub const SIZE: usize = 16;

    pub fn of<Message: EndpointMessage>() -> Self {
        Self {
            endpoint_magic: Message::ENDPOINT_MAGIC,
            message_id: Message::MESSAGE_ID,
            request_id: 0,
        }
    }

    pub fn read(message: &[u8]) -> Option<Self> {
        Decoder::new(message, []).decode().ok()
    }
}

/// Numbers an encoded request or response. Panics if the message does not start with a header.
pub fn set_request_id(message: &mut [u8], request_id: u64) {
    message[MessageHeader::SIZE - size_of::<u64>()..MessageHeader::SIZE].copy_from_slice(&request_id.to_ne_bytes());
}

/// Reads the endpoint magic number and message ID that a message starts with, and passes over the rest of its header.
pub fn decode_message_header(decoder: &mut Decoder<'_>) -> Result<(u32, i32), DecodeError> {
    let header = decoder.decode::<MessageHeader>()?;
    Ok((header.endpoint_magic, header.message_id))
}

/// A message as it goes to a transport: its bytes, which start with its header, and its attachments.
pub type EncodedMessage = (Vec<u8>, Vec<Attachment>);

/// What a peer did that it must not do, for which its connection is closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Misbehavior(pub &'static str);

/// Why the stub of an endpoint did not get to answer a message.
#[derive(Debug)]
pub enum DispatchError {
    Decode(DecodeError),
    Misbehavior(Misbehavior),
    EncodeResponse(EncodeError),
}

impl From<DecodeError> for DispatchError {
    fn from(error: DecodeError) -> Self {
        Self::Decode(error)
    }
}

impl From<Misbehavior> for DispatchError {
    fn from(misbehavior: Misbehavior) -> Self {
        Self::Misbehavior(misbehavior)
    }
}

impl From<EncodeError> for DispatchError {
    fn from(error: EncodeError) -> Self {
        Self::EncodeResponse(error)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::fd::OwnedFd;

    fn round_trip<T: Encode + Decode>(value: &T) -> (T, Vec<u8>) {
        let mut encoder = Encoder::new();
        encoder.encode(value).unwrap();
        let (bytes, attachments) = encoder.finish();
        let mut decoder = Decoder::new(&bytes, attachments);
        let decoded = decoder.decode().unwrap();
        assert!(decoder.is_at_end());
        (decoded, bytes)
    }

    #[test]
    fn sizes_are_bounded_before_contents_and_only_within_the_value() {
        let mut encoder = Encoder::new();
        encoder.encode("123456789").unwrap();
        encoder.encode(&None::<String>).unwrap();
        encoder.encode("123456789").unwrap();
        let (bytes, _) = encoder.finish();
        let mut decoder = Decoder::new(&bytes, []);
        assert_eq!(
            decoder.decode_with_max_size::<String>(8),
            Err(DecodeError::SizeTooLarge(9))
        );
        let mut decoder = Decoder::new(&bytes, []);
        assert_eq!(decoder.decode_with_max_size::<String>(9).unwrap(), "123456789");
        assert_eq!(decoder.decode_with_max_size::<Option<String>>(4).unwrap(), None);
        assert_eq!(decoder.decode::<String>().unwrap(), "123456789");
    }

    #[test]
    fn numbers_go_as_their_bytes() {
        let (value, bytes) = round_trip(&0x0102_0304u32);
        assert_eq!(value, 0x0102_0304);
        assert_eq!(bytes, 0x0102_0304u32.to_ne_bytes());
        assert_eq!(round_trip(&-5i64).0, -5);
        assert_eq!(round_trip(&1.5f64).0, 1.5);
        assert_eq!(round_trip(&usize::MAX).1.len(), 8);
    }

    #[test]
    fn numeric_vectors_decode_from_one_payload() {
        macro_rules! check {
            ($($type:ty),*) => {$(
                let values: Vec<$type> = vec![0 as $type, 1 as $type, <$type>::MIN, <$type>::MAX];
                let (decoded, bytes) = round_trip(&values);
                assert_eq!(decoded, values);
                let mut expected = 4u32.to_ne_bytes().to_vec();
                for value in &values {
                    expected.extend_from_slice(&value.to_ne_bytes());
                }
                assert_eq!(bytes, expected);
                let mut encoder = Encoder::new();
                encoder.encode_owned(values.clone()).unwrap();
                assert_eq!(encoder.finish().0, bytes);
                for length in 4..bytes.len() {
                    assert!(Decoder::new(&bytes[..length], []).decode::<Vec<$type>>().is_err());
                }
                assert!(Decoder::new(&0u32.to_ne_bytes(), []).decode::<Vec<$type>>().unwrap().is_empty());
                assert!(<$type>::decode_vec(&mut Decoder::new(&[], []), usize::MAX).is_err());
            )*};
        }
        check!(u8, u16, u32, u64, i8, i16, i32, i64, f32, f64, usize);
    }

    #[test]
    fn booleans_go_as_one_byte_and_must_be_zero_or_one() {
        assert_eq!(round_trip(&true).1, [1]);
        let mut decoder = Decoder::new(&[2], []);
        assert_eq!(decoder.decode::<bool>(), Err(DecodeError::InvalidBoolean(2)));
    }

    #[test]
    fn strings_go_as_their_size_and_bytes() {
        let (value, bytes) = round_trip(&"héllo".to_string());
        assert_eq!(value, "héllo");
        let mut expected = 6u32.to_ne_bytes().to_vec();
        expected.extend_from_slice("héllo".as_bytes());
        assert_eq!(bytes, expected);

        let mut invalid = 1u32.to_ne_bytes().to_vec();
        invalid.push(0xff);
        assert_eq!(
            Decoder::new(&invalid, []).decode::<String>(),
            Err(DecodeError::InvalidUtf8)
        );
    }

    #[test]
    fn cpp_strings_preserve_lone_surrogates() {
        for bytes in [b"".as_slice(), "héllo".as_bytes(), b"a\xed\xa0\x80\xed\xbf\xbfb"] {
            let value = Utf8String::from_bytes(bytes.to_vec()).unwrap();
            let (decoded, encoded) = round_trip(&value);
            assert_eq!(decoded.as_bytes(), bytes);
            assert_eq!(&encoded[4..], bytes);
            assert_eq!(decoded.as_str().is_ok(), std::str::from_utf8(bytes).is_ok());
            match decoded.into_string() {
                Ok(string) => assert_eq!(string.as_bytes(), bytes),
                Err(error) => assert_eq!(error.into_bytes(), bytes),
            }
            assert_eq!(value.into_bytes(), bytes);
        }
        assert_eq!(Utf8String::from("héllo").as_str(), Ok("héllo"));
        assert_eq!(Utf8String::from("hello".to_string()).into_string().unwrap(), "hello");
        for bytes in [
            b"\xff".as_slice(),
            b"\xc0\x80",
            b"\xed\xa0",
            b"\xed\xa0\x80\xff",
            b"\xf4\x90\x80\x80",
        ] {
            assert_eq!(Utf8String::from_bytes(bytes.to_vec()), Err(DecodeError::InvalidUtf8));
            let mut encoder = Encoder::new();
            encoder.encode(bytes).unwrap();
            assert_eq!(
                Decoder::new(&encoder.finish().0, []).decode::<Utf8String>(),
                Err(DecodeError::InvalidUtf8)
            );
        }
    }

    #[test]
    fn utf8_validation_accepts_lonely_surrogates() {
        assert_eq!(validate_utf8("héllo".as_bytes()), Ok(()));
        assert_eq!(validate_utf8(b"a\xed\xa0\x80\xed\xbf\xbfb"), Ok(()));
        for bytes in [
            b"\xed\xa0".as_slice(),
            b"\xed\xa0\x80\xff",
            b"\xc0\x80",
            b"\xf4\x90\x80\x80",
        ] {
            assert_eq!(validate_utf8(bytes), Err(DecodeError::InvalidUtf8));
        }
    }

    #[test]
    fn utf16_strings_go_as_latin1_bytes_when_they_can() {
        let (value, bytes) = round_trip(&Utf16String::from("ab"));
        assert_eq!(value.to_string_lossy(), "ab");
        assert_eq!(bytes, [1, 2, 0, 0, 0, b'a', b'b']);

        for units in [vec![], vec![0x7f], vec![0x80, 0xe9, 0xff], vec![0x100, 0xd800, 0xffff]] {
            let value = Utf16String(units.clone());
            let (decoded, bytes) = round_trip(&value);
            assert_eq!(decoded, value);
            let is_latin1 = units.iter().all(|&unit| unit <= 0xff);
            let mut expected = vec![u8::from(is_latin1)];
            expected.extend_from_slice(&(units.len() as u32).to_ne_bytes());
            for unit in units {
                if is_latin1 {
                    expected.push(unit as u8);
                } else {
                    expected.extend_from_slice(&unit.to_ne_bytes());
                }
            }
            assert_eq!(bytes, expected);
        }
    }

    #[test]
    fn borrowed_strings_have_the_same_wire_format_and_reject_truncation() {
        let bytes = [0, 0x7f, 0x80, 0xff];
        let narrow = [0, 0x7f, 0x80, 0xff];
        let wide = [0x100, 0xd800, 0, 0xdc00, 0xd83d, 0xde00];
        for view in [
            ak::Utf16View::Latin1(&bytes),
            ak::Utf16View::Utf16(&narrow),
            ak::Utf16View::Utf16(&wide),
        ] {
            let mut encoder = Encoder::new();
            encoder.encode(&view).unwrap();
            let (encoded, attachments) = encoder.finish();
            let (value, expected) = round_trip(&Utf16String(view.to_utf16()));
            assert_eq!(encoded, expected);
            assert_eq!(value.to_string_lossy(), String::from_utf16_lossy(&view.to_utf16()));
            let mut decoder = Decoder::new(&encoded, attachments);
            assert_eq!(decoder.decode::<Utf16String>().unwrap(), value);
            assert!(decoder.is_at_end());
            for end in 0..encoded.len() {
                let mut decoder = Decoder::new(&encoded[..end], []);
                assert_eq!(decoder.decode::<Utf16String>(), Err(DecodeError::UnexpectedEnd));
            }
        }
    }

    #[test]
    fn strings_survive_conversion_at_vector_boundaries() {
        for length in [7, 15, 16, 31, 32, 63, 64, 65, 257] {
            let text = "a".repeat(length) + "é文📺";
            let string = Utf16String::from(text.as_str());
            assert_eq!(string.0, text.encode_utf16().collect::<Vec<_>>());
            assert_eq!(string.to_string_lossy(), text);
            let mut bytes = vec![b'a'; length];
            bytes.extend_from_slice(b"\xed\xa0\x80");
            assert!(validate_utf8(&bytes).is_ok());
            bytes.push(0x80);
            assert_eq!(validate_utf8(&bytes), Err(DecodeError::InvalidUtf8));
        }
    }

    #[test]
    fn optionals_and_vectors_compose() {
        let value: Vec<Option<u16>> = vec![Some(1), None, Some(3)];
        assert_eq!(round_trip(&value).0, value);
        let array = [1u8, 2, 3];
        assert_eq!(round_trip(&array).0, array);
    }

    #[test]
    fn boxed_values_go_as_their_values() {
        let value: Option<Box<[u8; 3]>> = Some(Box::new([1, 2, 3]));
        let (decoded, bytes) = round_trip(&value);
        assert_eq!(decoded, value);
        assert_eq!(bytes, round_trip(&Some([1u8, 2, 3])).1);
    }

    #[test]
    fn shared_values_go_as_their_values() {
        let value = std::sync::Arc::new(vec![1u16, 2, 3]);
        let (decoded, bytes) = round_trip(&value);
        assert_eq!(decoded, value);
        assert_eq!(bytes, round_trip(&*value).1);
        let shared_slice: std::sync::Arc<[u16]> = std::sync::Arc::from(vec![1u16, 2, 3]);
        let mut encoder = Encoder::new();
        encoder.encode(&shared_slice).unwrap();
        assert_eq!(encoder.finish().0, bytes);
    }

    #[test]
    fn large_byte_buffers_go_as_their_size_and_bytes() {
        let buffer: Vec<u8> = (0..64 * 1024 * 1024 + 1).map(|index| index as u8).collect();
        let (decoded, bytes) = round_trip(&buffer);
        assert_eq!(decoded, buffer);
        assert_eq!(bytes[..4], (buffer.len() as u32).to_ne_bytes());
        assert_eq!(bytes[4..], buffer);
        drop(buffer);
        let mut encoder = Encoder::new();
        encoder.encode_owned(decoded).unwrap();
        assert_eq!(encoder.finish().0, bytes);
    }

    #[test]
    fn sizes_are_bounded_by_the_remaining_input() {
        let bytes = u32::MAX.to_ne_bytes();
        assert_eq!(Decoder::new(&bytes, []).decode_size(), Err(DecodeError::UnexpectedEnd));
        let bytes = [1, 0, 0, 0, 42];
        let mut decoder = Decoder::new(&bytes, []);
        assert_eq!(decoder.decode_size(), Ok(1));
        assert_eq!(decoder.decode::<u8>(), Ok(42));
    }

    #[test]
    fn truncated_input_is_refused() {
        let bytes = 4u32.to_ne_bytes();
        assert_eq!(
            Decoder::new(&bytes, []).decode::<Vec<u8>>(),
            Err(DecodeError::UnexpectedEnd)
        );
        assert_eq!(
            Decoder::new(&[1, 2], []).decode::<u32>(),
            Err(DecodeError::UnexpectedEnd)
        );
    }

    #[test]
    fn vector_counts_must_fit_the_element_encoding() {
        let mut bytes = (64 * 1024 * 1024u32).to_ne_bytes().to_vec();
        bytes.resize(1024 * 1024, 0);
        assert_eq!(
            Decoder::new(&bytes, []).decode::<Vec<String>>(),
            Err(DecodeError::UnexpectedEnd)
        );
        let mut bytes = 2u32.to_ne_bytes().to_vec();
        bytes.extend_from_slice(&1u64.to_ne_bytes());
        assert_eq!(
            Decoder::new(&bytes, []).decode::<Vec<u64>>(),
            Err(DecodeError::UnexpectedEnd)
        );
    }

    #[test]
    fn vectors_grow_as_elements_decode() {
        let value = vec!["a".to_string(); 100];
        let decoded = round_trip(&value).0;
        assert_eq!(decoded, value);
        assert!(decoded.capacity() <= value.len() * 2);

        let (reader, writer) = std::io::pipe().unwrap();
        let bytes = 1u32.to_ne_bytes();
        let attachments = [Attachment::from_fd(OwnedFd::from(writer)).unwrap()];
        let files = Decoder::new(&bytes, attachments).decode::<Vec<File>>().unwrap();
        assert_eq!(files.len(), 1);
        drop(files);
        drop(reader);
        assert!(matches!(
            Decoder::new(&bytes, []).decode::<Vec<File>>(),
            Err(DecodeError::UnexpectedEnd)
        ));
    }

    #[test]
    fn a_vector_of_custom_types_decodes_before_reserving() {
        struct LargeValue([u8; 8192]);
        impl Decode for LargeValue {
            fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
                decoder.decode::<bool>()?;
                Ok(Self([0; 8192]))
            }
        }
        let mut bytes = 1024u32.to_ne_bytes().to_vec();
        bytes.resize(4 + 1024, 2);
        assert!(matches!(
            Decoder::new(&bytes, []).decode::<Vec<LargeValue>>(),
            Err(DecodeError::InvalidBoolean(2))
        ));
        let bytes = [1, 0, 0, 0, 1];
        let decoded = Decoder::new(&bytes, []).decode::<Vec<LargeValue>>().unwrap();
        assert_eq!(decoded.capacity(), 1);
        assert_eq!(decoded[0].0[0], 0);
    }

    #[derive(Debug, PartialEq, Encode, Decode)]
    struct Point {
        x: i32,
        y: u8,
    }

    #[derive(Debug, PartialEq, Encode, Decode)]
    struct Wrapper(u16, Option<Point>);

    #[derive(Debug, PartialEq, Encode, Decode)]
    struct Nothing;

    #[derive(Debug, PartialEq, Encode, Decode)]
    struct Pair<T> {
        first: T,
        second: T,
    }

    #[test]
    fn derived_structs_go_as_their_fields_in_order() {
        let point = Point { x: -2, y: 7 };
        let (decoded, bytes) = round_trip(&point);
        assert_eq!(decoded, point);
        let mut expected = (-2i32).to_ne_bytes().to_vec();
        expected.push(7);
        assert_eq!(bytes, expected);
        assert_eq!(Point::MIN_ENCODED_SIZE, 5);

        let wrapper = Wrapper(3, Some(Point { x: 1, y: 2 }));
        let (decoded, bytes) = round_trip(&wrapper);
        assert_eq!(decoded, wrapper);
        assert_eq!(bytes[..3], [3u16.to_ne_bytes()[0], 3u16.to_ne_bytes()[1], 1]);
        assert_eq!(bytes.len(), 2 + 1 + 5);
        assert_eq!(Wrapper::MIN_ENCODED_SIZE, 3);

        assert!(round_trip(&Nothing).1.is_empty());
        assert_eq!(Nothing::MIN_ENCODED_SIZE, 0);

        let pair = Pair { first: 1u32, second: 2 };
        assert_eq!(round_trip(&pair).0, pair);
        assert_eq!(Pair::<u32>::MIN_ENCODED_SIZE, 8);
    }

    #[derive(Debug, PartialEq, Encode, Decode)]
    #[ipc(validate = Self::validate)]
    struct Record {
        #[ipc(max_size = 4)]
        name: String,
        count: u32,
        #[ipc(skip = 42)]
        local: u64,
    }

    impl Record {
        fn validate(&self) -> Result<(), &'static str> {
            if self.count == 0 {
                return Err("Record::count");
            }
            Ok(())
        }
    }

    #[test]
    fn derived_fields_can_be_skipped_bounded_and_validated() {
        let record = |count, local| Record {
            name: "abc".into(),
            count,
            local,
        };
        let (decoded, bytes) = round_trip(&record(1, 7));
        assert_eq!(decoded, record(1, 42));
        assert_eq!(bytes.len(), 4 + 3 + 4);
        assert_eq!(Record::MIN_ENCODED_SIZE, 8);

        let mut encoder = Encoder::new();
        assert!(matches!(
            encoder.encode(&record(0, 0)),
            Err(EncodeError::InvalidValue("Record::count"))
        ));
        assert!(matches!(
            encoder.encode_owned(record(0, 0)),
            Err(EncodeError::InvalidValue("Record::count"))
        ));
        assert!(encoder.finish().0.is_empty());

        for (name, count, error) in [
            ("abc", 0u32, DecodeError::InvalidValue("Record::count")),
            ("abcde", 1, DecodeError::SizeTooLarge(5)),
        ] {
            let mut encoder = Encoder::new();
            encoder.encode(name).unwrap();
            encoder.encode(&count).unwrap();
            assert_eq!(Decoder::new(&encoder.finish().0, []).decode::<Record>(), Err(error));
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
    #[repr(i16)]
    enum Key {
        Escape = 27,
        Space = 32,
        Minus = -1,
    }

    #[test]
    fn derived_enums_of_unit_variants_go_as_their_repr() {
        let (decoded, bytes) = round_trip(&Key::Space);
        assert_eq!(decoded, Key::Space);
        assert_eq!(bytes, 32i16.to_ne_bytes());
        assert_eq!(round_trip(&Key::Escape).0, Key::Escape);
        assert_eq!(round_trip(&Key::Minus).0, Key::Minus);
        assert_eq!(Key::MIN_ENCODED_SIZE, 2);
        assert_eq!(
            Decoder::new(&28i16.to_ne_bytes(), []).decode::<Key>(),
            Err(DecodeError::InvalidValue("Key"))
        );
    }

    #[derive(Debug, PartialEq, Encode, Decode)]
    enum Shape {
        Empty,
        Circle(u8),
        Rectangle { width: u16, height: u16 },
    }

    #[test]
    fn other_derived_enums_go_as_their_variant_index_and_fields() {
        assert_eq!(round_trip(&Shape::Empty).1, [0]);
        let (decoded, bytes) = round_trip(&Shape::Circle(9));
        assert_eq!(decoded, Shape::Circle(9));
        assert_eq!(bytes, [1, 9]);
        let rectangle = Shape::Rectangle { width: 3, height: 4 };
        let (decoded, bytes) = round_trip(&rectangle);
        assert_eq!(decoded, rectangle);
        let mut expected = vec![2];
        expected.extend_from_slice(&3u16.to_ne_bytes());
        expected.extend_from_slice(&4u16.to_ne_bytes());
        assert_eq!(bytes, expected);
        assert_eq!(Shape::MIN_ENCODED_SIZE, 1);
        assert_eq!(
            Decoder::new(&[3], []).decode::<Shape>(),
            Err(DecodeError::InvalidValue("Shape"))
        );
    }

    #[derive(Encode, Decode)]
    struct CarriedFile {
        before: u8,
        file: File,
    }

    #[derive(Encode, Decode)]
    enum MaybeFile {
        Absent,
        Present(CarriedFile),
    }

    #[test]
    fn derived_types_move_their_files_when_owned() {
        use std::os::fd::AsRawFd;
        let (mut reader, writer) = std::io::pipe().unwrap();
        let descriptor = writer.as_raw_fd();
        let files = vec![
            MaybeFile::Absent,
            MaybeFile::Present(CarriedFile {
                before: 1,
                file: File(OwnedFd::from(writer)),
            }),
        ];
        let mut encoder = Encoder::new();
        encoder.encode_owned(files).unwrap();
        let (bytes, attachments) = encoder.finish();
        assert_eq!(attachments.len(), 1);
        let files = Decoder::new(&bytes, attachments).decode::<Vec<MaybeFile>>().unwrap();
        let [MaybeFile::Absent, MaybeFile::Present(CarriedFile { before: 1, file })] = files.as_slice() else {
            panic!("the files decode as they were encoded");
        };
        #[cfg(not(target_vendor = "apple"))]
        assert_eq!(file.0.as_raw_fd(), descriptor);
        #[cfg(target_vendor = "apple")]
        let _ = (file, descriptor);
        drop(files);
        assert_eq!(std::io::Read::read(&mut reader, &mut [0]).unwrap(), 0);
    }

    #[test]
    fn shared_and_boxed_slices_go_as_vectors() {
        let shared: std::sync::Arc<[u16]> = std::sync::Arc::from(vec![1u16, 2, 3]);
        let (decoded, bytes) = round_trip(&shared);
        assert_eq!(decoded, shared);
        assert_eq!(bytes, round_trip(&vec![1u16, 2, 3]).1);
        let boxed: Box<[String]> = vec!["a".to_string()].into_boxed_slice();
        assert_eq!(round_trip(&boxed).0, boxed);
    }

    #[test]
    fn files_go_as_attachments() {
        let (reader, writer) = std::io::pipe().unwrap();
        let mut encoder = Encoder::new();
        encoder.encode(&File(OwnedFd::from(writer))).unwrap();
        let (bytes, attachments) = encoder.finish();
        assert!(bytes.is_empty());
        assert_eq!(attachments.len(), 1);

        let mut decoder = Decoder::new(&bytes, attachments);
        let File(fd) = decoder.decode().unwrap();
        let mut writer = std::fs::File::from(fd);
        std::io::Write::write_all(&mut writer, b"x").unwrap();
        drop(writer);
        let mut buffer = Vec::new();
        std::io::Read::read_to_end(&mut std::fs::File::from(OwnedFd::from(reader)), &mut buffer).unwrap();
        assert_eq!(buffer, b"x");
    }

    #[test]
    fn owned_containers_move_their_files() {
        use std::os::fd::AsRawFd;
        let mut readers = Vec::new();
        let mut descriptors = Vec::new();
        let files: Vec<Option<[File; 1]>> = (0..32)
            .map(|_| {
                let (reader, writer) = std::io::pipe().unwrap();
                readers.push(reader);
                descriptors.push(writer.as_raw_fd());
                Some([File(OwnedFd::from(writer))])
            })
            .collect();
        let mut encoder = Encoder::new();
        encoder.encode_owned(files).unwrap();
        let (bytes, attachments) = encoder.finish();
        let mut decoder = Decoder::new(&bytes, attachments);
        assert_eq!(decoder.remaining_attachments(), 32);
        let files = decoder.decode::<Vec<Option<[File; 1]>>>().unwrap();
        assert_eq!(decoder.remaining_attachments(), 0);
        for (file, descriptor) in files.into_iter().zip(descriptors) {
            let [File(fd)] = file.unwrap();
            #[cfg(not(target_vendor = "apple"))]
            assert_eq!(fd.as_raw_fd(), descriptor);
            #[cfg(target_vendor = "apple")]
            let _ = descriptor;
            drop(fd);
        }
        for mut reader in readers {
            assert_eq!(std::io::Read::read(&mut reader, &mut [0]).unwrap(), 0);
        }
    }
}
