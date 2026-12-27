/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io;
use std::os::windows::io::OwnedHandle;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use ak::time::MonotonicTime;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Networking::WinSock::SOCKET;
use windows_sys::Win32::System::IO::OVERLAPPED_ENTRY;

use crate::handle_broker::{self, Channel, Token};
pub use crate::receive_queue::ReceivedMessage;
use crate::transport::{
    ArrivalListener, AtomicIoThreadState, AttentionList, IDLE_MEMORY_RELEASE_DELAY_IN_MILLISECONDS, Inbox, Incoming,
    IncomingMessageObserver, IoThreadMembership, IoThreadState, OutgoingPayload, SharesIoThread, is_shared_io_thread,
    lock, release_unused_allocator_memory, start_shared_io_thread, wait_for, wait_interval_until,
};
pub use crate::windows_descriptor::{DescriptorKind, OwnedDescriptor};
use crate::windows_descriptor::{handle_of, socket_of, start_winsock};
use crate::windows_io::{
    CompletionPort, Event, OverlappedSlot, ReadStart, WaitPacket, WriteStart, cancel_and_wait, finished_transfer,
    is_end_of_stream, means_peer_hung_up, peek_available, read_available, select_socket_events, set_socket_nonblocking,
    socket_readable_byte_count, socket_receive, socket_send, start_read, start_write, start_zero_byte_read,
    stop_selecting_socket_events, take_socket_events, wait_for_transfer, write_quota_available,
};
use crate::windows_section::{copy_payload_from_section, copy_payload_to_section};
use crate::{Attachment, MAX_MESSAGE_ATTACHMENT_COUNT, MAX_MESSAGE_PAYLOAD_SIZE};

const HEADER_SIZE: usize = 12;
const TOKEN_SIZE: usize = size_of::<Token>();
const INLINE_PAYLOAD: u8 = 0;
const SHARED_MEMORY_PAYLOAD: u8 = 1;
pub const MAX_INLINE_PAYLOAD_SIZE: usize = 1024 * 1024;
const MAX_UNPROCESSED_BUFFER_SIZE: usize = 128 * 1024 * 1024;

const READ_BUFFER_SIZE: usize = 64 * 1024;
const MAX_READS_PER_TURN: usize = 4;
const MAX_BYTES_SENT_PER_TURN: usize = 256 * 1024;
const MAX_UNSENDABLE_FRAMES_RELEASED_PER_TURN: usize = 64;
const FLUSH_WAKEUP_REARM_INTERVAL: Duration = Duration::from_millis(50);
const AVAILABLE_READ_TIMEOUT: Duration = Duration::from_secs(1);
const COMPLETION_BATCH_SIZE: usize = 64;

const WAKE_KEY: usize = 0;
const READ_PROBE_COMPLETED: usize = 1;
const WRITE_COMPLETED: usize = 2;
const SOCKET_EVENTS_OCCURRED: usize = 3;

fn frame_header(payload_size: usize, attachment_count: usize, location: u8) -> [u8; HEADER_SIZE] {
    let mut header = [0; HEADER_SIZE];
    header[0..4].copy_from_slice(&(payload_size as u32).to_ne_bytes());
    header[4..8].copy_from_slice(&(attachment_count as u32).to_ne_bytes());
    header[8] = location;
    header
}

fn build_frame(
    payload_size: usize,
    inline_payload: &[u8],
    attachment_count: usize,
    location: u8,
    token: Option<Token>,
) -> Vec<u8> {
    let token_size = if token.is_some() { TOKEN_SIZE } else { 0 };
    let mut bytes = Vec::with_capacity(HEADER_SIZE + token_size + inline_payload.len());
    bytes.extend_from_slice(&frame_header(payload_size, attachment_count, location));
    if let Some(token) = token {
        bytes.extend_from_slice(&token.to_ne_bytes());
    }
    bytes.extend_from_slice(inline_payload);
    bytes
}

fn read_u32(bytes: &[u8], offset: usize) -> usize {
    u32::from_ne_bytes([bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]]) as usize
}

fn read_token(bytes: &[u8], offset: usize) -> Token {
    let mut token = [0; TOKEN_SIZE];
    token.copy_from_slice(&bytes[offset..offset + TOKEN_SIZE]);
    Token::from_ne_bytes(token)
}

enum ParsedPayload {
    Inline(Vec<u8>),
    InSection(usize),
}

struct ParsedFrame {
    payload: ParsedPayload,
    attachments: Option<(Token, usize)>,
}

fn parse_frames(bytes: &[u8], frames: &mut Vec<ParsedFrame>) -> Result<usize, &'static str> {
    let mut index = 0;
    while index + HEADER_SIZE <= bytes.len() {
        let payload_size = read_u32(bytes, index);
        let attachment_count = read_u32(bytes, index + 4);
        let in_shared_memory = match bytes[index + 8] {
            INLINE_PAYLOAD => false,
            SHARED_MEMORY_PAYLOAD => true,
            _ => return Err("payload location"),
        };
        if payload_size > MAX_MESSAGE_PAYLOAD_SIZE || in_shared_memory != (payload_size > MAX_INLINE_PAYLOAD_SIZE) {
            return Err("message size");
        }
        let max_attachment_count = MAX_MESSAGE_ATTACHMENT_COUNT + usize::from(in_shared_memory);
        if attachment_count > max_attachment_count || (in_shared_memory && attachment_count == 0) {
            return Err("attachment count");
        }
        let token_size = if attachment_count > 0 { TOKEN_SIZE } else { 0 };
        let inline_payload_size = if in_shared_memory { 0 } else { payload_size };
        let frame_size = HEADER_SIZE + token_size + inline_payload_size;
        if frame_size > bytes.len() - index {
            break;
        }
        let payload_start = index + HEADER_SIZE + token_size;
        frames.push(ParsedFrame {
            payload: if in_shared_memory {
                ParsedPayload::InSection(payload_size)
            } else {
                ParsedPayload::Inline(bytes[payload_start..payload_start + payload_size].to_vec())
            },
            attachments: (attachment_count > 0).then(|| (read_token(bytes, index + HEADER_SIZE), attachment_count)),
        });
        index += frame_size;
    }
    Ok(index)
}

