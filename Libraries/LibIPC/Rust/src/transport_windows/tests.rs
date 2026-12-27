/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::windows_io::duplex_pipe;
use std::io::{Read, Write};
use std::os::windows::io::{AsRawHandle, OwnedHandle, OwnedSocket};
use std::sync::MutexGuard;
use std::sync::mpsc;
use std::time::Instant;

static BROKER: Mutex<()> = Mutex::new(());

fn broker() -> MutexGuard<'static, ()> {
    lock(&BROKER)
}

fn paired() -> (TransportWindows, TransportWindows) {
    let (a, handle) = TransportWindows::create_paired().unwrap();
    (a, TransportWindows::from_handle(handle).unwrap())
}

struct RawPeer {
    handle: OwnedHandle,
    slot: OverlappedSlot,
}

impl RawPeer {
    fn write(&self, bytes: &[u8]) {
        let handle = self.handle.as_raw_handle();
        match start_write(handle, bytes, &self.slot).unwrap() {
            WriteStart::Done => {}
            WriteStart::Pending => {
                wait_for_transfer(handle, &self.slot).unwrap();
            }
        }
    }

    fn read_messages(&self, count: usize) -> Vec<Vec<u8>> {
        let handle = self.handle.as_raw_handle();
        let mut unparsed = Vec::new();
        let mut messages = Vec::new();
        let mut buffer = vec![0; READ_BUFFER_SIZE];
        while messages.len() < count {
            let available = until(|| {
                let available = peek_available(handle).unwrap() as usize;
                (available > 0).then_some(available)
            });
            let length = available.min(buffer.len());
            let read = read_available(handle, &mut buffer[..length], &self.slot, Duration::from_secs(5)).unwrap();
            unparsed.extend_from_slice(&buffer[..read]);
            let mut frames = Vec::new();
            let parsed = parse_frames(&unparsed, &mut frames).unwrap();
            unparsed.drain(..parsed);
            for frame in frames {
                let ParsedPayload::Inline(bytes) = frame.payload else {
                    panic!("the test only reads inline payloads");
                };
                messages.push(bytes);
            }
        }
        messages
    }

    fn sees_end(&self) -> bool {
        matches!(peek_available(self.handle.as_raw_handle()), Err(error) if is_end_of_stream(&error))
    }
}

fn with_raw_peer() -> (TransportWindows, RawPeer) {
    let (ours, peer) = duplex_pipe().unwrap();
    let transport = TransportWindows::new(ours.into()).unwrap();
    let peer = RawPeer {
        handle: peer,
        slot: OverlappedSlot::new(Event::new_auto_reset().unwrap()),
    };
    (transport, peer)
}

fn until<T>(mut attempt: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(result) = attempt() {
            return result;
        }
        assert!(Instant::now() < deadline, "timed out");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn within<T: Send + 'static>(seconds: u64, work: impl FnOnce() -> T + Send + 'static) -> T {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(work());
    });
    receiver
        .recv_timeout(Duration::from_secs(seconds))
        .expect("the work finished in time")
}

fn frame(payload: &[u8], attachment_count: usize, location: u8, token: Option<Token>) -> Vec<u8> {
    build_frame(payload.len(), payload, attachment_count, location, token)
}

fn pipe_holding(byte: u8) -> Attachment {
    let (reader, mut writer) = std::io::pipe().unwrap();
    writer.write_all(&[byte]).unwrap();
    Attachment::from_descriptor(OwnedHandle::from(reader).into())
}

fn byte_in(attachment: Attachment) -> u8 {
    let mut byte = [0];
    File::from(attachment.into_descriptor()).read_exact(&mut byte).unwrap();
    byte[0]
}

fn payload_of_size(size: usize) -> Vec<u8> {
    (0..size).map(|index| (index % 251) as u8).collect()
}

#[test]
fn inline_frames_refuse_payloads_above_the_inline_limit() {
    let frames = frame_header(MAX_INLINE_PAYLOAD_SIZE + 1, 0, INLINE_PAYLOAD).to_vec();
    assert!(parse_frames(&frames, &mut Vec::new()).is_err());
}

