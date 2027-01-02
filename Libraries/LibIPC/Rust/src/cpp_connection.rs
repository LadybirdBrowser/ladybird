/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Messages that Rust encodes and decodes on a connection whose transport C++ owns: what a C++ `IPC::Connection`
//! hands over undecoded, and what it posts for Rust.

#![allow(unsafe_code)]

#[cfg(not(windows))]
use core::ffi::c_int;
use core::ffi::c_void;
use core::marker::PhantomData;

use crate::attachment::Attachment;
use crate::reply::{CancellationCallback, ReplyTo};
use crate::wire::{
    Decode, DecodeError, Decoder, DispatchError, Encode, EncodeError, EncodedMessage, Encoder, EndpointMessage,
    MessageHeader, Misbehavior, SyncMessage, decode_message_header,
};

/// A Mach port name and its disposition on Apple, a handle or socket and its kind on Windows, and a descriptor elsewhere:
/// `IPC::RawAttachment`.
#[repr(C)]
pub struct RawAttachment {
    #[cfg(not(windows))]
    value: c_int,
    #[cfg(windows)]
    value: usize,
    disposition: u32,
}

impl RawAttachment {
    /// # Safety
    ///
    /// The raw attachment must hand over one owned descriptor or Mach right.
    unsafe fn into_attachment(self) -> Attachment {
        #[cfg(target_vendor = "apple")]
        {
            use crate::mach::{
                MACH_MSG_TYPE_MAKE_SEND, MACH_MSG_TYPE_MAKE_SEND_ONCE, MACH_MSG_TYPE_MOVE_RECEIVE,
                MACH_MSG_TYPE_MOVE_SEND_ONCE, MachPort, PortRight,
            };
            let right = match self.disposition {
                MACH_MSG_TYPE_MOVE_RECEIVE | MACH_MSG_TYPE_MAKE_SEND | MACH_MSG_TYPE_MAKE_SEND_ONCE => {
                    PortRight::Receive
                }
                MACH_MSG_TYPE_MOVE_SEND_ONCE => PortRight::SendOnce,
                _ => PortRight::Send,
            };
            Attachment::from_mach_port(MachPort::adopt(self.value as u32, right), self.disposition)
        }
        #[cfg(all(unix, not(target_vendor = "apple")))]
        {
            use std::os::fd::FromRawFd;
            // SAFETY: The caller hands over the descriptor.
            Attachment::from(unsafe { std::os::fd::OwnedFd::from_raw_fd(self.value) })
        }
        #[cfg(windows)]
        {
            use crate::transport_windows::{DescriptorKind, OwnedDescriptor};
            let kind = DescriptorKind::from_raw(self.disposition).expect("a raw attachment names a known kind");
            // SAFETY: The caller hands over the descriptor.
            Attachment::from_descriptor(unsafe { OwnedDescriptor::from_raw(self.value, kind) })
        }
    }

    /// # Safety
    ///
    /// Each of the raw attachments must hand over its descriptor or Mach right.
    pub unsafe fn take_all(raw: &[Self]) -> Vec<Attachment> {
        raw.iter()
            .map(|attachment| {
                let owned = Self {
                    value: attachment.value,
                    disposition: attachment.disposition,
                };
                // SAFETY: The caller hands over what each raw attachment names.
                unsafe { owned.into_attachment() }
            })
            .collect()
    }

    pub fn from_attachment(attachment: Attachment) -> Self {
        #[cfg(target_vendor = "apple")]
        {
            let (port, disposition) = attachment.into_mach_port();
            Self {
                value: core::mem::ManuallyDrop::new(port).name() as c_int,
                disposition,
            }
        }
        #[cfg(all(unix, not(target_vendor = "apple")))]
        {
            use std::os::fd::IntoRawFd;
            Self {
                value: attachment
                    .into_fd()
                    .expect("a Unix attachment is a descriptor")
                    .into_raw_fd(),
                disposition: 0,
            }
        }
        #[cfg(windows)]
        {
            let (value, kind) = attachment.into_raw();
            Self {
                value,
                disposition: kind as u32,
            }
        }
    }

    #[cfg(all(windows, not(any(test, feature = "local_handle_broker"))))]
    pub(crate) fn placeholder() -> Self {
        Self {
            value: 0,
            disposition: 0,
        }
    }
}

/// The bytes and the attachments of a value for C++ to decode, which takes the attachments over.
pub fn encode_for_cpp(value: impl Encode) -> Result<(Vec<u8>, Vec<RawAttachment>), EncodeError> {
    let mut encoder = Encoder::new();
    encoder.encode_owned(value)?;
    let (bytes, attachments) = encoder.finish();
    let attachments = attachments.into_iter().map(RawAttachment::from_attachment);
    Ok((bytes, attachments.collect()))
}