fn resolve_frame(frame: ParsedFrame) -> Result<ReceivedMessage, &'static str> {
    let mut attachments = match frame.attachments {
        Some((token, count)) => handle_broker::redeem(token, count).map_err(|_| "token of attachments")?,
        None => Vec::new(),
    };
    let bytes = match frame.payload {
        ParsedPayload::Inline(bytes) => bytes,
        ParsedPayload::InSection(size) => {
            let section = attachments.pop().ok_or("shared memory payload")?;
            copy_payload_from_section(section.into_descriptor(), size).map_err(|_| "shared memory payload")?
        }
    };
    Ok(ReceivedMessage { bytes, attachments })
}

pub struct PipeHandle {
    pub descriptor: OwnedDescriptor,
    pub unprocessed_bytes: Vec<u8>,
}

impl From<OwnedDescriptor> for PipeHandle {
    fn from(descriptor: OwnedDescriptor) -> Self {
        Self {
            descriptor,
            unprocessed_bytes: Vec::new(),
        }
    }
}

struct OutgoingFrame {
    bytes: Vec<u8>,
    sent_byte_count: usize,
    token: Option<Token>,
}

impl OutgoingFrame {
    fn unsent(&self) -> &[u8] {
        &self.bytes[self.sent_byte_count..]
    }

    fn mark_sent(mut self) {
        self.token = None;
    }
}

impl Drop for OutgoingFrame {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            handle_broker::discard(token);
        }
    }
}

enum Stream {
    Pipe {
        probe: OverlappedSlot,
        probe_packet: WaitPacket,
        write: OverlappedSlot,
        write_packet: WaitPacket,
    },
    Socket {
        event: Event,
        packet: WaitPacket,
    },
}

impl Stream {
    fn new(is_socket: bool) -> io::Result<Self> {
        Ok(if is_socket {
            Self::Socket {
                event: Event::new_manual_reset()?,
                packet: WaitPacket::new()?,
            }
        } else {
            Self::Pipe {
                probe: OverlappedSlot::new(Event::new_auto_reset()?),
                probe_packet: WaitPacket::new()?,
                write: OverlappedSlot::new(Event::new_auto_reset()?),
                write_packet: WaitPacket::new()?,
            }
        })
    }
}

enum DirectWrite {
    Written,
    Queue(OutgoingFrame),
    Failed(io::Error, OutgoingFrame),
}

struct SendState {
    backlog: VecDeque<OutgoingFrame>,
    in_flight: Option<OutgoingFrame>,
}

impl SendState {
    fn pending_message_count(&self) -> usize {
        self.backlog.len() + usize::from(self.in_flight.is_some())
    }

    fn is_drained(&self) -> bool {
        self.backlog.is_empty() && self.in_flight.is_none()
    }
}

struct ReceiveState {
    unprocessed_bytes: Vec<u8>,
    bytes_taken: u64,
    times_found_drained: u64,
    byte_limit: usize,
}