#[test]
fn shared_memory_frames_refuse_payloads_that_fit_a_frame() {
    for size in [0, 1, MAX_INLINE_PAYLOAD_SIZE] {
        let mut frames = frame_header(size, 1, SHARED_MEMORY_PAYLOAD).to_vec();
        frames.extend_from_slice(&7u64.to_ne_bytes());
        assert!(parse_frames(&frames, &mut Vec::new()).is_err());
    }
}

#[test]
fn shared_memory_frames_need_a_section() {
    let frames = frame_header(MAX_INLINE_PAYLOAD_SIZE + 1, 0, SHARED_MEMORY_PAYLOAD).to_vec();
    assert!(parse_frames(&frames, &mut Vec::new()).is_err());
}

#[test]
fn frames_of_an_unknown_payload_location_are_refused() {
    let frames = frame_header(1, 0, 7).to_vec();
    assert!(parse_frames(&frames, &mut Vec::new()).is_err());
}

#[test]
fn an_incomplete_frame_is_left_for_later() {
    let whole = frame(&[1, 2, 3], 0, INLINE_PAYLOAD, None);
    let mut frames = Vec::new();
    assert_eq!(parse_frames(&whole[..whole.len() - 1], &mut frames).unwrap(), 0);
    assert!(frames.is_empty());
    assert_eq!(parse_frames(&whole, &mut frames).unwrap(), whole.len());
    assert_eq!(frames.len(), 1);
}

#[test]
fn messages_arrive_in_order() {
    let (a, b) = paired();
    for i in 0..100u32 {
        a.post_message(i.to_ne_bytes().to_vec(), Vec::new()).unwrap();
    }
    for i in 0..100u32 {
        assert_eq!(b.receive().unwrap().bytes(), i.to_ne_bytes());
    }
}

#[test]
fn messages_go_both_ways() {
    let (a, b) = paired();
    a.post_message(vec![1], Vec::new()).unwrap();
    b.post_message(vec![2], Vec::new()).unwrap();
    assert_eq!(b.receive().unwrap().bytes(), [1]);
    assert_eq!(a.receive().unwrap().bytes(), [2]);
}

#[test]
fn large_inline_messages_arrive_whole() {
    let (a, b) = paired();
    let bytes = payload_of_size(MAX_INLINE_PAYLOAD_SIZE);
    a.post_message(bytes.clone(), Vec::new()).unwrap();
    assert_eq!(b.receive().unwrap().bytes(), bytes);
}

#[test]
fn payloads_above_the_inline_limit_arrive_through_a_section() {
    let _broker = broker();
    let (a, b) = paired();
    let bytes = payload_of_size(3 * MAX_INLINE_PAYLOAD_SIZE + 5);
    a.post_message(bytes.clone(), vec![pipe_holding(4)]).unwrap();
    let message = b.receive().unwrap();
    assert_eq!(message.bytes(), bytes);
    assert_eq!(message.attachments.len(), 1);
    assert_eq!(byte_in(message.attachments.into_iter().next().unwrap()), 4);
}

#[test]
fn attachments_arrive_through_the_handle_broker() {
    let _broker = broker();
    let parked_before = handle_broker::parked_count();
    let (a, b) = paired();
    let attachments = (0..20).map(|i| pipe_holding(i as u8)).collect();
    a.post_message(vec![9], attachments).unwrap();
    let message = b.receive().unwrap();
    assert_eq!(message.bytes(), [9]);
    assert_eq!(message.attachments.len(), 20);
    for (i, attachment) in message.attachments.into_iter().enumerate() {
        assert_eq!(byte_in(attachment), i as u8);
    }
    assert_eq!(handle_broker::parked_count(), parked_before);
}

#[test]
fn the_peer_closing_ends_the_messages() {
    let (a, b) = paired();
    drop(a);
    assert!(b.receive().is_none());
    assert!(!b.is_open());
}

