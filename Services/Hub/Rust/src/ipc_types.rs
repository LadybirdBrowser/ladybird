/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Rust decodes and routes the UI messages. The trailing arguments that belong to LibWebView are
//! decoded once by its C++ codecs.

use crate::rust_panic::abort_on_panic;
use ak::Span;
use libipc_rust::cpp_connection::RawAttachment;
use libipc_rust::{Attachment, Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};
use std::ffi::c_void;
use std::mem::MaybeUninit;

pub use crate::prompts::{
    CaptureAuthorization as WebView_CaptureAuthorization, CaptureDevice as WebView_CaptureDevice,
};
pub use libgfx_rust::IntSize as Gfx_IntSize;

#[allow(non_camel_case_types)]
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Encode, Decode)]
pub enum WebView_IsPrivate {
    No,
    Yes,
}

#[allow(non_camel_case_types)]
#[repr(i32)]
#[derive(Clone, Copy, PartialEq, Eq, Encode, Decode)]
pub enum Web_HTML_ActivateTab {
    Yes,
    No,
}

#[allow(non_camel_case_types)]
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub struct HTTP_Header {
    pub name: libipc_rust::wire::ByteString,
    pub value: libipc_rust::wire::ByteString,
}

#[repr(C)]
pub struct NativeArguments {
    object: *mut c_void,
    destroy: unsafe extern "C" fn(*mut c_void),
    encode: unsafe extern "C" fn(*const c_void, *mut c_void) -> bool,
}

impl Drop for NativeArguments {
    fn drop(&mut self) {
        // SAFETY: Each successful decoder supplies the destructor of the object it transfers.
        unsafe { (self.destroy)(self.object) };
    }
}

fn take_attachments(decoder: &mut Decoder<'_>) -> Result<Vec<Attachment>, DecodeError> {
    (0..decoder.remaining_attachments())
        .map(|_| decoder.take_attachment())
        .collect()
}

type DecodeArguments = unsafe extern "C" fn(Span<'_, u8>, Span<'_, RawAttachment>, *mut NativeArguments) -> bool;

impl NativeArguments {
    fn decode(decoder: &mut Decoder<'_>, decode: DecodeArguments) -> Result<Self, DecodeError> {
        let bytes = decoder.read_bytes(decoder.remaining_bytes())?;
        let attachments: Vec<_> = take_attachments(decoder)?
            .into_iter()
            .map(RawAttachment::from_attachment)
            .collect();
        let mut arguments = MaybeUninit::uninit();
        // SAFETY: The decoder takes all attachments even on error and only borrows the two spans.
        if !unsafe { decode(Span::new(bytes), Span::new(&attachments), arguments.as_mut_ptr()) } {
            return Err(DecodeError::InvalidValue("Invalid arguments for LibWebView"));
        }
        // SAFETY: Success means that the decoder wrote an owned object and its operations.
        Ok(unsafe { arguments.assume_init() })
    }

    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        // SAFETY: The matching encoder borrows the object and appends to the encoder during the call.
        if unsafe { (self.encode)(self.object, std::ptr::from_mut(encoder).cast()) } {
            Ok(())
        } else {
            Err(EncodeError::InvalidValue("Could not encode arguments for LibWebView"))
        }
    }
}

// A different type for each set of arguments keeps a handler from passing them to a different operation.
macro_rules! native_arguments {
    ($name:ident, $decode:ident) => {
        #[allow(non_camel_case_types)]
        pub struct $name(NativeArguments);

        impl $name {
            pub(super) fn as_ptr(&mut self) -> *mut c_void {
                self.0.object
            }
        }

        impl Decode for $name {
            fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
                unsafe extern "C" {
                    fn $decode(
                        bytes: Span<'_, u8>,
                        attachments: Span<'_, RawAttachment>,
                        result: *mut NativeArguments,
                    ) -> bool;
                }
                Ok(Self(NativeArguments::decode(decoder, $decode)?))
            }
        }

        impl Encode for $name {
            fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
                self.0.encode(encoder)
            }
        }
    };
}

// The part of an outgoing message or synchronous reply already encoded by LibWebView.
#[allow(non_camel_case_types)]
#[derive(Default)]
pub struct Native_Fields {
    bytes: Vec<u8>,
    attachments: Vec<Attachment>,
    are_too_big_to_send: bool,
}

