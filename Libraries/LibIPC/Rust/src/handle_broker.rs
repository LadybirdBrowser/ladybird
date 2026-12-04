/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::io;

use crate::Attachment;
use crate::windows_descriptor::OwnedDescriptor;

pub(crate) type Token = u64;
pub(crate) type Channel = u64;

pub(crate) fn new_channel() -> Channel {
    crate::windows_io::unpredictable_number()
}

#[cfg(not(any(test, feature = "local_handle_broker")))]
mod broker {
    #![allow(unsafe_code, reason = "the handle broker of the process is LibIPC's")]

    use super::{Channel, Token};
    use crate::Attachment;
    use crate::cpp_connection::RawAttachment;
    use crate::windows_descriptor::OwnedDescriptor;
    use std::io;
    use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};

    unsafe extern "C" {
        fn ipc_handle_broker_park(
            channel: u64,
            attachments: *const RawAttachment,
            count: usize,
            token: *mut u64,
        ) -> bool;
        fn ipc_handle_broker_redeem(token: u64, expected_count: usize, attachments: *mut RawAttachment) -> bool;
        fn ipc_handle_broker_forget_channel(channel: u64);
        fn ipc_handle_broker_discard(token: u64);
        fn ipc_handle_broker_make_duplex_pipe(ends: *mut RawHandle) -> bool;
    }

    pub(super) fn make_duplex_pipe() -> io::Result<(OwnedDescriptor, OwnedDescriptor)> {
        let mut ends: [RawHandle; 2] = [std::ptr::null_mut(); 2];
        if !unsafe { ipc_handle_broker_make_duplex_pipe(ends.as_mut_ptr()) } {
            return Err(io::Error::other("the handle broker could not make a pipe"));
        }
        Ok(unsafe {
            (
                OwnedDescriptor::from_overlapped_handle(OwnedHandle::from_raw_handle(ends[0])),
                OwnedDescriptor::from_overlapped_handle(OwnedHandle::from_raw_handle(ends[1])),
            )
        })
    }

    pub(super) fn park(channel: Channel, attachments: Vec<Attachment>) -> io::Result<Token> {
        let raw_attachments: Vec<RawAttachment> = attachments.into_iter().map(RawAttachment::from_attachment).collect();
        let mut token = 0;
        let parked =
            unsafe { ipc_handle_broker_park(channel, raw_attachments.as_ptr(), raw_attachments.len(), &raw mut token) };
        if !parked {
            return Err(io::Error::other("the handle broker refused the attachments"));
        }
        Ok(token)
    }

    pub(super) fn redeem(token: Token, count: usize) -> io::Result<Vec<Attachment>> {
        let mut raw_attachments: Vec<RawAttachment> = (0..count).map(|_| RawAttachment::placeholder()).collect();
        if !unsafe { ipc_handle_broker_redeem(token, count, raw_attachments.as_mut_ptr()) } {
            return Err(io::Error::other("the handle broker does not hold the attachments"));
        }
        // SAFETY: The broker handed over what each raw attachment names.
        Ok(unsafe { RawAttachment::take_all(&raw_attachments) })
    }

    pub(super) fn forget_channel(channel: Channel) {
        unsafe { ipc_handle_broker_forget_channel(channel) };
    }

    pub(super) fn discard(token: Token) {
        unsafe { ipc_handle_broker_discard(token) };
    }
}

#[cfg(any(test, feature = "local_handle_broker"))]
mod broker {
    use super::{Channel, Token};
    use crate::Attachment;
    use crate::transport::lock;
    use crate::windows_descriptor::OwnedDescriptor;
    use std::collections::HashMap;
    use std::io;
    use std::sync::{LazyLock, Mutex};

    type ParkedAttachments = HashMap<Token, (Channel, Vec<Attachment>)>;

    static PARKED: LazyLock<Mutex<ParkedAttachments>> = LazyLock::new(|| Mutex::new(HashMap::new()));

    #[expect(
        clippy::unnecessary_wraps,
        reason = "it stands in for LibIPC's broker, which can refuse"
    )]
    pub(super) fn park(channel: Channel, attachments: Vec<Attachment>) -> io::Result<Token> {
        let mut parked = lock(&PARKED);
        let mut token = 0;
        while token == 0 || parked.contains_key(&token) {
            token = crate::windows_io::unpredictable_number();
        }
        parked.insert(token, (channel, attachments));
        Ok(token)
    }

    pub(super) fn redeem(token: Token, count: usize) -> io::Result<Vec<Attachment>> {
        let (_, attachments) = lock(&PARKED)
            .remove(&token)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        if attachments.len() != count {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(attachments)
    }

    pub(super) fn forget_channel(channel: Channel) {
        let forgotten: Vec<_> = {
            let mut parked = lock(&PARKED);
            let tokens: Vec<Token> = parked
                .iter()
                .filter(|(_, (owner, _))| *owner == channel)
                .map(|(token, _)| *token)
                .collect();
            tokens.into_iter().filter_map(|token| parked.remove(&token)).collect()
        };
        drop(forgotten);
    }

    pub(super) fn discard(token: Token) {
        let discarded = lock(&PARKED).remove(&token);
        drop(discarded);
    }

    pub(super) fn make_duplex_pipe() -> io::Result<(OwnedDescriptor, OwnedDescriptor)> {
        let (ours, theirs) = crate::windows_io::duplex_pipe()?;
        Ok((
            OwnedDescriptor::from_overlapped_handle(ours),
            OwnedDescriptor::from_overlapped_handle(theirs),
        ))
    }

    #[cfg(test)]
    pub(crate) fn parked_count() -> usize {
        lock(&PARKED).len()
    }
}

#[cfg(test)]
pub(crate) use broker::parked_count;

pub(crate) fn park(channel: Channel, attachments: Vec<Attachment>) -> io::Result<Token> {
    broker::park(channel, attachments)
}

pub(crate) fn redeem(token: Token, count: usize) -> io::Result<Vec<Attachment>> {
    broker::redeem(token, count)
}

pub(crate) fn forget_channel(channel: Channel) {
    broker::forget_channel(channel);
}

pub(crate) fn discard(token: Token) {
    broker::discard(token);
}

/// The two ends of one connection. A pipe has a name while it is made, which a process in a sandbox may not give
/// anything, so the broker of the process makes it.
pub(crate) fn make_duplex_pipe() -> io::Result<(OwnedDescriptor, OwnedDescriptor)> {
    broker::make_duplex_pipe()
}