#[test]
fn data_written_before_the_peer_closed_is_still_read() {
    let (a, b) = paired();
    for i in 0..10u8 {
        a.post_message(vec![i; 1000], Vec::new()).unwrap();
    }
    drop(a);
    for i in 0..10u8 {
        assert_eq!(b.receive().unwrap().bytes(), vec![i; 1000]);
    }
    assert!(b.receive().is_none());
}

#[test]
fn closing_after_sending_delivers_the_backlog() {
    let (a, b) = paired();
    let bytes = payload_of_size(900 * 1024);
    for _ in 0..4 {
        a.post_message(bytes.clone(), Vec::new()).unwrap();
    }
    let reader = std::thread::spawn(move || {
        let mut count = 0;
        while let Some(message) = b.receive() {
            assert_eq!(message.bytes().len(), 900 * 1024);
            count += 1;
        }
        count
    });
    a.close_after_sending_all_pending_messages();
    assert_eq!(reader.join().unwrap(), 4);
}

#[test]
fn posts_never_block_when_both_peers_stop_reading() {
    let _broker = broker();
    let (a, b) = paired();
    let (a, b) = (Arc::new(a), Arc::new(b));
    let post_burst = |transport: Arc<TransportWindows>| {
        move || {
            for _ in 0..16 {
                transport.post_message(payload_of_size(900 * 1024), Vec::new()).unwrap();
            }
            for _ in 0..4 {
                transport
                    .post_message(payload_of_size(3 * 1024 * 1024), Vec::new())
                    .unwrap();
            }
            transport
        }
    };
    let a = within(10, post_burst(a));
    let b = within(10, post_burst(b));
    let count_messages = |transport: Arc<TransportWindows>| {
        move || {
            let mut sizes = Vec::new();
            for _ in 0..20 {
                sizes.push(transport.receive().unwrap().bytes().len());
            }
            sizes
        }
    };
    let from_b = within(20, count_messages(Arc::clone(&a)));
    let from_a = within(20, count_messages(Arc::clone(&b)));
    for sizes in [from_a, from_b] {
        assert_eq!(sizes[..16], [900 * 1024; 16]);
        assert_eq!(sizes[16..], [3 * 1024 * 1024; 4]);
    }
}

#[test]
fn a_backlog_posted_by_a_thread_that_exits_arrives_whole() {
    let (transport, peer) = with_raw_peer();
    let transport = Arc::new(transport);
    let poster = Arc::clone(&transport);
    std::thread::spawn(move || {
        for i in 0..8u8 {
            poster.post_message(vec![i; 900 * 1024], Vec::new()).unwrap();
        }
    })
    .join()
    .unwrap();
    assert!(transport.pending_message_count() > 0);
    let messages = peer.read_messages(8);
    for (i, message) in messages.into_iter().enumerate() {
        assert_eq!(message, vec![i as u8; 900 * 1024]);
    }
}

#[test]
fn flush_waits_for_the_backlog() {
    let (transport, peer) = with_raw_peer();
    for _ in 0..4 {
        transport.post_message(payload_of_size(900 * 1024), Vec::new()).unwrap();
    }
    assert!(transport.pending_message_count() > 0);
    let reader = std::thread::spawn(move || peer.read_messages(4).len());
    transport.flush();
    assert_eq!(transport.pending_message_count(), 0);
    assert_eq!(reader.join().unwrap(), 4);
}

#[test]
fn a_flush_with_a_deadline_gives_up_on_a_peer_that_does_not_read() {
    let (transport, _peer_that_never_reads) = with_raw_peer();
    for _ in 0..4 {
        transport.post_message(payload_of_size(900 * 1024), Vec::new()).unwrap();
    }
    transport.flush_until(Some(
        ak::time::MonotonicTime::now() + ak::time::Duration::from_milliseconds(100),
    ));
    assert!(transport.pending_message_count() > 0);
}

