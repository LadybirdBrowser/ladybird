/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::attachment::Attachment;
use crate::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};

/// `IPC::TransportHandle`: one end of a connection, along with any bytes of an incomplete message that its previous
/// owner had already read from it.
#[cfg(all(unix, not(target_vendor = "apple")))]
pub struct TransportHandle(pub crate::transport::SocketHandle);
#[cfg(target_vendor = "apple")]
pub struct TransportHandle(pub crate::transport::MachPortPair);
#[cfg(windows)]
pub struct TransportHandle(pub crate::transport::PipeHandle);

impl Encode for TransportHandle {
    fn encode(&self, _: &mut Encoder) -> Result<(), EncodeError> {
        // NB: A handle is the only owner of its end of the connection, so it can only be encoded by value.
        unreachable!("a transport handle is encoded by value")
    }

    #[cfg(all(unix, not(target_vendor = "apple")))]
    fn encode_owned(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        let handle = self.0;
        encoder.append_attachment(Attachment::from_fd(handle.socket).map_err(EncodeError::Attachment)?);
        encoder.encode(&handle.unprocessed_bytes)?;
        encoder.encode_size(handle.unprocessed_attachments.len())?;
        for attachment in handle.unprocessed_attachments {
            encoder.append_attachment(attachment);
        }
        Ok(())
    }

    #[cfg(target_vendor = "apple")]
    fn encode_owned(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        use crate::mach::{MACH_MSG_TYPE_MOVE_RECEIVE, MACH_MSG_TYPE_MOVE_SEND};

        let handle = self.0;
        encoder.append_attachment(Attachment::from_mach_port(
            handle.receive_right,
            MACH_MSG_TYPE_MOVE_RECEIVE,
        ));
        encoder.append_attachment(Attachment::from_mach_port(handle.send_right, MACH_MSG_TYPE_MOVE_SEND));
        // NB: Nothing has been read from a connection whose rights are still in a handle.
        encoder.encode(&Vec::<u8>::new())?;
        encoder.encode_size(0)
    }

    #[cfg(windows)]
    fn encode_owned(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        let handle = self.0;
        encoder.append_attachment(Attachment::from_descriptor(handle.descriptor));
        encoder.encode(&handle.unprocessed_bytes)?;
        encoder.encode_size(0)
    }
}

impl Decode for TransportHandle {
    #[cfg(all(unix, not(target_vendor = "apple")))]
    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let socket = decoder
            .take_attachment()?
            .into_fd()
            .map_err(|error| DecodeError::Attachment(error.to_string()))?;
        let unprocessed_bytes = decoder.decode()?;
        let attachment_count = decoder.decode_size()?;
        let unprocessed_attachments = (0..attachment_count)
            .map(|_| decoder.take_attachment())
            .collect::<Result<_, _>>()?;
        Ok(Self(crate::transport::SocketHandle {
            socket,
            unprocessed_bytes,
            unprocessed_attachments,
        }))
    }

    #[cfg(target_vendor = "apple")]
    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        use crate::mach::{MACH_MSG_TYPE_MOVE_RECEIVE, MACH_MSG_TYPE_MOVE_SEND, MACH_PORT_DEAD, MACH_PORT_NULL};

        let (receive_right, receive_disposition) = decoder.take_attachment()?.into_mach_port();
        let (send_right, send_disposition) = decoder.take_attachment()?.into_mach_port();
        if receive_disposition != MACH_MSG_TYPE_MOVE_RECEIVE
            || send_disposition != MACH_MSG_TYPE_MOVE_SEND
            || [MACH_PORT_NULL, MACH_PORT_DEAD].contains(&receive_right.name())
            || send_right.name() == MACH_PORT_NULL
        {
            return Err(DecodeError::InvalidValue("invalid transport handle right"));
        }

        // NB: Nothing can have been read from a connection whose rights arrive in a handle, so the handle carries no
        //     unprocessed bytes or attachments.
        let unprocessed_bytes: Vec<u8> = decoder.decode()?;
        let attachment_count = decoder.decode_size()?;
        if !unprocessed_bytes.is_empty() || attachment_count != 0 {
            return Err(DecodeError::InvalidValue("transport handle with unprocessed data"));
        }
        Ok(Self(crate::transport::MachPortPair {
            receive_right,
            send_right,
        }))
    }

    #[cfg(windows)]
    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let descriptor = decoder.take_attachment()?.into_descriptor();
        let unprocessed_bytes = decoder.decode()?;
        if decoder.decode_size()? != 0 {
            return Err(DecodeError::InvalidValue(
                "transport handle with unprocessed attachments",
            ));
        }
        Ok(Self(crate::transport::PipeHandle {
            descriptor,
            unprocessed_bytes,
        }))
    }
}