/// The response that a request waits for. Only `decode` is compiled for each type of response.
struct ExpectedResponse<'a> {
    endpoint_magic: u32,
    message_id: i32,
    decode: &'a mut dyn FnMut(&mut Decoder<'_>) -> Result<(), DecodeError>,
}

impl<'a> ExpectedResponse<'a> {
    fn new<R: EndpointMessage>(decode: &'a mut dyn FnMut(&mut Decoder<'_>) -> Result<(), DecodeError>) -> Self {
        Self {
            endpoint_magic: R::ENDPOINT_MAGIC,
            message_id: R::MESSAGE_ID,
            decode,
        }
    }
}

/// A message that a C++ connection received and hands over undecoded, with where what Rust makes of it goes:
/// `IPC::FfiRawMessage`.
#[repr(C)]
pub struct RawMessage<'a> {
    bytes_including_header: ak::Span<'a, u8>,
    attachments: ak::Span<'a, RawAttachment>,
    outcome: *mut c_void,
    respond: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>, ak::Span<'_, RawAttachment>),
    did_misbehave: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    make_reply_poster: Option<unsafe extern "C" fn(*mut c_void) -> FfiThreadSafeMessagePoster>,
}

impl RawMessage<'_> {
    /// Decodes the response to a request. None if the peer sent something else, for which the connection ends.
    ///
    /// # Safety
    ///
    /// As for `hand_to()`.
    pub unsafe fn into_response<R: EndpointMessage + Decode>(self) -> Option<R> {
        let mut response = None;
        let mut decode = |decoder: &mut Decoder<'_>| {
            response = Some(decoder.decode()?);
            Ok(())
        };
        let expected = ExpectedResponse::new::<R>(&mut decode);
        // SAFETY: Guaranteed by the caller.
        unsafe { self.decode_response(expected) };
        response
    }

    /// # Safety
    ///
    /// As for `hand_to()`.
    unsafe fn decode_response(self, expected: ExpectedResponse<'_>) {
        let decode = |bytes: &[u8], attachments, _| {
            let mut decoder = Decoder::new(bytes, attachments);
            if decode_message_header(&mut decoder)? != (expected.endpoint_magic, expected.message_id) {
                return Err(DecodeError::InvalidValue("response header").into());
            }
            (expected.decode)(&mut decoder)?;
            Ok(None)
        };
        // SAFETY: Guaranteed by the caller.
        unsafe { self.hand_to(decode) };
    }

    /// Has `dispatch`, the dispatcher of the message's endpoint over a stub, decode the message and hand it to that
    /// stub. The connection gets the response of a synchronous message, or what its peer did that it must not do.
    ///
    /// # Safety
    ///
    /// The message must be one `IPC::RawMessage::hand_to_rust()` made, which is handed to a stub once.
    pub unsafe fn hand_to(
        self,
        dispatch: impl FnOnce(&[u8], Vec<Attachment>, ReplyTo) -> Result<Option<EncodedMessage>, DispatchError>,
    ) {
        // SAFETY: The C++ message hands over what each of its raw attachments names.
        let attachments = unsafe { RawAttachment::take_all(self.attachments.as_slice()) };
        let did_misbehave = |what_the_peer_did: &str| {
            // SAFETY: The C++ message copies the text.
            unsafe { (self.did_misbehave)(self.outcome, ak::Span::new(what_the_peer_did.as_bytes())) };
        };
        let bytes = self.bytes_including_header.as_slice();
        let header = MessageHeader::read(bytes);
        let reply_to = || match (self.make_reply_poster, &header) {
            (Some(make_reply_poster), Some(header)) => {
                // SAFETY: The C++ message hands over one reference to a poster of its connection.
                let poster = unsafe { ThreadSafeMessagePoster::adopt(make_reply_poster(self.outcome)) };
                ReplyTo::cpp(poster, header.request_id)
            }
            _ => ReplyTo::nobody(),
        };
        match dispatch(bytes, attachments, reply_to()) {
            Ok(None) => {}
            Ok(Some((bytes, attachments))) => {
                let raw_attachments: Vec<RawAttachment> =
                    attachments.into_iter().map(RawAttachment::from_attachment).collect();
                // SAFETY: The C++ message copies the bytes and takes every attachment over.
                unsafe { (self.respond)(self.outcome, ak::Span::new(&bytes), ak::Span::new(&raw_attachments)) };
            }
            Err(DispatchError::Decode(error)) => did_misbehave(&format!("Message does not decode: {error:?}")),
            Err(DispatchError::Misbehavior(Misbehavior(what_the_peer_did))) => did_misbehave(what_the_peer_did),
            Err(DispatchError::EncodeResponse(error)) => {
                ak::warnln!("IPC: A response does not encode: {error:?}");
                if let Some(header) = &header {
                    reply_to().abandon(header.endpoint_magic);
                }
            }
        }
    }
}