impl ReceiveState {
    fn take_in(&mut self, bytes: &[u8], frames: &mut Vec<ParsedFrame>) -> Result<(), &'static str> {
        self.take_in_frames(bytes, frames)
            .inspect_err(|_| self.unprocessed_bytes = Vec::new())
    }

    fn keep_unprocessed(&mut self, bytes: &[u8]) -> Result<(), &'static str> {
        self.unprocessed_bytes
            .try_reserve(bytes.len())
            .map_err(|_| "amount of incomplete frames")?;
        self.unprocessed_bytes.extend_from_slice(bytes);
        Ok(())
    }

    fn take_in_frames(&mut self, bytes: &[u8], frames: &mut Vec<ParsedFrame>) -> Result<(), &'static str> {
        if self.unprocessed_bytes.is_empty() {
            let parsed = parse_frames(bytes, frames)?;
            self.keep_unprocessed(&bytes[parsed..])?;
        } else {
            self.keep_unprocessed(bytes)?;
            let parsed = parse_frames(&self.unprocessed_bytes, frames)?;
            self.unprocessed_bytes.drain(..parsed);
        }
        if self.unprocessed_bytes.len() > self.byte_limit {
            return Err("amount of incomplete frames");
        }
        if self.unprocessed_bytes.capacity() > READ_BUFFER_SIZE.max(2 * self.unprocessed_bytes.len()) {
            let mut compacted = Vec::new();
            if compacted.try_reserve_exact(self.unprocessed_bytes.len()).is_ok() {
                compacted.extend_from_slice(&self.unprocessed_bytes);
                self.unprocessed_bytes = compacted;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct ReceiveBarrier {
    bytes_published: u64,
    times_found_drained: u64,
}

enum ReadEnding {
    PeerGone,
    Misbehaved(&'static str),
}

struct ReadTurn {
    io_is_over: bool,
    found_drained: bool,
}

enum ReadProgress {
    Read(usize),
    Drained,
    EndOfStream,
}

struct Shared {
    descriptor: usize,
    stream: Stream,
    registry_token: u64,
    channel: Channel,
    has_parked_attachments: AtomicBool,
    is_watching: AtomicBool,
    read_probe_is_armed: AtomicBool,
    io_thread_state: AtomicIoThreadState,
    is_being_transferred: AtomicBool,
    send_failed: AtomicBool,
    stop_was_requested_by_owner: AtomicBool,
    disconnects_when_peer_stops_reading: AtomicBool,
    io_thread_membership: IoThreadMembership,
    barriers_waiting: AtomicUsize,

    send: Mutex<SendState>,
    sent: Condvar,

    receive: Mutex<ReceiveState>,

    inbox: Inbox<ReceiveBarrier>,
}

impl SharesIoThread for Shared {
    fn io_thread_membership(&self) -> &IoThreadMembership {
        &self.io_thread_membership
    }
}

impl Shared {
    fn handle(&self) -> HANDLE {
        handle_of(self.descriptor)
    }

    fn socket(&self) -> SOCKET {
        socket_of(self.descriptor)
    }

    fn fail_sending(&self, send: &mut SendState, error: &io::Error) -> VecDeque<OutgoingFrame> {
        if !means_peer_hung_up(error) {
            ak::warnln!("TransportWindows: send failed: {error}");
        }
        self.send_failed.store(true, Ordering::Release);
        self.sent.notify_all();
        self.inbox.interrupt_wait_until_readable();
        std::mem::take(&mut send.backlog)
    }

    fn write_directly(&self, frame: OutgoingFrame) -> DirectWrite {
        match &self.stream {
            Stream::Pipe { write, .. } => {
                let fits = write_quota_available(self.handle()).is_ok_and(|quota| frame.bytes.len() <= quota as usize);
                if !fits {
                    return DirectWrite::Queue(frame);
                }
                match start_write(self.handle(), &frame.bytes, write) {
                    Ok(WriteStart::Done) => {}
                    Ok(WriteStart::Pending) => {
                        if let Err(error) = wait_for_transfer(self.handle(), write) {
                            return DirectWrite::Failed(error, frame);
                        }
                    }
                    Err(error) => return DirectWrite::Failed(error, frame),
                }
                frame.mark_sent();
                DirectWrite::Written
            }
            Stream::Socket { .. } => {
                let mut frame = frame;
                match self.send_to_socket(&mut frame) {
                    Ok(true) => {
                        frame.mark_sent();
                        DirectWrite::Written
                    }
                    Ok(false) => DirectWrite::Queue(frame),
                    Err(error) => DirectWrite::Failed(error, frame),
                }
            }
        }
    }

    fn send_to_socket(&self, frame: &mut OutgoingFrame) -> io::Result<bool> {
        while frame.sent_byte_count < frame.bytes.len() {
            match socket_send(self.socket(), frame.unsent()) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(sent) => frame.sent_byte_count += sent,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(true)
    }

    fn read_some(&self, buffer: &mut [u8], read_slot: &OverlappedSlot) -> io::Result<ReadProgress> {
        match &self.stream {
            Stream::Pipe { .. } => {
                let available = match peek_available(self.handle()) {
                    Ok(0) => return Ok(ReadProgress::Drained),
                    Ok(available) => available as usize,
                    Err(error) if is_end_of_stream(&error) => return Ok(ReadProgress::EndOfStream),
                    Err(error) => return Err(error),
                };
                let length = available.min(buffer.len());
                match read_available(self.handle(), &mut buffer[..length], read_slot, AVAILABLE_READ_TIMEOUT) {
                    Ok(read) => Ok(ReadProgress::Read(read)),
                    Err(error) if is_end_of_stream(&error) => Ok(ReadProgress::EndOfStream),
                    Err(error) => Err(error),
                }
            }
            Stream::Socket { .. } => match socket_receive(self.socket(), buffer) {
                Ok(0) => Ok(ReadProgress::EndOfStream),
                Ok(read) => Ok(ReadProgress::Read(read)),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(ReadProgress::Drained),
                Err(error) if is_end_of_stream(&error) => Ok(ReadProgress::EndOfStream),
                Err(error) => Err(error),
            },
        }
    }

    fn readable_byte_count(&self) -> usize {
        match &self.stream {
            Stream::Pipe { .. } => peek_available(self.handle()).map_or(0, |available| available as usize),
            Stream::Socket { .. } => socket_readable_byte_count(self.socket()),
        }
    }

    fn read_turn(&self, locals: &mut IoThreadLocals, hung_up: bool) -> ReadTurn {
        let mut ending = None;
        let mut found_drained = false;
        let (published_before, published_through, times_found_drained) = {
            let mut receive = lock(&self.receive);
            let published_before = receive.bytes_taken;
            for _ in 0..MAX_READS_PER_TURN {
                match self.read_some(&mut locals.read_buffer, &locals.read_slot) {
                    Ok(ReadProgress::Read(read)) => {
                        receive.bytes_taken += read as u64;
                        if let Err(what) = receive.take_in(&locals.read_buffer[..read], &mut locals.frames) {
                            ending = Some(ReadEnding::Misbehaved(what));
                            break;
                        }
                    }
                    Ok(ReadProgress::Drained) => {
                        found_drained = true;
                        break;
                    }
                    Ok(ReadProgress::EndOfStream) => {
                        ending = Some(ReadEnding::PeerGone);
                        break;
                    }
                    Err(error) => {
                        ak::warnln!("TransportWindows: read failed: {error}");
                        ending = Some(ReadEnding::PeerGone);
                        break;
                    }
                }
            }
            if found_drained && hung_up && ending.is_none() {
                ending = Some(ReadEnding::PeerGone);
            }
            if found_drained {
                receive.times_found_drained += 1;
            }
            (published_before, receive.bytes_taken, receive.times_found_drained)
        };

        for frame in locals.frames.drain(..) {
            match resolve_frame(frame) {
                Ok(message) => locals.messages.push(message),
                Err(what) => {
                    ending = Some(ReadEnding::Misbehaved(what));
                    break;
                }
            }
        }

        let peer_is_gone = ending.is_some() && !self.is_being_transferred.load(Ordering::Acquire);
        if peer_is_gone
            || !locals.messages.is_empty()
            || published_through != published_before
            || self.barriers_waiting.load(Ordering::Acquire) > 0
        {
            self.inbox
                .notify_incoming_message_observer(locals.messages.iter().map(ReceivedMessage::bytes));
            let messages = locals.messages.drain(..);
            let publish_progress = |incoming: &mut Incoming<ReceiveBarrier>| {
                incoming.barrier.bytes_published = published_through;
                incoming.barrier.times_found_drained = times_found_drained;
            };
            if peer_is_gone {
                self.inbox.deliver_with_peer_eof(messages, publish_progress);
            } else {
                self.inbox.deliver(messages, publish_progress);
            }
        }

        let io_is_over = match ending {
            None => false,
            Some(ReadEnding::PeerGone) => {
                self.io_thread_state.store(IoThreadState::Stopped);
                true
            }
            Some(ReadEnding::Misbehaved(what)) => {
                ak::warnln!("TransportWindows: Refusing a malformed {what}");
                self.io_thread_state.store(IoThreadState::Stopped);
                true
            }
        };
        ReadTurn {
            io_is_over,
            found_drained,
        }
    }

    fn write_backlog(&self, io_thread: &SharedIoThread, send: &mut SendState, locals: &mut IoThreadLocals) -> bool {
        let mut budget = MAX_BYTES_SENT_PER_TURN;
        match &self.stream {
            Stream::Pipe {
                write, write_packet, ..
            } => {
                while send.in_flight.is_none() {
                    let Some(frame) = send.backlog.pop_front() else {
                        return false;
                    };
                    if budget == 0 {
                        send.backlog.push_front(frame);
                        return true;
                    }
                    match start_write(self.handle(), &frame.bytes, write) {
                        Ok(WriteStart::Done) => {
                            budget = budget.saturating_sub(frame.bytes.len());
                            frame.mark_sent();
                        }
                        Ok(WriteStart::Pending) => {
                            send.in_flight = Some(frame);
                            if let Err(error) = write_packet.associate(
                                &io_thread.port,
                                write.event(),
                                self.registry_token as usize,
                                WRITE_COMPLETED,
                            ) {
                                ak::warnln!("TransportWindows: Unable to wait for a write: {error}");
                                self.io_thread_state.store(IoThreadState::Stopped);
                            }
                        }
                        Err(error) => {
                            send.backlog.push_front(frame);
                            let unsendable = self.fail_sending(send, &error);
                            locals.keep_unsendable(unsendable);
                            return false;
                        }
                    }
                }
                false
            }
            Stream::Socket { .. } => {
                while let Some(frame) = send.backlog.front_mut() {
                    if budget == 0 {
                        return true;
                    }
                    let before = frame.sent_byte_count;
                    match self.send_to_socket(frame) {
                        Ok(true) => {
                            budget = budget.saturating_sub(frame.bytes.len() - before);
                            if let Some(frame) = send.backlog.pop_front() {
                                frame.mark_sent();
                            }
                        }
                        Ok(false) => return false,
                        Err(error) => {
                            let unsendable = self.fail_sending(send, &error);
                            locals.keep_unsendable(unsendable);
                            return false;
                        }
                    }
                }
                false
            }
        }
    }

    fn complete_write(&self, locals: &mut IoThreadLocals) {
        let Stream::Pipe { write, .. } = &self.stream else {
            return;
        };
        let mut send = lock(&self.send);
        let Some(frame) = send.in_flight.take() else {
            return;
        };
        match finished_transfer(self.handle(), write) {
            Ok(_) => frame.mark_sent(),
            Err(error) => {
                send.backlog.push_front(frame);
                let unsendable = self.fail_sending(&mut send, &error);
                locals.keep_unsendable(unsendable);
            }
        }
    }

    fn do_pending_io(&self, io_thread: &SharedIoThread, locals: &mut IoThreadLocals) -> (bool, bool) {
        if self.io_thread_state.load() == IoThreadState::Stopped {
            return (true, false);
        }
        let mut send = lock(&self.send);
        let mut has_more_to_send = false;
        if !self.send_failed.load(Ordering::Acquire) {
            has_more_to_send = self.write_backlog(io_thread, &mut send, locals);
        }
        if self.io_thread_state.load() == IoThreadState::Stopped {
            return (true, false);
        }
        if send.is_drained() {
            send.backlog = VecDeque::new();
            self.sent.notify_all();
            if self.io_thread_state.load() == IoThreadState::SendPendingMessagesAndStop {
                self.io_thread_state.store(IoThreadState::Stopped);
                return (true, false);
            }
        }
        (false, has_more_to_send)
    }

    fn start_watching(&self, io_thread: &SharedIoThread) -> io::Result<()> {
        if self.is_watching.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        match &self.stream {
            Stream::Pipe { .. } => Ok(()),
            Stream::Socket { event, packet } => {
                select_socket_events(self.socket(), event)?;
                packet.associate(
                    &io_thread.port,
                    event,
                    self.registry_token as usize,
                    SOCKET_EVENTS_OCCURRED,
                )
            }
        }
    }

    fn arm_read_probe(&self, io_thread: &SharedIoThread) -> io::Result<()> {
        let Stream::Pipe {
            probe, probe_packet, ..
        } = &self.stream
        else {
            return Ok(());
        };
        if self.read_probe_is_armed.load(Ordering::Acquire) {
            return Ok(());
        }
        start_zero_byte_read(self.handle(), probe)?;
        self.read_probe_is_armed.store(true, Ordering::Release);
        probe_packet.associate(
            &io_thread.port,
            probe.event(),
            self.registry_token as usize,
            READ_PROBE_COMPLETED,
        )
    }

    fn stop_watching(&self) -> Option<OutgoingFrame> {
        match &self.stream {
            Stream::Pipe {
                probe,
                probe_packet,
                write,
                write_packet,
            } => {
                probe_packet.cancel();
                write_packet.cancel();
                if self.read_probe_is_armed.swap(false, Ordering::AcqRel) {
                    cancel_and_wait(self.handle(), probe);
                }
                let mut send = lock(&self.send);
                let in_flight = send.in_flight.take();
                if in_flight.is_some() {
                    cancel_and_wait(self.handle(), write);
                }
                in_flight
            }
            Stream::Socket { packet, .. } => {
                stop_selecting_socket_events(self.socket());
                packet.cancel();
                None
            }
        }
    }

    fn finish_io(&self) -> VecDeque<OutgoingFrame> {
        let unsendable = {
            let mut send = lock(&self.send);
            if self.stop_was_requested_by_owner.load(Ordering::Acquire) {
                VecDeque::new()
            } else {
                std::mem::take(&mut send.backlog)
            }
        };
        self.sent.notify_all();
        let is_being_transferred = self.is_being_transferred.load(Ordering::Acquire);
        if !is_being_transferred {
            lock(&self.receive).unprocessed_bytes = Vec::new();
        }
        self.inbox.end_local_io();
        if !is_being_transferred {
            self.inbox.mark_peer_eof();
        }
        let peer_ended_the_connection =
            !is_being_transferred && !self.stop_was_requested_by_owner.load(Ordering::Acquire);
        if peer_ended_the_connection && self.has_parked_attachments.swap(false, Ordering::AcqRel) {
            handle_broker::forget_channel(self.channel);
        }
        unsendable
    }
}

struct SharedIoThread {
    port: CompletionPort,
    attention: AttentionList<Shared>,
    registrations: Mutex<HashMap<u64, Arc<Shared>>>,
    next_token: AtomicU64,
    wake_is_pending: AtomicBool,
}

static IO_THREAD: OnceLock<Arc<SharedIoThread>> = OnceLock::new();

fn shared_io_thread() -> &'static SharedIoThread {
    IO_THREAD
        .get()
        .expect("a transport starts the shared Windows IO thread before it uses it")
}

fn start_windows_io_thread() -> io::Result<&'static SharedIoThread> {
    start_shared_io_thread(&IO_THREAD, "IPC IO (Windows)", SharedIoThread::new, SharedIoThread::run)
}

struct IoThreadLocals {
    entries: Vec<OVERLAPPED_ENTRY>,
    read_buffer: Vec<u8>,
    read_slot: OverlappedSlot,
    frames: Vec<ParsedFrame>,
    messages: Vec<ReceivedMessage>,
    transports_to_serve: Vec<Arc<Shared>>,
    unsendable: VecDeque<VecDeque<OutgoingFrame>>,
}

impl IoThreadLocals {
    fn keep_unsendable(&mut self, frames: VecDeque<OutgoingFrame>) {
        if !frames.is_empty() {
            self.unsendable.push_back(frames);
        }
    }

    fn release_some_unsendable(&mut self) {
        let mut count = MAX_UNSENDABLE_FRAMES_RELEASED_PER_TURN;
        while count > 0
            && let Some(frames) = self.unsendable.front_mut()
        {
            let released = frames.len().min(count);
            frames.drain(..released);
            count -= released;
            if frames.is_empty() {
                self.unsendable.pop_front();
            }
        }
    }
}

impl SharedIoThread {
    fn new() -> io::Result<Self> {
        Ok(Self {
            port: CompletionPort::new()?,
            attention: AttentionList::new(),
            registrations: Mutex::new(HashMap::new()),
            next_token: AtomicU64::new(1),
            wake_is_pending: AtomicBool::new(false),
        })
    }

    fn wake(&self) {
        if !self.wake_is_pending.swap(true, Ordering::AcqRel)
            && let Err(error) = self.port.post(WAKE_KEY)
        {
            self.wake_is_pending.store(false, Ordering::Release);
            ak::warnln!("TransportWindows: Unable to wake the IO thread: {error}");
        }
    }

    fn register(&self, transport: &Arc<Shared>) {
        lock(&self.registrations).insert(transport.registry_token, Arc::clone(transport));
        self.request_attention(transport);
    }

    fn request_attention(&self, transport: &Arc<Shared>) {
        if self.attention.request(transport) {
            self.wake();
        }
    }

    fn transport_with_token(&self, token: u64) -> Option<Arc<Shared>> {
        lock(&self.registrations).get(&token).cloned()
    }

    fn run(&self) {
        let read_slot = match Event::new_auto_reset() {
            Ok(event) => OverlappedSlot::new(event),
            Err(error) => panic!("TransportWindows: Unable to create the IO thread's event: {error}"),
        };
        let mut locals = IoThreadLocals {
            entries: vec![OVERLAPPED_ENTRY::default(); COMPLETION_BATCH_SIZE],
            read_buffer: vec![0; READ_BUFFER_SIZE],
            read_slot,
            frames: Vec::new(),
            messages: Vec::new(),
            transports_to_serve: Vec::new(),
            unsendable: VecDeque::new(),
        };
        let mut released_memory_since_last_wakeup = true;
        loop {
            self.serve_transports_needing_attention(&mut locals);
            locals.release_some_unsendable();

            let has_more_to_do = !self.attention.is_empty() || !locals.unsendable.is_empty();
            let timeout = if has_more_to_do {
                Some(Duration::ZERO)
            } else if released_memory_since_last_wakeup {
                None
            } else {
                Some(Duration::from_millis(IDLE_MEMORY_RELEASE_DELAY_IN_MILLISECONDS.into()))
            };
            let mut entries = std::mem::take(&mut locals.entries);
            let count = match self.port.wait(&mut entries, timeout) {
                Ok(count) => count,
                Err(error) => {
                    ak::warnln!("TransportWindows: Waiting for the transports failed: {error}");
                    std::thread::sleep(Duration::from_millis(1));
                    0
                }
            };
            if count > 0 {
                released_memory_since_last_wakeup = false;
            } else if !has_more_to_do {
                release_unused_allocator_memory();
                released_memory_since_last_wakeup = true;
            }
            for entry in &entries[..count] {
                if entry.lpCompletionKey == WAKE_KEY {
                    self.wake_is_pending.store(false, Ordering::Release);
                    continue;
                }
                let Some(transport) = self.transport_with_token(entry.lpCompletionKey as u64) else {
                    continue;
                };
                match entry.lpOverlapped as usize {
                    READ_PROBE_COMPLETED => self.on_read_probe_completed(&transport, &mut locals),
                    WRITE_COMPLETED => {
                        transport.complete_write(&mut locals);
                        self.serve(&transport, &mut locals);
                    }
                    SOCKET_EVENTS_OCCURRED => self.on_socket_events(&transport, &mut locals),
                    _ => {}
                }
            }
            locals.entries = entries;
        }
    }

    fn on_read_probe_completed(&self, transport: &Arc<Shared>, locals: &mut IoThreadLocals) {
        let Stream::Pipe { probe, .. } = &transport.stream else {
            return;
        };
        transport.read_probe_is_armed.store(false, Ordering::Release);
        let hung_up = finished_transfer(transport.handle(), probe).is_err_and(|error| is_end_of_stream(&error));
        self.read(transport, locals, hung_up);
    }

    fn on_socket_events(&self, transport: &Arc<Shared>, locals: &mut IoThreadLocals) {
        let Stream::Socket { event, packet } = &transport.stream else {
            return;
        };
        let events = take_socket_events(transport.socket(), event);
        if let Err(error) = packet.associate(
            &self.port,
            event,
            transport.registry_token as usize,
            SOCKET_EVENTS_OCCURRED,
        ) {
            ak::warnln!("TransportWindows: Unable to wait on a socket: {error}");
            transport.io_thread_state.store(IoThreadState::Stopped);
            self.finish(transport, locals);
            return;
        }
        let events = match events {
            Ok(events) => events,
            Err(error) => {
                ak::warnln!("TransportWindows: Unable to see what happened on a socket: {error}");
                return;
            }
        };
        if (events.readable || events.closed) && self.read(transport, locals, events.closed) {
            return;
        }
        if events.writable {
            self.serve(transport, locals);
        }
    }

    fn serve_transports_needing_attention(&self, locals: &mut IoThreadLocals) {
        let mut transports_to_serve = std::mem::take(&mut locals.transports_to_serve);
        self.attention.take(&mut transports_to_serve);
        for transport in transports_to_serve.drain(..) {
            self.serve(&transport, locals);
        }
        locals.transports_to_serve = transports_to_serve;
    }

    fn read(&self, transport: &Arc<Shared>, locals: &mut IoThreadLocals, hung_up: bool) -> bool {
        let turn = transport.read_turn(locals, hung_up);
        if turn.io_is_over {
            self.finish(transport, locals);
            return true;
        }
        if !turn.found_drained && transport.barriers_waiting.load(Ordering::Acquire) > 0 {
            self.attention.request(transport);
        }
        if let Err(error) = transport.arm_read_probe(self) {
            if !is_end_of_stream(&error) {
                ak::warnln!("TransportWindows: Unable to wait for the pipe: {error}");
            }
            return self.read(transport, locals, true);
        }
        false
    }

    fn serve(&self, transport: &Arc<Shared>, locals: &mut IoThreadLocals) {
        if transport.io_thread_state.load() != IoThreadState::Stopped && !transport.is_watching.load(Ordering::Acquire)
        {
            if let Err(error) = transport.start_watching(self) {
                ak::warnln!("TransportWindows: Refusing a descriptor it can't wait on ({error})");
                transport.io_thread_state.store(IoThreadState::Stopped);
                self.finish(transport, locals);
                return;
            }
            if self.read(transport, locals, false) {
                return;
            }
        } else if transport.barriers_waiting.load(Ordering::Acquire) > 0 && self.read(transport, locals, false) {
            return;
        }
        let (io_is_over, has_more_to_send) = transport.do_pending_io(self, locals);
        if io_is_over {
            self.finish(transport, locals);
        } else if has_more_to_send {
            self.attention.request(transport);
        }
    }

    fn finish(&self, transport: &Arc<Shared>, locals: &mut IoThreadLocals) {
        if lock(&self.registrations).remove(&transport.registry_token).is_none() {
            return;
        }
        let abandoned_write = transport.stop_watching();
        drop(abandoned_write);
        let unsendable = self.end_io(transport);
        locals.keep_unsendable(unsendable);
    }

    fn end_io(&self, transport: &Arc<Shared>) -> VecDeque<OutgoingFrame> {
        transport.io_thread_state.store(IoThreadState::Stopped);
        let unsendable = transport.finish_io();
        self.attention.mark_io_finished(transport);
        unsendable
    }
}

pub struct TransportWindows {
    shared: Arc<Shared>,
    descriptor: Mutex<Option<OwnedDescriptor>>,
}

impl TransportWindows {
    pub fn create_paired() -> io::Result<(Self, PipeHandle)> {
        let (ours, theirs) = handle_broker::make_duplex_pipe()?;
        Ok((Self::new(ours)?, theirs.into()))
    }

    pub fn new(descriptor: OwnedDescriptor) -> io::Result<Self> {
        Self::from_handle(descriptor.into())
    }

    pub fn from_handle(handle: PipeHandle) -> io::Result<Self> {
        Self::with_read_notification_pipe(handle, None)
    }

    pub fn with_read_notification_pipe(
        handle: PipeHandle,
        read_notification_pipe: Option<OwnedHandle>,
    ) -> io::Result<Self> {
        Self::with_limits(handle, read_notification_pipe, MAX_UNPROCESSED_BUFFER_SIZE)
    }

    fn with_limits(
        handle: PipeHandle,
        read_notification_pipe: Option<OwnedHandle>,
        byte_limit: usize,
    ) -> io::Result<Self> {
        start_winsock();
        let io_thread = start_windows_io_thread()?;
        let PipeHandle {
            descriptor,
            unprocessed_bytes,
        } = handle;
        let is_socket = descriptor.is_socket();
        if is_socket {
            set_socket_nonblocking(socket_of(descriptor.as_raw()))?;
        }

        let mut receive = ReceiveState {
            unprocessed_bytes: Vec::new(),
            bytes_taken: 0,
            times_found_drained: 0,
            byte_limit,
        };
        let mut frames = Vec::new();
        let mut malformed_handover =
            if unprocessed_bytes.len() > byte_limit.min(HEADER_SIZE + TOKEN_SIZE + MAX_INLINE_PAYLOAD_SIZE) {
                Some("amount of incomplete frames")
            } else {
                receive.take_in(&unprocessed_bytes, &mut frames).err()
            };
        let mut messages = Vec::new();
        for frame in frames {
            match resolve_frame(frame) {
                Ok(message) => messages.push(message),
                Err(what) => {
                    malformed_handover = Some(what);
                    break;
                }
            }
        }
        let inbox = Inbox::new(read_notification_pipe.map(File::from));
        inbox.deliver(messages, |_| {});

        let shared = Arc::new(Shared {
            descriptor: descriptor.as_raw(),
            stream: Stream::new(is_socket)?,
            registry_token: io_thread.next_token.fetch_add(1, Ordering::Relaxed),
            channel: handle_broker::new_channel(),
            has_parked_attachments: AtomicBool::new(false),
            is_watching: AtomicBool::new(false),
            read_probe_is_armed: AtomicBool::new(false),
            io_thread_state: AtomicIoThreadState::new(),
            is_being_transferred: AtomicBool::new(false),
            send_failed: AtomicBool::new(false),
            stop_was_requested_by_owner: AtomicBool::new(false),
            disconnects_when_peer_stops_reading: AtomicBool::new(false),
            io_thread_membership: IoThreadMembership::default(),
            barriers_waiting: AtomicUsize::new(0),
            send: Mutex::new(SendState {
                backlog: VecDeque::new(),
                in_flight: None,
            }),
            sent: Condvar::new(),
            receive: Mutex::new(receive),
            inbox,
        });
        match malformed_handover {
            Some(what) => {
                ak::warnln!("TransportWindows: Refusing a malformed {what} handed over with the pipe");
                drop(io_thread.end_io(&shared));
            }
            None => io_thread.register(&shared),
        }
        Ok(Self {
            shared,
            descriptor: Mutex::new(Some(descriptor)),
        })
    }

    pub fn set_disconnects_when_peer_stops_reading(&self, value: bool) {
        self.shared
            .disconnects_when_peer_stops_reading
            .store(value, Ordering::Release);
    }

    pub fn post_message_with_any_number_of_attachments(
        &self,
        payload: OutgoingPayload<'_>,
        mut attachments: Vec<Attachment>,
    ) -> io::Result<()> {
        let payload = payload.bytes();
        crate::validate_message_size(payload.len(), 0)?;
        if !self.is_open() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let (location, inline_payload) = if payload.len() > MAX_INLINE_PAYLOAD_SIZE {
            attachments.push(Attachment::from_descriptor(copy_payload_to_section(payload)?));
            (SHARED_MEMORY_PAYLOAD, &[][..])
        } else {
            (INLINE_PAYLOAD, payload)
        };
        let attachment_count = attachments.len();
        let token = if attachment_count > 0 {
            let token = handle_broker::park(self.shared.channel, attachments)?;
            self.shared.has_parked_attachments.store(true, Ordering::Release);
            Some(token)
        } else {
            None
        };
        let frame = OutgoingFrame {
            bytes: build_frame(payload.len(), inline_payload, attachment_count, location, token),
            sent_byte_count: 0,
            token,
        };

        let disconnects = self.shared.disconnects_when_peer_stops_reading.load(Ordering::Acquire);
        let mut should_wake_io_thread = false;
        let mut unsendable = VecDeque::new();
        let mut refused = None;
        let result = {
            let mut send = lock(&self.shared.send);
            if !self.is_open() {
                refused = Some(frame);
                Err(io::ErrorKind::NotConnected.into())
            } else {
                let queued = if send.is_drained() {
                    match self.shared.write_directly(frame) {
                        DirectWrite::Written => None,
                        DirectWrite::Queue(frame) => Some(frame),
                        DirectWrite::Failed(error, frame) => {
                            unsendable = self.shared.fail_sending(&mut send, &error);
                            refused = Some(frame);
                            None
                        }
                    }
                } else {
                    Some(frame)
                };
                match queued {
                    Some(frame) if disconnects => {
                        let error = io::Error::other("the peer has stopped reading");
                        unsendable = self.shared.fail_sending(&mut send, &error);
                        refused = Some(frame);
                        Err(error)
                    }
                    Some(frame) => {
                        should_wake_io_thread = send.is_drained();
                        send.backlog.push_back(frame);
                        Ok(())
                    }
                    None => Ok(()),
                }
            }
        };
        drop(refused);
        drop(unsendable);
        if should_wake_io_thread {
            shared_io_thread().request_attention(&self.shared);
        }
        result
    }

    pub fn pending_message_count(&self) -> usize {
        lock(&self.shared.send).pending_message_count()
    }

    pub fn flush(&self) {
        self.flush_until(None);
    }

    /// Like [`Self::flush`], but returns at the deadline as well, if there is one.
    pub fn flush_until(&self, deadline: Option<MonotonicTime>) {
        let mut send = lock(&self.shared.send);
        while self.shared.io_thread_state.load() != IoThreadState::Stopped
            && !self.shared.send_failed.load(Ordering::Acquire)
            && !send.is_drained()
        {
            let Some(timeout) = wait_interval_until(deadline, FLUSH_WAKEUP_REARM_INTERVAL) else {
                return;
            };
            let (guard, timed_out) = wait_for(&self.shared.sent, send, timeout);
            send = guard;
            if timed_out {
                shared_io_thread().request_attention(&self.shared);
            }
        }
    }

    pub fn is_open(&self) -> bool {
        self.shared.io_thread_state.load() == IoThreadState::Running
            && !self.shared.send_failed.load(Ordering::Acquire)
            && !self.shared.inbox.peer_eof()
    }

    pub fn receive(&self) -> Option<ReceivedMessage> {
        self.shared.inbox.receive()
    }

    pub fn take_incoming(&self) -> (Vec<ReceivedMessage>, bool) {
        self.shared.inbox.take_incoming()
    }

    pub fn wait_until_readable(&self, deadline: Option<MonotonicTime>) {
        self.shared.inbox.wait_until_readable(deadline);
    }

    pub(crate) fn take_first_incoming_matching(
        &self,
        matches: impl FnMut(&[u8]) -> bool,
        deadline: Option<MonotonicTime>,
    ) -> Result<ReceivedMessage, crate::response_router::WaitError> {
        self.shared.inbox.take_first_matching(matches, deadline)
    }

    pub(crate) fn has_incoming_messages(&self) -> bool {
        self.shared.inbox.has_messages()
    }

    pub(crate) fn has_incoming_waiters(&self) -> bool {
        self.shared.inbox.has_waiters()
    }

    pub fn interrupt_wait_until_readable(&self) {
        self.shared.inbox.interrupt_wait_until_readable();
    }

    pub fn wait_until_incoming_is_current(&self) {
        assert!(
            !is_shared_io_thread(),
            "the shared IO thread must not wait for a transport's reads"
        );
        let descriptor = lock(&self.descriptor);
        if descriptor.is_none() {
            return;
        }
        let (target, times_found_drained) = {
            let receive = lock(&self.shared.receive);
            let readable = self.shared.readable_byte_count() as u64;
            (receive.bytes_taken + readable, receive.times_found_drained)
        };
        drop(descriptor);
        let barrier_is_reached = |incoming: &Incoming<ReceiveBarrier>| {
            incoming.barrier.bytes_published >= target
                || incoming.barrier.times_found_drained > times_found_drained
                || incoming.local_io_is_over
                || self.shared.inbox.peer_eof()
        };
        if barrier_is_reached(&self.shared.inbox.lock()) {
            return;
        }
        self.shared.barriers_waiting.fetch_add(1, Ordering::AcqRel);
        shared_io_thread().request_attention(&self.shared);
        let mut incoming = self.shared.inbox.lock();
        while !barrier_is_reached(&incoming) {
            incoming = self.shared.inbox.wait(incoming);
        }
        drop(incoming);
        self.shared.barriers_waiting.fetch_sub(1, Ordering::AcqRel);
    }

    /// Sets what the IO thread tells of every arrival as it hands it over, and of what is there to take already. It
    /// runs while the IO thread holds a lock, so it should only pass on what it hears.
    pub fn set_arrival_listener(&self, listener: ArrivalListener) {
        self.shared.inbox.set_arrival_listener(listener);
    }

    pub(crate) fn set_message_preparer(&self, preparer: crate::transport::MessagePreparer) {
        self.shared.inbox.set_message_preparer(preparer);
    }

    pub(crate) fn set_response_router(&self, response_router: Arc<crate::response_router::ResponseRouter>) {
        self.shared.inbox.set_response_router(response_router);
    }

    pub fn set_incoming_message_observer(
        &self,
        observer: Option<IncomingMessageObserver>,
    ) -> Option<IncomingMessageObserver> {
        self.shared.inbox.set_incoming_message_observer(observer)
    }

    pub fn acknowledge_read_notification(&self) {
        self.shared.inbox.acknowledge_read_notification();
    }

    pub fn schedule_read_notification_if_readable(&self) {
        self.shared.inbox.schedule_read_notification_if_readable();
    }

    pub fn close_after_sending_all_pending_messages(&self) {
        self.stop(IoThreadState::SendPendingMessagesAndStop);
        self.close_descriptor();
    }

    pub fn close(&self) {
        self.stop(IoThreadState::Stopped);
        self.close_descriptor();
    }

    pub fn release_for_transfer(&self) -> io::Result<PipeHandle> {
        self.shared.is_being_transferred.store(true, Ordering::Release);
        self.stop(IoThreadState::SendPendingMessagesAndStop);

        let descriptor = self.take_descriptor().ok_or(io::ErrorKind::NotConnected)?;
        let mut receive = lock(&self.shared.receive);
        Ok(PipeHandle {
            descriptor,
            unprocessed_bytes: std::mem::take(&mut receive.unprocessed_bytes),
        })
    }

    fn take_descriptor(&self) -> Option<OwnedDescriptor> {
        let _send = lock(&self.shared.send);
        lock(&self.descriptor).take()
    }

    fn close_descriptor(&self) {
        drop(self.take_descriptor());
    }

    fn stop(&self, desired_state: IoThreadState) {
        self.shared.stop_was_requested_by_owner.store(true, Ordering::Release);
        self.shared.io_thread_state.request_stop(desired_state);
        let io_thread = shared_io_thread();
        io_thread.request_attention(&self.shared);
        io_thread.attention.wait_until_io_is_finished(&self.shared);

        let backlog = std::mem::take(&mut lock(&self.shared.send).backlog);
        drop(backlog);
    }
}

impl Drop for TransportWindows {
    fn drop(&mut self) {
        self.stop(IoThreadState::Stopped);
        self.close_descriptor();
        self.shared.inbox.close_read_notification_pipe();
        drop(self.set_incoming_message_observer(None));
    }
}

pub struct BlockingChannel {
    descriptor: OwnedDescriptor,
    state: Mutex<BlockingChannelState>,
}

struct BlockingChannelState {
    read: OverlappedSlot,
    write: OverlappedSlot,
    unprocessed_bytes: Vec<u8>,
    read_buffer: Vec<u8>,
    is_broken: bool,
}

impl BlockingChannel {
    pub fn new(descriptor: OwnedDescriptor) -> io::Result<Self> {
        Ok(Self {
            descriptor,
            state: Mutex::new(BlockingChannelState {
                read: OverlappedSlot::new(Event::new_auto_reset()?),
                write: OverlappedSlot::new(Event::new_auto_reset()?),
                unprocessed_bytes: Vec::new(),
                read_buffer: vec![0; READ_BUFFER_SIZE],
                is_broken: false,
            }),
        })
    }

    pub fn exchange(&self, request: &[u8]) -> io::Result<Vec<u8>> {
        if request.len() > MAX_INLINE_PAYLOAD_SIZE {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut state = lock(&self.state);
        if state.is_broken {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let result = self.exchange_on(&mut state, request);
        if result.is_err() {
            state.is_broken = true;
        }
        result
    }

    fn exchange_on(&self, state: &mut BlockingChannelState, request: &[u8]) -> io::Result<Vec<u8>> {
        let handle = handle_of(self.descriptor.as_raw());
        let frame = build_frame(request.len(), request, 0, INLINE_PAYLOAD, None);
        match start_write(handle, &frame, &state.write)? {
            WriteStart::Done => {}
            WriteStart::Pending => {
                wait_for_transfer(handle, &state.write)?;
            }
        }
        loop {
            let mut frames = Vec::new();
            let parsed = parse_frames(&state.unprocessed_bytes, &mut frames)
                .map_err(|what| io::Error::new(io::ErrorKind::InvalidData, what))?;
            if let Some(frame) = frames.into_iter().next() {
                if frame.attachments.is_some() || parsed != state.unprocessed_bytes.len() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                state.unprocessed_bytes.clear();
                let ParsedPayload::Inline(bytes) = frame.payload else {
                    return Err(io::ErrorKind::InvalidData.into());
                };
                return Ok(bytes);
            }
            if state.unprocessed_bytes.len() > HEADER_SIZE + MAX_INLINE_PAYLOAD_SIZE {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let BlockingChannelState {
                read,
                read_buffer,
                unprocessed_bytes,
                ..
            } = state;
            let read = match start_read(handle, read_buffer, read)? {
                ReadStart::Done(read) => read,
                ReadStart::Pending => wait_for_transfer(handle, read)?,
            };
            if read == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            unprocessed_bytes.extend_from_slice(&read_buffer[..read]);
        }
    }
}

#[cfg(test)]
mod tests;