#[test]
fn malformed_frames_end_the_messages() {
    let (transport, peer) = with_raw_peer();
    peer.write(&frame_header(1, 0, 7));
    assert!(transport.receive().is_none());
    assert!(!transport.is_open());
}

#[test]
fn complete_messages_are_delivered_before_a_malformed_frame() {
    let (transport, peer) = with_raw_peer();
    let mut bytes = frame(&[1], 0, INLINE_PAYLOAD, None);
    bytes.extend_from_slice(&frame(&[2], 0, INLINE_PAYLOAD, None));
    bytes.extend_from_slice(&frame_header(1, 0, 9));
    peer.write(&bytes);
    assert_eq!(transport.receive().unwrap().bytes(), [1]);
    assert_eq!(transport.receive().unwrap().bytes(), [2]);
    assert!(transport.receive().is_none());
}

#[test]
fn an_unknown_token_ends_the_messages() {
    let _broker = broker();
    let (transport, peer) = with_raw_peer();
    peer.write(&frame(&[1], 1, INLINE_PAYLOAD, Some(0x1234_5678_9abc_def0)));
    assert!(transport.receive().is_none());
}

#[test]
fn a_section_shorter_than_its_payload_ends_the_messages() {
    let _broker = broker();
    let (transport, peer) = with_raw_peer();
    let section = Attachment::from_descriptor(copy_payload_to_section(&[1; 16]).unwrap());
    let token = handle_broker::park(handle_broker::new_channel(), vec![section]).unwrap();
    peer.write(&build_frame(
        2 * MAX_INLINE_PAYLOAD_SIZE,
        &[],
        1,
        SHARED_MEMORY_PAYLOAD,
        Some(token),
    ));
    assert!(transport.receive().is_none());
}

#[test]
fn the_receive_barrier_takes_in_what_was_written() {
    let (transport, peer) = with_raw_peer();
    for i in 0..3u8 {
        peer.write(&frame(&[i], 0, INLINE_PAYLOAD, None));
    }
    transport.wait_until_incoming_is_current();
    let (messages, peer_eof) = transport.take_incoming();
    assert_eq!(messages.len(), 3);
    assert!(!peer_eof);
}

#[test]
fn the_receive_barrier_does_not_wait_for_an_incomplete_frame() {
    let (transport, peer) = with_raw_peer();
    let whole = frame(&[1, 2, 3, 4], 0, INLINE_PAYLOAD, None);
    peer.write(&whole[..whole.len() - 2]);
    within(10, move || {
        transport.wait_until_incoming_is_current();
        transport
    });
}

#[test]
fn a_frame_cut_in_two_by_a_transfer_arrives_whole() {
    let (transport, peer) = with_raw_peer();
    let whole = frame(&payload_of_size(5000), 0, INLINE_PAYLOAD, None);
    peer.write(&whole[..1000]);
    transport.wait_until_incoming_is_current();
    let handle = transport.release_for_transfer().unwrap();
    assert_eq!(handle.unprocessed_bytes, whole[..1000]);
    drop(transport);
    let successor = TransportWindows::from_handle(handle).unwrap();
    peer.write(&whole[1000..]);
    assert_eq!(successor.receive().unwrap().bytes(), payload_of_size(5000));
}

#[test]
fn a_transfer_hands_over_a_quiet_pipe() {
    for i in 0..200u32 {
        let (a, b) = paired();
        let handle = b.release_for_transfer().unwrap();
        drop(b);
        let successor = TransportWindows::from_handle(handle).unwrap();
        a.post_message(i.to_ne_bytes().to_vec(), Vec::new()).unwrap();
        assert_eq!(successor.receive().unwrap().bytes(), i.to_ne_bytes());
        successor.post_message(vec![1], Vec::new()).unwrap();
        assert_eq!(a.receive().unwrap().bytes(), [1]);
    }
}