impl Decode for Native_Fields {
    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            bytes: decoder.read_bytes(decoder.remaining_bytes())?.to_vec(),
            attachments: take_attachments(decoder)?,
            are_too_big_to_send: false,
        })
    }
}

impl Encode for Native_Fields {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        if !self.attachments.is_empty() {
            return Err(EncodeError::InvalidValue("Attachments require an owned message"));
        }
        encoder.append_bytes(&self.bytes);
        Ok(())
    }

    fn encode_owned(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        if self.are_too_big_to_send {
            return Err(EncodeError::InvalidValue("The fields are too big to send"));
        }
        encoder.append_bytes(&self.bytes);
        for attachment in self.attachments {
            encoder.append_attachment(attachment);
        }
        Ok(())
    }
}

/// # Safety
///
/// The encoder is lent to the C++ codec for this call and each descriptor or port is handed over once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hub_append_fields(
    encoder: *mut c_void,
    bytes: Span<'_, u8>,
    attachments: Span<'_, RawAttachment>,
) {
    abort_on_panic(|| {
        // SAFETY: The codec returns the encoder borrowed for the duration of encode.
        let encoder = unsafe { &mut *encoder.cast::<Encoder>() };
        encoder.append_bytes(bytes.as_slice());
        // SAFETY: C++ hands over each attachment.
        for attachment in unsafe { RawAttachment::take_all(attachments.as_slice()) } {
            encoder.append_attachment(attachment);
        }
    });
}

/// # Safety
///
/// `fields` must come from `Native_Fields::from_cpp()`, and each descriptor or port is handed over once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hub_set_reply_fields(
    fields: *mut c_void,
    are_too_big_to_send: bool,
    bytes: Span<'_, u8>,
    attachments: Span<'_, RawAttachment>,
) {
    abort_on_panic(|| {
        // SAFETY: The caller promises both.
        let (fields, attachments) = unsafe {
            (
                &mut *fields.cast::<Native_Fields>(),
                RawAttachment::take_all(attachments.as_slice()),
            )
        };
        *fields = Native_Fields {
            bytes: bytes.as_slice().to_vec(),
            attachments,
            are_too_big_to_send,
        };
    });
}

include!(concat!(env!("OUT_DIR"), "/endpoints.rs"));

impl Native_Fields {
    fn from_cpp(encode: impl FnOnce(*mut c_void)) -> Self {
        let mut fields = Self::default();
        encode(std::ptr::from_mut(&mut fields).cast());
        fields
    }
}

// A reply that LibWebView can keep until it has the fields to encode.
pub struct PendingReply(Box<dyn FnOnce(Native_Fields)>);

impl PendingReply {
    fn new(send: impl FnOnce(Native_Fields) + 'static) -> *mut Self {
        Box::into_raw(Box::new(Self(Box::new(send))))
    }
}

/// # Safety
///
/// C++ returns the pointer from PendingReply::new once, even if it abandons the request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hub_finish_reply(
    reply: *mut PendingReply,
    answered: bool,
    bytes: Span<'_, u8>,
    attachments: Span<'_, RawAttachment>,
) {
    abort_on_panic(|| {
        // SAFETY: C++ transfers the reply and all attachments.
        let reply = unsafe { Box::from_raw(reply) };
        let fields = Native_Fields {
            bytes: bytes.as_slice().to_vec(),
            attachments: unsafe { RawAttachment::take_all(attachments.as_slice()) },
            are_too_big_to_send: false,
        };
        if answered {
            (reply.0)(fields);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_fields_that_are_too_big_to_send_do_not_encode() {
        let fields = |are_too_big_to_send| {
            Native_Fields::from_cpp(|fields| {
                // SAFETY: The fields come from from_cpp(), and there are no attachments.
                unsafe { hub_set_reply_fields(fields, are_too_big_to_send, Span::new(b"fields"), Span::new(&[])) };
            })
        };
        let mut encoder = Encoder::new();
        encoder.encode_owned(fields(false)).unwrap();
        assert_eq!(encoder.finish().0, b"fields");
        assert!(Encoder::new().encode_owned(fields(true)).is_err());
    }
}