/// A value as C++ encoded it for Rust to decode, lent for a call: the bytes of an `IPC::Encoded<T>`.
#[repr(transparent)]
pub struct EncodedValue<'a>(ak::Span<'a, u8>);

impl EncodedValue<'_> {
    pub fn decode<T: Decode>(&self) -> Result<T, DecodeError> {
        let mut decoder = Decoder::new(self.0.as_slice(), []);
        let value = decoder.decode()?;
        if !decoder.is_at_end() {
            return Err(DecodeError::InvalidValue("bytes after an encoded value"));
        }
        Ok(value)
    }
}

/// One reference to an `IPC::ThreadSafeMessagePoster`, and how to reach it: `IPC::FfiThreadSafeMessagePoster`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiThreadSafeMessagePoster {
    poster_with_one_reference: *mut c_void,
    try_post: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>, ak::Span<'_, RawAttachment>) -> bool,
    set_cancellation_callback: unsafe extern "C" fn(
        *mut c_void,
        u64,
        *mut c_void,
        unsafe extern "C" fn(*mut c_void),
        unsafe extern "C" fn(*mut c_void),
    ),
    forget_cancellation_callback: unsafe extern "C" fn(*mut c_void, u64),
    r#ref: unsafe extern "C" fn(*mut c_void),
    unref: unsafe extern "C" fn(*mut c_void),
}

/// One reference to an `IPC::ConnectionBase`, and how to post messages and make synchronous requests on it:
/// `IPC::FfiConnection`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiConnection {
    connection_with_one_reference: *mut c_void,
    post_message: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>, ak::Span<'_, RawAttachment>),
    send_sync_request: unsafe extern "C" fn(
        *mut c_void,
        ak::Span<'_, u8>,
        ak::Span<'_, RawAttachment>,
        u32,
        i32,
        *mut c_void,
        unsafe extern "C" fn(*mut c_void, RawMessage<'_>),
    ) -> bool,
    r#ref: unsafe extern "C" fn(*mut c_void),
    unref: unsafe extern "C" fn(*mut c_void),
}

const _: () = {
    #[cfg(not(windows))]
    assert!(size_of::<RawAttachment>() == 8);
    #[cfg(windows)]
    assert!(size_of::<RawAttachment>() == 16);
    assert!(size_of::<RawMessage<'_>>() == size_of::<[usize; 8]>());
    assert!(size_of::<FfiThreadSafeMessagePoster>() == 6 * size_of::<usize>());
    assert!(size_of::<FfiConnection>() == 5 * size_of::<usize>());
};

/// Posts messages and makes synchronous requests on a C++ connection, on the thread that owns it.
pub struct CppConnection {
    ffi: FfiConnection,
    _used_on_the_thread_that_owns_the_connection: PhantomData<*const ()>,
}

impl CppConnection {
    /// # Safety
    ///
    /// `ffi` must hold one reference to a live `IPC::ConnectionBase` of this thread, which the caller gives up.
    pub unsafe fn adopt(ffi: FfiConnection) -> Self {
        Self {
            ffi,
            _used_on_the_thread_that_owns_the_connection: PhantomData,
        }
    }

    /// Posts the message, which is lost once the peer is gone.
    pub fn post(&self, message: impl EndpointMessage) {
        self.post_encoded(message.encode_message().expect("the message encodes"));
    }

    fn post_encoded(&self, (bytes, attachments): EncodedMessage) {
        let raw_attachments: Vec<RawAttachment> = attachments.into_iter().map(RawAttachment::from_attachment).collect();
        // SAFETY: This holds a reference to the connection, which copies the bytes and takes every attachment over.
        unsafe {
            (self.ffi.post_message)(
                self.ffi.connection_with_one_reference,
                ak::Span::new(&bytes),
                ak::Span::new(&raw_attachments),
            );
        }
    }

    /// Waits for the response without handling any other message meanwhile. None if the request does not encode, or if
    /// the peer could not be reached or answered with what does not decode, after which C++ has shut the connection
    /// down.
    pub fn send_sync<M: SyncMessage>(&self, request: M) -> Option<M::Response> {
        let mut response = None;
        let mut decode = |decoder: &mut Decoder<'_>| {
            response = Some(decoder.decode()?);
            Ok(())
        };
        let expected = ExpectedResponse::new::<M::Response>(&mut decode);
        let answered = self.send_sync_encoded(request.encode_message().ok()?, expected);
        if answered { response } else { None }
    }

    fn send_sync_encoded(&self, (bytes, attachments): EncodedMessage, expected: ExpectedResponse<'_>) -> bool {
        unsafe extern "C" fn take_response(expected: *mut c_void, response: RawMessage<'_>) {
            let expected = expected.cast::<Option<ExpectedResponse<'_>>>();
            // SAFETY: This is what send_sync_encoded() passes below, and C++ hands the response over once.
            unsafe { response.decode_response((*expected).take().expect("one response arrives")) };
        }

        let raw_attachments: Vec<RawAttachment> = attachments.into_iter().map(RawAttachment::from_attachment).collect();
        let (endpoint_magic, message_id) = (expected.endpoint_magic, expected.message_id);
        let mut expected = Some(expected);
        // SAFETY: This holds a reference to the connection, which copies the bytes and takes every attachment over, and
        //         hands the response to take_response() before the call returns.
        unsafe {
            (self.ffi.send_sync_request)(
                self.ffi.connection_with_one_reference,
                ak::Span::new(&bytes),
                ak::Span::new(&raw_attachments),
                endpoint_magic,
                message_id,
                (&raw mut expected).cast(),
                take_response,
            )
        }
    }
}