#[test]
fn messages_that_arrived_whole_stay_with_the_old_owner() {
    let (a, b) = paired();
    a.post_message(vec![1], Vec::new()).unwrap();
    until(|| (b.shared.inbox.lock().messages.len() == 1).then_some(()));
    let handle = b.release_for_transfer().unwrap();
    assert!(handle.unprocessed_bytes.is_empty());
    assert_eq!(b.receive().unwrap().bytes(), [1]);
    let successor = TransportWindows::from_handle(handle).unwrap();
    a.post_message(vec![2], Vec::new()).unwrap();
    assert_eq!(successor.receive().unwrap().bytes(), [2]);
}

#[test]
fn disconnecting_when_the_peer_stops_reading_refuses_and_closes() {
    let (a, _peer) = with_raw_peer();
    a.set_disconnects_when_peer_stops_reading(true);
    let mut refused = false;
    for _ in 0..4 {
        if a.post_message(payload_of_size(900 * 1024), Vec::new()).is_err() {
            refused = true;
            break;
        }
    }
    assert!(refused);
    assert!(!a.is_open());
    assert_eq!(a.pending_message_count(), 0);
}

#[test]
fn closing_discards_the_attachments_of_unsent_messages() {
    let _broker = broker();
    let parked_before = handle_broker::parked_count();
    let (a, peer) = with_raw_peer();
    for _ in 0..3 {
        a.post_message(payload_of_size(900 * 1024), Vec::new()).unwrap();
    }
    for i in 0..5u8 {
        a.post_message(vec![i], vec![pipe_holding(i)]).unwrap();
    }
    assert!(a.pending_message_count() >= 5);
    a.close();
    assert_eq!(handle_broker::parked_count(), parked_before);
    drop(peer);
}

#[test]
fn a_peer_that_goes_away_has_its_parked_attachments_forgotten() {
    let _broker = broker();
    let parked_before = handle_broker::parked_count();
    let (a, b) = paired();
    a.post_message(vec![1], vec![pipe_holding(1)]).unwrap();
    a.flush();
    drop(b);
    until(|| (!a.is_open()).then_some(()));
    until(|| a.shared.io_thread_membership.io_is_finished().then_some(()));
    assert_eq!(handle_broker::parked_count(), parked_before);
}

#[test]
fn posts_are_refused_once_the_peer_is_gone() {
    let (a, b) = paired();
    drop(b);
    assert!(a.receive().is_none());
    assert!(a.post_message(vec![1], Vec::new()).is_err());
}

#[test]
fn a_read_notification_waits_for_its_acknowledgement() {
    let (a, handle) = TransportWindows::create_paired().unwrap();
    let (reader, writer) = std::io::pipe().unwrap();
    let b = TransportWindows::with_read_notification_pipe(handle, Some(OwnedHandle::from(writer))).unwrap();
    let reader = OwnedHandle::from(reader);
    let pending = || peek_available(reader.as_raw_handle()).unwrap();
    a.post_message(vec![1], Vec::new()).unwrap();
    until(|| (pending() == 1).then_some(()));
    a.post_message(vec![2], Vec::new()).unwrap();
    until(|| (b.shared.inbox.lock().messages.len() == 2).then_some(()));
    assert_eq!(pending(), 1);
    let (messages, _) = b.take_incoming();
    assert_eq!(messages.len(), 2);
    b.acknowledge_read_notification();
    a.post_message(vec![3], Vec::new()).unwrap();
    until(|| (pending() == 2).then_some(()));
}

#[test]
fn the_observer_sees_every_message_and_the_end() {
    let (a, b) = paired();
    let (sender, receiver) = mpsc::channel();
    drop(b.set_incoming_message_observer(Some(Box::new(move |bytes: &[u8]| {
        let _ = sender.send(bytes.to_vec());
    }))));
    a.post_message(vec![1, 2], Vec::new()).unwrap();
    assert_eq!(receiver.recv_timeout(Duration::from_secs(10)).unwrap(), [1, 2]);
    drop(a);
    assert!(receiver.recv_timeout(Duration::from_secs(10)).unwrap().is_empty());
}

