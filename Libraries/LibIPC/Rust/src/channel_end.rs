/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::transport::Transport;
use crate::transport_handle::TransportHandle;
use crate::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};

/// `IPC::ChannelEnd`: the end of a channel whose holder receives the messages of the endpoint with the number. It can
/// be used at once: what is sent before the other end is taken up waits in the channel. If the other end is dropped
/// instead, the connection is lost.
pub struct ChannelEnd<const ENDPOINT_MAGIC: u32>(TransportHandle);

impl<const ENDPOINT_MAGIC: u32> ChannelEnd<ENDPOINT_MAGIC> {
    pub fn into_transport(self) -> std::io::Result<Transport> {
        Transport::from_handle(self.0.0)
    }

    /// Makes a channel, for a process that keeps the other end of it as a transport.
    pub fn with_transport_of_peer() -> std::io::Result<(Transport, Self)> {
        let (transport_of_peer, handle) = Transport::create_paired()?;
        Ok((transport_of_peer, Self(TransportHandle(handle))))
    }
}

/// For an end that comes from code that does not know its type.
impl<const ENDPOINT_MAGIC: u32> From<TransportHandle> for ChannelEnd<ENDPOINT_MAGIC> {
    fn from(handle: TransportHandle) -> Self {
        Self(handle)
    }
}

/// For code that does not know the type of the end.
impl<const ENDPOINT_MAGIC: u32> From<ChannelEnd<ENDPOINT_MAGIC>> for TransportHandle {
    fn from(end: ChannelEnd<ENDPOINT_MAGIC>) -> Self {
        end.0
    }
}

impl<const ENDPOINT_MAGIC: u32> Encode for ChannelEnd<ENDPOINT_MAGIC> {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        self.0.encode(encoder)
    }

    fn encode_owned(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        self.0.encode_owned(encoder)
    }
}

impl<const ENDPOINT_MAGIC: u32> Decode for ChannelEnd<ENDPOINT_MAGIC> {
    const MIN_ENCODED_SIZE: usize = TransportHandle::MIN_ENCODED_SIZE;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        decoder.decode().map(Self)
    }
}