impl Clone for CppConnection {
    fn clone(&self) -> Self {
        // SAFETY: This holds a reference to the connection.
        unsafe { (self.ffi.r#ref)(self.ffi.connection_with_one_reference) };
        Self {
            ffi: self.ffi,
            _used_on_the_thread_that_owns_the_connection: PhantomData,
        }
    }
}

impl Drop for CppConnection {
    fn drop(&mut self) {
        // SAFETY: This gives up the reference it holds.
        unsafe { (self.ffi.unref)(self.ffi.connection_with_one_reference) };
    }
}

/// Posts messages to the transport of a C++ connection from any thread.
pub struct ThreadSafeMessagePoster(FfiThreadSafeMessagePoster);

// SAFETY: The C++ poster counts its references atomically and posts under its own lock.
unsafe impl Send for ThreadSafeMessagePoster {}
unsafe impl Sync for ThreadSafeMessagePoster {}

impl ThreadSafeMessagePoster {
    /// # Safety
    ///
    /// `ffi` must hold one reference to a live `IPC::ThreadSafeMessagePoster`, which the caller gives up.
    pub unsafe fn adopt(ffi: FfiThreadSafeMessagePoster) -> Self {
        Self(ffi)
    }

    /// Answers whether the peer could still be reached.
    pub fn try_post<M: EndpointMessage>(&self, message: M) -> Result<bool, EncodeError> {
        let (bytes, attachments) = message.encode_message()?;
        Ok(self.try_post_encoded(&bytes, attachments))
    }

    pub fn try_post_encoded(&self, bytes: &[u8], attachments: Vec<Attachment>) -> bool {
        let raw_attachments: Vec<RawAttachment> = attachments.into_iter().map(RawAttachment::from_attachment).collect();
        // SAFETY: This holds a reference to the poster, which copies the bytes and takes every attachment over.
        unsafe {
            (self.0.try_post)(
                self.0.poster_with_one_reference,
                ak::Span::new(bytes),
                ak::Span::new(&raw_attachments),
            )
        }
    }

    pub(crate) fn set_cancellation_callback(&self, request_id: u64, callback: CancellationCallback) {
        unsafe extern "C" fn run(context: *mut c_void) {
            // SAFETY: The context is the callback below, which C++ runs once, before it destroys it.
            let callback = unsafe { &mut *context.cast::<Option<CancellationCallback>>() };
            callback.take().expect("a request is cancelled once")();
        }
        unsafe extern "C" fn destroy(context: *mut c_void) {
            // SAFETY: C++ gives up the callback below.
            drop(unsafe { Box::from_raw(context.cast::<Option<CancellationCallback>>()) });
        }
        let context = Box::into_raw(Box::new(Some(callback)));
        // SAFETY: This holds a reference to the poster, which takes the callback over.
        unsafe {
            (self.0.set_cancellation_callback)(
                self.0.poster_with_one_reference,
                request_id,
                context.cast(),
                run,
                destroy,
            );
        }
    }

    pub(crate) fn forget_cancellation_callback(&self, request_id: u64) {
        // SAFETY: This holds a reference to the poster.
        unsafe { (self.0.forget_cancellation_callback)(self.0.poster_with_one_reference, request_id) };
    }
}

impl Clone for ThreadSafeMessagePoster {
    fn clone(&self) -> Self {
        // SAFETY: This holds a reference to the poster.
        unsafe { (self.0.r#ref)(self.0.poster_with_one_reference) };
        Self(self.0)
    }
}

impl Drop for ThreadSafeMessagePoster {
    fn drop(&mut self) {
        // SAFETY: This gives up the reference it holds.
        unsafe { (self.0.unref)(self.0.poster_with_one_reference) };
    }
}