#[test]
fn a_wait_until_readable_ends_at_its_deadline() {
    let (_a, b) = paired();
    let start = Instant::now();
    b.wait_until_readable(Some(MonotonicTime::now() + ak::time::Duration::from_milliseconds(50)));
    assert!(start.elapsed() >= Duration::from_millis(40));
}

#[test]
fn transports_keep_to_themselves() {
    let pairs: Vec<_> = (0..32).map(|_| paired()).collect();
    for (index, (a, _)) in pairs.iter().enumerate() {
        a.post_message((index as u32).to_ne_bytes().to_vec(), Vec::new())
            .unwrap();
    }
    for (index, (_, b)) in pairs.iter().enumerate() {
        assert_eq!(b.receive().unwrap().bytes(), (index as u32).to_ne_bytes());
    }
}

fn socket_pair() -> (TransportWindows, TransportWindows) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let connecting = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (accepted, _) = listener.accept().unwrap();
    let descriptor = |socket: std::net::TcpStream| OwnedDescriptor::from(OwnedSocket::from(socket));
    (
        TransportWindows::new(descriptor(connecting)).unwrap(),
        TransportWindows::new(descriptor(accepted)).unwrap(),
    )
}

#[test]
fn socket_transports_carry_messages_both_ways() {
    let _broker = broker();
    let (a, b) = socket_pair();
    a.post_message(vec![1], Vec::new()).unwrap();
    b.post_message(vec![2], vec![pipe_holding(5)]).unwrap();
    assert_eq!(b.receive().unwrap().bytes(), [1]);
    let message = a.receive().unwrap();
    assert_eq!(message.bytes(), [2]);
    assert_eq!(byte_in(message.attachments.into_iter().next().unwrap()), 5);
}

#[test]
fn socket_transports_carry_large_messages_without_blocking() {
    let _broker = broker();
    let (a, b) = socket_pair();
    let (a, b) = (Arc::new(a), Arc::new(b));
    let poster = Arc::clone(&a);
    within(10, move || {
        for _ in 0..8 {
            poster.post_message(payload_of_size(900 * 1024), Vec::new()).unwrap();
        }
        poster
            .post_message(payload_of_size(2 * MAX_INLINE_PAYLOAD_SIZE), Vec::new())
            .unwrap();
    });
    for _ in 0..8 {
        assert_eq!(b.receive().unwrap().bytes(), payload_of_size(900 * 1024));
    }
    assert_eq!(
        b.receive().unwrap().bytes(),
        payload_of_size(2 * MAX_INLINE_PAYLOAD_SIZE)
    );
    drop(a);
    assert!(b.receive().is_none());
}

#[test]
fn a_raw_peer_hanging_up_is_seen() {
    let (transport, peer) = with_raw_peer();
    drop(transport);
    until(|| peer.sees_end().then_some(()));
}

#[test]
fn a_blocking_channel_exchanges_requests_with_a_transport() {
    let (ours, theirs) = duplex_pipe().unwrap();
    let server = TransportWindows::new(ours.into()).unwrap();
    let channel = BlockingChannel::new(theirs.into()).unwrap();
    let server = std::thread::spawn(move || {
        while let Some(message) = server.receive() {
            let mut reply = message.bytes().to_vec();
            reply.reverse();
            if server.post_message(reply, Vec::new()).is_err() {
                break;
            }
        }
    });
    for i in 0..50u8 {
        assert_eq!(channel.exchange(&[i, 1, 2]).unwrap(), [2, 1, i]);
    }
    let large = payload_of_size(200 * 1024);
    let mut reversed = large.clone();
    reversed.reverse();
    assert_eq!(channel.exchange(&large).unwrap(), reversed);
    drop(channel);
    server.join().unwrap();
}

#[test]
fn a_blocking_channel_fails_once_its_peer_is_gone() {
    let (ours, theirs) = duplex_pipe().unwrap();
    let channel = BlockingChannel::new(theirs.into()).unwrap();
    drop(ours);
    assert!(channel.exchange(&[1]).is_err());
    assert!(channel.exchange(&[1]).is_err());
}
