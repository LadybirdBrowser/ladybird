/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The response filters of webRequest.filterResponseData(): the Hub passes the body of a response between RequestServer
//! and the extension that filters it.
//!
//! RequestServer takes one filter for each response, a stream, and one filter of an extension, its link, may join it.
//! The extension gets the body as RequestServer sends it, and what it writes goes to RequestServer.
//!
//! An extension's process is not trusted: the Hub bounds what each extension may have it hold, over all of its
//! processes, and a link that breaks the rules ends as if it disconnected.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;

use crate::ffi_bytes::FfiBytes;
use crate::rust_panic::abort_on_panic;

/// The most body bytes that an extension was sent and did not take yet, over all of its filters.
const MAX_IN_FLIGHT_PER_EXTENSION: usize = 8 * 1024 * 1024;
/// The longest write.
const MAX_WRITE_SIZE: usize = 32 * 1024 * 1024;
const MAX_FILTERS_PER_EXTENSION: usize = 512;
const MAX_FILTERS: usize = 4096;

/// The error of a filter that could not start or that failed.
const INVALID_REQUEST_ID: &str = "Invalid request ID";
/// The error of a filter whose response is a redirect.
const CHANNEL_REDIRECTED: &str = "Channel redirected";
/// The error of a filter that kept as much of the body as it may without having written. The rest of the body goes on
/// unfiltered.
const RESPONSE_TOO_LARGE: &str = "Response body too large to filter";
/// The error of a filter that wrote more than the page may be made to wait for, so the response failed.
const OUTPUT_TOO_LARGE: &str = "Filtered response body too large";
/// The error of a filter whose extension stopped responding. The rest of the body goes on unfiltered.
const NOT_RESPONDING: &str = "The extension did not respond";

/// Why RequestServer ended a filter without the whole body, as response_body_filter_failed() of
/// RequestServerControlClient.ipc numbers it.
const SERVER_FAILURE_REDIRECTED: u8 = 1;
const SERVER_FAILURE_BODY_TOO_LARGE: u8 = 2;
const SERVER_FAILURE_OUTPUT_TOO_LARGE: u8 = 3;

/// A filter of RequestServer, which names a stream.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct StreamKey {
    server: u64,
    filter: u64,
}

/// What the Hub is to tell RequestServer of a filter, as RequestServerControl.ipc names it.
#[derive(Debug, PartialEq, Eq)]
enum ServerCommand {
    Write(Vec<u8>),
    Acknowledge(u32),
    Close,
    Disconnect,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    /// More of the body, for the link's ondata.
    Deliver { link: u64, data: Vec<u8> },
    /// The link ends: onstop without an error, onerror with one.
    End { link: u64, error: Option<&'static str> },
    /// The link is gone, so the Hub forgets what it keeps for it.
    Forget { link: u64 },
    ToServer {
        server: u64,
        filter: u64,
        command: ServerCommand,
    },
}

/// What a link asks for, as the renderer sends it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Command {
    Write,
    Acknowledge,
    Close,
    Disconnect,
}

impl Command {
    fn from_u8(value: u8) -> Option<Self> {
        Some(match value {
            1 => Self::Write,
            2 => Self::Acknowledge,
            3 => Self::Close,
            4 => Self::Disconnect,
            _ => return None,
        })
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Usage {
    filters: usize,
    in_flight: usize,
}

struct Link {
    id: u64,
    extension: String,
    /// What RequestServer sent and waits to go to the extension. The Hub has not acknowledged it to RequestServer,
    /// which passes it on itself if the link goes away.
    input: VecDeque<Vec<u8>>,
    /// What was sent to the extension and it did not give to ondata yet, which goes on in its place if it goes away
    /// first. The renderer acknowledges a chunk as it gives it to ondata.
    delivered: VecDeque<Vec<u8>>,
    in_flight: usize,
    input_ended: bool,
    told_input_ended: bool,
    has_written: bool,
}

struct Stream {
    /// The request that the stream was asked for with, until the body starts.
    pending_request: Option<u64>,
    /// None once the link went away before the body started.
    link: Option<Link>,
}

#[derive(Default)]
struct ResponseFilters {
    streams: HashMap<StreamKey, Stream>,
    links: HashMap<u64, StreamKey>,
    usage: HashMap<String, Usage>,
    next_id: u64,
    actions: Vec<Action>,
    /// The extensions that may be sent more, as a link of theirs went away with what it was sent.
    freed_extensions: Vec<String>,
}

/// The outcome of an attach: the link, and the filter to ask RequestServer for with the decision of the event, if the
/// link starts a stream.
#[derive(Debug, PartialEq, Eq)]
struct Attached {
    pub link: u64,
    pub new_server_filter: Option<u64>,
}

impl ResponseFilters {
    fn usage_of(&mut self, extension: &str) -> &mut Usage {
        self.usage.entry(extension.to_owned()).or_default()
    }

    /// Attaches a filter of the extension to the response of the request with the ID that the Hub gave it, from
    /// RequestServer with the ID. The caller checked that the extension may filter it, and that the request waits for
    /// a decision. Returns None if the response has a filter already, or if the extension, or all of them, have as many
    /// filters as they may.
    pub fn attach(&mut self, server: u64, request_id: u64, extension: &str) -> Option<Attached> {
        if self.links.len() >= MAX_FILTERS
            || self
                .usage
                .get(extension)
                .is_some_and(|usage| usage.filters >= MAX_FILTERS_PER_EXTENSION)
        {
            return None;
        }
        let existing = self
            .streams
            .iter()
            .find(|(key, stream)| key.server == server && stream.pending_request == Some(request_id))
            .map(|(key, stream)| (*key, stream.link.is_some()));
        // NB: A response has one filter. The first that attaches keeps it, and a later one fails.
        let (key, new_server_filter) = match existing {
            Some((_, true)) => return None,
            Some((key, false)) => (key, None),
            None => {
                self.next_id += 1;
                let key = StreamKey {
                    server,
                    filter: self.next_id,
                };
                self.streams.insert(
                    key,
                    Stream {
                        pending_request: Some(request_id),
                        link: None,
                    },
                );
                (key, Some(key.filter))
            }
        };
        self.next_id += 1;
        let link = self.next_id;
        self.usage_of(extension).filters += 1;
        self.links.insert(link, key);
        self.streams.get_mut(&key)?.link = Some(Link {
            id: link,
            extension: extension.to_owned(),
            input: VecDeque::new(),
            delivered: VecDeque::new(),
            in_flight: 0,
            input_ended: false,
            told_input_ended: false,
            has_written: false,
        });
        Some(Attached {
            link,
            new_server_filter,
        })
    }

    /// Gives what the Hub is to do, once the other filters of the extensions whose links went away were sent what they
    /// may have now.
    pub fn take_actions(&mut self) -> Vec<Action> {
        while let Some(extension) = self.freed_extensions.pop() {
            self.pump_extension(&extension);
        }
        std::mem::take(&mut self.actions)
    }

    fn pump_extension(&mut self, extension: &str) {
        let keys: Vec<_> = self
            .streams
            .iter()
            .filter(|(_, stream)| stream.link.as_ref().is_some_and(|link| link.extension == extension))
            .map(|(key, _)| *key)
            .collect();
        for key in keys {
            self.pump(key);
        }
    }

    /// The body starts. Returns false if the link went away already, so that the filter of RequestServer was
    /// disconnected.
    fn start(&mut self, key: StreamKey) -> bool {
        let Some(stream) = self.streams.get_mut(&key) else {
            return false;
        };
        stream.pending_request = None;
        if stream.link.is_none() {
            self.streams.remove(&key);
            self.tell_server(key, ServerCommand::Disconnect);
            return false;
        }
        true
    }

    fn link_mut(&mut self, key: StreamKey) -> Option<&mut Link> {
        self.streams.get_mut(&key)?.link.as_mut()
    }

    /// RequestServer sent more of the body.
    pub fn server_data(&mut self, server: u64, filter: u64, data: Vec<u8>) {
        let key = StreamKey { server, filter };
        if !self.start(key) {
            return;
        }
        if let Some(link) = self.link_mut(key)
            && !data.is_empty()
            && !link.input_ended
        {
            link.input.push_back(data);
        }
        self.pump(key);
    }

    /// RequestServer sent all of the body.
    pub fn server_finished(&mut self, server: u64, filter: u64) {
        let key = StreamKey { server, filter };
        if !self.start(key) {
            return;
        }
        if let Some(link) = self.link_mut(key) {
            link.input_ended = true;
        }
        self.pump(key);
    }

    /// RequestServer ended the filter without the whole body, for the reason as it numbers them.
    pub fn server_failed(&mut self, server: u64, filter: u64, reason: u8) {
        let key = StreamKey { server, filter };
        // NB: As in other browsers, the filter of a response that fails once its body started stops as if it were
        //     whole.
        let error = if reason == SERVER_FAILURE_REDIRECTED {
            Some(CHANNEL_REDIRECTED)
        } else if reason == SERVER_FAILURE_BODY_TOO_LARGE {
            Some(RESPONSE_TOO_LARGE)
        } else if reason == SERVER_FAILURE_OUTPUT_TOO_LARGE {
            // NB: The filter may have had onstop already, and it must learn that its output was dropped.
            Some(OUTPUT_TOO_LARGE)
        } else if self
            .streams
            .get(&key)
            .is_some_and(|stream| stream.pending_request.is_none())
        {
            None
        } else {
            Some(INVALID_REQUEST_ID)
        };
        self.end_stream(key, error);
    }

    /// RequestServer went away, with each of its filters.
    pub fn server_went_away(&mut self, server: u64) {
        let keys: Vec<_> = self
            .streams
            .keys()
            .filter(|key| key.server == server)
            .copied()
            .collect();
        for key in keys {
            self.end_stream(key, Some(INVALID_REQUEST_ID));
        }
    }

    /// Ends the link of the stream, with the error if any, and forgets the stream. RequestServer is told nothing.
    fn end_stream(&mut self, key: StreamKey, error: Option<&'static str>) {
        let Some(link) = self.streams.remove(&key).and_then(|stream| stream.link) else {
            return;
        };
        self.actions.push(Action::End { link: link.id, error });
        self.forget_link(&link);
    }

    fn forget_link(&mut self, link: &Link) {
        self.links.remove(&link.id);
        if link.in_flight > 0 && !self.freed_extensions.contains(&link.extension) {
            self.freed_extensions.push(link.extension.clone());
        }
        let usage = self.usage_of(&link.extension);
        usage.filters -= 1;
        usage.in_flight -= link.in_flight;
        if *usage == Usage::default() {
            self.usage.remove(&link.extension);
        }
        self.actions.push(Action::Forget { link: link.id });
    }

    fn tell_server(&mut self, key: StreamKey, command: ServerCommand) {
        self.actions.push(Action::ToServer {
            server: key.server,
            filter: key.filter,
            command,
        });
    }

    /// The link's extension asks for the command. Commands for a link that ended are dropped, as the extension may not
    /// have learned of its end yet.
    pub fn command(&mut self, link: u64, command: Command, argument: u64, data: Vec<u8>) {
        let Some(&key) = self.links.get(&link) else {
            return;
        };
        let Some(has_started) = self.streams.get(&key).map(|stream| stream.pending_request.is_none()) else {
            return;
        };
        // NB: A link has nothing to write, take or close before the body starts, which RequestServer does not filter
        //     until it learns of the filter with the decision.
        if !has_started {
            if matches!(command, Command::Close | Command::Disconnect) {
                self.remove_link(key);
            }
            return;
        }
        match command {
            Command::Write => self.write(key, data),
            Command::Acknowledge => self.acknowledge(key, argument),
            Command::Close => self.close(key),
            Command::Disconnect => self.remove_link(key),
        }
    }

    /// The link's extension, process or document went away, or the process stopped responding, so the rest of the body
    /// goes on without it. A link whose process is still there learns of it with the error.
    pub fn drop_link(&mut self, link: u64, error: Option<&'static str>) {
        let Some(&key) = self.links.get(&link) else {
            return;
        };
        if error.is_some() {
            self.actions.push(Action::End { link, error });
        }
        self.remove_link(key);
    }

    /// The link fails: its extension learns of the error, and the rest of the body goes on as if it had disconnected.
    fn fail(&mut self, key: StreamKey) {
        if let Some(link) = self.link_mut(key).map(|link| link.id) {
            self.drop_link(link, Some(INVALID_REQUEST_ID));
        }
    }

    fn write(&mut self, key: StreamKey, data: Vec<u8>) {
        if data.len() > MAX_WRITE_SIZE {
            return self.fail(key);
        }
        let Some(link) = self.link_mut(key) else {
            return;
        };
        link.has_written = true;
        // NB: An empty write goes to RequestServer too, which then no longer keeps the original body.
        self.tell_server(key, ServerCommand::Write(data));
    }

    /// The renderer gave the count of bytes that the link was sent to ondata. Fails the link if it was not sent that
    /// many.
    fn acknowledge(&mut self, key: StreamKey, byte_count: u64) {
        let Some(link) = self.link_mut(key) else {
            return;
        };
        let Some(mut taken) = usize::try_from(byte_count)
            .ok()
            .filter(|byte_count| *byte_count <= link.in_flight)
        else {
            return self.fail(key);
        };
        link.in_flight -= taken;
        let total = taken;
        while taken > 0 {
            let Some(front) = link.delivered.front_mut() else {
                break;
            };
            if front.len() <= taken {
                taken -= front.len();
                link.delivered.pop_front();
            } else {
                front.drain(..taken);
                taken = 0;
            }
        }
        let extension = link.extension.clone();
        self.usage_of(&extension).in_flight -= total;
        // NB: The extension may now be sent more for any of its filters.
        self.pump_extension(&extension);
    }

    /// The link's output, and with it the response, ends.
    fn close(&mut self, key: StreamKey) {
        self.tell_server(key, ServerCommand::Close);
        if let Some(link) = self.streams.remove(&key).and_then(|stream| stream.link) {
            self.forget_link(&link);
        }
    }

    /// Removes the link, whose input goes on as if it had never been attached: all of it if the link never wrote, which
    /// RequestServer kept, else what ondata was not given, then what RequestServer did not hear was taken.
    fn remove_link(&mut self, key: StreamKey) {
        let Some(stream) = self.streams.get_mut(&key) else {
            return;
        };
        let has_started = stream.pending_request.is_none();
        let Some(mut link) = stream.link.take() else {
            return;
        };
        self.forget_link(&link);
        if !has_started {
            // NB: RequestServer learns of the filter with the decision, and the stream ends once the body starts.
            return;
        }
        self.streams.remove(&key);
        if link.has_written {
            let rest: Vec<u8> = link.delivered.drain(..).flatten().collect();
            if !rest.is_empty() {
                self.tell_server(key, ServerCommand::Write(rest));
            }
        }
        self.tell_server(key, ServerCommand::Disconnect);
    }

    /// Sends the link what the cap of its extension lets it have, acknowledging it to RequestServer, and tells the link
    /// once its input ended.
    fn pump(&mut self, key: StreamKey) {
        let Some(link) = self.streams.get_mut(&key).and_then(|stream| stream.link.as_mut()) else {
            return;
        };
        let usage = self.usage.entry(link.extension.clone()).or_default();
        let mut acknowledged = 0;
        while let Some(front) = link.input.front_mut() {
            let room = MAX_IN_FLIGHT_PER_EXTENSION.saturating_sub(usage.in_flight);
            if room == 0 {
                break;
            }
            let length = front.len().min(room);
            let data = if length == front.len() {
                link.input.pop_front().unwrap_or_default()
            } else {
                let rest = front.split_off(length);
                std::mem::replace(front, rest)
            };
            link.in_flight += length;
            usage.in_flight += length;
            acknowledged += length;
            link.delivered.push_back(data.clone());
            self.actions.push(Action::Deliver { link: link.id, data });
        }
        // NB: A link learns that its input ended once it was sent all of it, which it then writes and closes.
        let tell_end = link.input_ended && link.input.is_empty() && !link.told_input_ended;
        if tell_end {
            link.told_input_ended = true;
            let link = link.id;
            self.actions.push(Action::End { link, error: None });
        }
        if acknowledged > 0 {
            // NB: RequestServer sends at most 1 MiB that it was not told of, in chunks of at most 64 KiB.
            self.tell_server(
                key,
                ServerCommand::Acknowledge(u32::try_from(acknowledged).unwrap_or(u32::MAX)),
            );
        }
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.streams.is_empty() && self.links.is_empty() && self.usage.is_empty()
    }
}

thread_local! {
    // NB: The Hub passes the bodies on its main thread.
    static FILTERS: RefCell<ResponseFilters> = RefCell::default();
}

/// Where the Hub sends what the filters ask for.
#[repr(C)]
pub struct FfiResponseFilterSink {
    pub ctx: *mut c_void,
    pub deliver: unsafe extern "C" fn(ctx: *mut c_void, link: u64, data: FfiBytes),
    /// An empty error is none.
    pub end: unsafe extern "C" fn(ctx: *mut c_void, link: u64, error: FfiBytes),
    pub forget: unsafe extern "C" fn(ctx: *mut c_void, link: u64),
    /// The command is 1 to write the data, 2 to acknowledge the count, 3 to close, and 4 to disconnect.
    pub to_server:
        unsafe extern "C" fn(ctx: *mut c_void, server: u64, filter: u64, command: u8, count: u32, data: FfiBytes),
}

fn with_filters(sink: &FfiResponseFilterSink, steps: impl FnOnce(&mut ResponseFilters)) {
    let actions = FILTERS.with_borrow_mut(|filters| {
        steps(filters);
        filters.take_actions()
    });
    // NB: The sink sends messages, which reach no filter before the next call.
    for action in actions {
        // SAFETY: The caller passes a sink that may be called with its context.
        unsafe {
            match action {
                Action::Deliver { link, data } => (sink.deliver)(sink.ctx, link, FfiBytes::from_slice(&data)),
                Action::End { link, error } => {
                    (sink.end)(
                        sink.ctx,
                        link,
                        FfiBytes::from_slice(error.unwrap_or_default().as_bytes()),
                    );
                }
                Action::Forget { link } => (sink.forget)(sink.ctx, link),
                Action::ToServer {
                    server,
                    filter,
                    command,
                } => {
                    let (command, count, data) = match command {
                        ServerCommand::Write(data) => (1, 0, data),
                        ServerCommand::Acknowledge(count) => (2, count, Vec::new()),
                        ServerCommand::Close => (3, 0, Vec::new()),
                        ServerCommand::Disconnect => (4, 0, Vec::new()),
                    };
                    (sink.to_server)(sink.ctx, server, filter, command, count, FfiBytes::from_slice(&data));
                }
            }
        }
    }
}

/// Attaches a filter of the extension, see ResponseFilters::attach(). Returns false if it may not have another.
/// Gives the link, and the filter of RequestServer to ask for, or 0 if the link takes the place of one that went away
/// before the body started.
///
/// # Safety
/// `extension` must lend its bytes for the call, and `link` and `new_server_filter` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_response_filters_attach(
    server: u64,
    request_id: u64,
    extension: FfiBytes,
    link: *mut u64,
    new_server_filter: *mut u64,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let extension = unsafe { extension.to_string_lossy() };
        let Some(attached) = FILTERS.with_borrow_mut(|filters| filters.attach(server, request_id, &extension)) else {
            return false;
        };
        // SAFETY: The caller passes writable pointers.
        unsafe {
            *link = attached.link;
            *new_server_filter = attached.new_server_filter.unwrap_or(0);
        }
        true
    })
}

/// RequestServer sent more of the body of the filter, or all of it if `finished`.
///
/// # Safety
/// `data` must lend its bytes for the call, and `sink` must be callable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_response_filters_server_data(
    server: u64,
    filter: u64,
    data: FfiBytes,
    finished: bool,
    sink: &FfiResponseFilterSink,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let data = unsafe { data.as_slice() }.to_vec();
        with_filters(sink, |filters| {
            if finished {
                filters.server_finished(server, filter);
            } else {
                filters.server_data(server, filter, data);
            }
        });
    });
}

/// RequestServer ended the filter without the whole body.
///
/// # Safety
/// `sink` must be callable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_response_filters_server_failed(
    server: u64,
    filter: u64,
    reason: u8,
    sink: &FfiResponseFilterSink,
) {
    abort_on_panic(|| with_filters(sink, |filters| filters.server_failed(server, filter, reason)));
}

/// The RequestServer went away.
///
/// # Safety
/// `sink` must be callable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_response_filters_server_went_away(server: u64, sink: &FfiResponseFilterSink) {
    abort_on_panic(|| with_filters(sink, |filters| filters.server_went_away(server)));
}

/// The extension of the link asks for the command, as Command names them, which is dropped if it is not one.
///
/// # Safety
/// `data` must lend its bytes for the call, and `sink` must be callable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_response_filters_command(
    link: u64,
    command: u8,
    argument: u64,
    data: FfiBytes,
    sink: &FfiResponseFilterSink,
) {
    abort_on_panic(|| {
        let Some(command) = Command::from_u8(command) else {
            return;
        };
        // SAFETY: The caller lends the bytes.
        let data = unsafe { data.as_slice() }.to_vec();
        with_filters(sink, |filters| filters.command(link, command, argument, data));
    });
}

/// The links go away, for `reason`: 0 when their extension, process or document went away; 1 when their process
/// stopped responding and 2 when their extension may no longer filter the responses, which the process then learns as
/// the error.
///
/// # Safety
/// `links` must point to `count` IDs, and `sink` must be callable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_response_filters_drop_links(
    links: *const u64,
    count: usize,
    reason: u8,
    sink: &FfiResponseFilterSink,
) {
    abort_on_panic(|| {
        let error = match reason {
            0 => None,
            1 => Some(NOT_RESPONDING),
            _ => Some(INVALID_REQUEST_ID),
        };
        // SAFETY: The caller lends the IDs.
        let links = unsafe { ak::slice_from_raw_parts(links, count) };
        // NB: All go before the filters that stay are sent what the freed room lets them have, so that none that goes
        //     is sent more.
        with_filters(sink, |filters| {
            for &link in links {
                filters.drop_link(link, error);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVER: u64 = 1;
    /// The most body bytes that RequestServer sends in one message.
    const CHUNK_SIZE: usize = 64 * 1024;

    fn attach(filters: &mut ResponseFilters, request_id: u64, extension: &str) -> Attached {
        filters
            .attach(SERVER, request_id, extension)
            .expect("the filter attaches")
    }

    fn delivered(actions: &[Action], to: u64) -> Vec<u8> {
        actions
            .iter()
            .filter_map(|action| match action {
                Action::Deliver { link, data } if *link == to => Some(data.clone()),
                _ => None,
            })
            .flatten()
            .collect()
    }

    fn written_to_server(actions: &[Action]) -> Vec<u8> {
        actions
            .iter()
            .filter_map(|action| match action {
                Action::ToServer {
                    command: ServerCommand::Write(data),
                    ..
                } => Some(data.clone()),
                _ => None,
            })
            .flatten()
            .collect()
    }

    fn acknowledged(actions: &[Action]) -> usize {
        actions
            .iter()
            .map(|action| match action {
                Action::ToServer {
                    command: ServerCommand::Acknowledge(count),
                    ..
                } => *count as usize,
                _ => 0,
            })
            .sum()
    }

    fn has(actions: &[Action], expected: &Action) -> bool {
        actions.contains(expected)
    }

    fn disconnects(actions: &[Action], filter: u64) -> bool {
        has(
            actions,
            &Action::ToServer {
                server: SERVER,
                filter,
                command: ServerCommand::Disconnect,
            },
        )
    }

    #[test]
    fn a_filter_sees_the_body_and_writes_to_the_server() {
        let mut filters = ResponseFilters::default();
        let attached = attach(&mut filters, 7, "a");
        let filter = attached.new_server_filter.expect("the filter starts a stream");
        filters.server_data(SERVER, filter, b"hello".to_vec());
        let actions = filters.take_actions();
        assert_eq!(delivered(&actions, attached.link), b"hello");
        assert_eq!(acknowledged(&actions), 5);

        filters.command(attached.link, Command::Acknowledge, 5, Vec::new());
        filters.command(attached.link, Command::Write, 0, b"HELLO".to_vec());
        filters.server_finished(SERVER, filter);
        let actions = filters.take_actions();
        assert_eq!(written_to_server(&actions), b"HELLO");
        assert!(has(
            &actions,
            &Action::End {
                link: attached.link,
                error: None
            }
        ));

        filters.command(attached.link, Command::Close, 0, Vec::new());
        let actions = filters.take_actions();
        assert!(has(
            &actions,
            &Action::ToServer {
                server: SERVER,
                filter,
                command: ServerCommand::Close
            }
        ));
        assert!(filters.is_empty());
    }

    #[test]
    fn a_response_has_one_filter() {
        let mut filters = ResponseFilters::default();
        let first = attach(&mut filters, 7, "a");
        assert!(filters.attach(SERVER, 7, "b").is_none());
        assert!(filters.attach(SERVER, 7, "a").is_none());

        // NB: A filter that went away before the body started leaves its place to another one.
        filters.drop_link(first.link, None);
        let second = attach(&mut filters, 7, "b");
        assert_eq!(second.new_server_filter, None);
        filters.server_data(SERVER, first.new_server_filter.expect("a stream"), b"x".to_vec());
        assert_eq!(delivered(&filters.take_actions(), second.link), b"x");
    }

    #[test]
    fn a_filter_of_another_request_starts_its_own_stream() {
        let mut filters = ResponseFilters::default();
        let first = attach(&mut filters, 7, "a");
        let other = attach(&mut filters, 8, "a");
        assert!(first.new_server_filter.is_some());
        assert!(other.new_server_filter.is_some());
        assert_ne!(first.new_server_filter, other.new_server_filter);
    }

    #[test]
    fn a_filter_that_goes_away_without_writing_leaves_the_body_to_the_server() {
        let mut filters = ResponseFilters::default();
        let only = attach(&mut filters, 7, "a");
        let filter = only.new_server_filter.expect("a stream");
        filters.server_data(SERVER, filter, b"abc".to_vec());
        filters.take_actions();
        filters.drop_link(only.link, None);
        let actions = filters.take_actions();
        // NB: RequestServer kept the original body, as nothing was written to it.
        assert!(written_to_server(&actions).is_empty());
        assert!(disconnects(&actions, filter));
        assert!(!actions.iter().any(|action| matches!(action, Action::End { .. })));
        assert!(filters.is_empty());
    }

    #[test]
    fn an_extension_is_sent_no_more_than_its_cap_until_it_takes_some() {
        let mut filters = ResponseFilters::default();
        let first = attach(&mut filters, 7, "a");
        let second = attach(&mut filters, 8, "a");
        let chunk = vec![0u8; CHUNK_SIZE];
        for _ in 0..MAX_IN_FLIGHT_PER_EXTENSION / CHUNK_SIZE {
            filters.server_data(SERVER, first.new_server_filter.expect("a stream"), chunk.clone());
        }
        filters.server_data(SERVER, second.new_server_filter.expect("a stream"), chunk.clone());
        let actions = filters.take_actions();
        assert!(delivered(&actions, second.link).is_empty());

        filters.command(first.link, Command::Acknowledge, CHUNK_SIZE as u64, Vec::new());
        let actions = filters.take_actions();
        assert_eq!(delivered(&actions, second.link).len(), CHUNK_SIZE);
    }

    #[test]
    fn the_other_filters_of_an_extension_are_sent_more_once_one_goes_away() {
        let removals: [fn(&mut ResponseFilters, u64); 4] = [
            |filters, link| filters.command(link, Command::Close, 0, Vec::new()),
            |filters, link| filters.command(link, Command::Disconnect, 0, Vec::new()),
            |filters, link| filters.drop_link(link, None),
            |filters, link| filters.drop_link(link, Some(NOT_RESPONDING)),
        ];
        for remove in removals {
            let mut filters = ResponseFilters::default();
            let full = attach(&mut filters, 7, "a");
            let waiting = attach(&mut filters, 8, "a");
            filters.server_data(
                SERVER,
                full.new_server_filter.expect("a stream"),
                vec![0; MAX_IN_FLIGHT_PER_EXTENSION],
            );
            filters.server_data(SERVER, waiting.new_server_filter.expect("a stream"), b"abc".to_vec());
            assert!(delivered(&filters.take_actions(), waiting.link).is_empty());
            remove(&mut filters, full.link);
            assert_eq!(delivered(&filters.take_actions(), waiting.link), b"abc");
        }

        // NB: So does a stream that RequestServer ends.
        let mut filters = ResponseFilters::default();
        let full = attach(&mut filters, 7, "a");
        let waiting = attach(&mut filters, 8, "a");
        let full_filter = full.new_server_filter.expect("a stream");
        filters.server_data(SERVER, full_filter, vec![0; MAX_IN_FLIGHT_PER_EXTENSION]);
        filters.server_data(SERVER, waiting.new_server_filter.expect("a stream"), b"abc".to_vec());
        filters.take_actions();
        filters.server_failed(SERVER, full_filter, 0);
        assert_eq!(delivered(&filters.take_actions(), waiting.link), b"abc");
    }

    #[test]
    fn an_acknowledgement_of_more_than_was_sent_ends_the_link() {
        let mut filters = ResponseFilters::default();
        let only = attach(&mut filters, 7, "a");
        let filter = only.new_server_filter.expect("a stream");
        filters.server_data(SERVER, filter, b"abc".to_vec());
        filters.take_actions();
        filters.command(only.link, Command::Acknowledge, 4, Vec::new());
        let actions = filters.take_actions();
        assert!(has(
            &actions,
            &Action::End {
                link: only.link,
                error: Some(INVALID_REQUEST_ID)
            }
        ));
        assert!(filters.is_empty());
    }

    #[test]
    fn a_write_over_the_cap_ends_the_link() {
        let mut filters = ResponseFilters::default();
        let only = attach(&mut filters, 7, "a");
        filters.server_data(SERVER, only.new_server_filter.expect("a stream"), b"abc".to_vec());
        filters.take_actions();
        filters.command(only.link, Command::Write, 0, vec![0; MAX_WRITE_SIZE + 1]);
        let actions = filters.take_actions();
        assert!(written_to_server(&actions).is_empty());
        assert!(has(
            &actions,
            &Action::End {
                link: only.link,
                error: Some(INVALID_REQUEST_ID)
            }
        ));
        assert!(filters.is_empty());
    }

    #[test]
    fn a_response_that_fails_once_its_body_started_ends_as_if_it_were_whole() {
        let mut filters = ResponseFilters::default();
        let only = attach(&mut filters, 7, "a");
        let filter = only.new_server_filter.expect("a stream");
        filters.server_data(SERVER, filter, b"abc".to_vec());
        filters.server_failed(SERVER, filter, 0);
        let actions = filters.take_actions();
        assert_eq!(delivered(&actions, only.link), b"abc");
        assert!(has(
            &actions,
            &Action::End {
                link: only.link,
                error: None
            }
        ));
        assert!(filters.is_empty());

        let refused = attach(&mut filters, 8, "a");
        filters.server_failed(SERVER, refused.new_server_filter.expect("a stream"), 0);
        assert!(has(
            &filters.take_actions(),
            &Action::End {
                link: refused.link,
                error: Some(INVALID_REQUEST_ID)
            }
        ));
        assert!(filters.is_empty());
    }

    #[test]
    fn a_redirect_and_a_body_too_large_end_the_link_with_their_errors() {
        for (reason, error) in [
            (SERVER_FAILURE_REDIRECTED, CHANNEL_REDIRECTED),
            (SERVER_FAILURE_BODY_TOO_LARGE, RESPONSE_TOO_LARGE),
        ] {
            let mut filters = ResponseFilters::default();
            let only = attach(&mut filters, 7, "a");
            filters.server_failed(SERVER, only.new_server_filter.expect("a stream"), reason);
            assert!(has(
                &filters.take_actions(),
                &Action::End {
                    link: only.link,
                    error: Some(error)
                }
            ));
            assert!(filters.is_empty());
        }
    }

    #[test]
    fn a_filter_whose_output_overflows_ends_with_an_error_even_after_its_input_ended() {
        let mut filters = ResponseFilters::default();
        let only = attach(&mut filters, 7, "a");
        let filter = only.new_server_filter.expect("a stream");
        filters.server_data(SERVER, filter, b"abc".to_vec());
        filters.server_finished(SERVER, filter);
        filters.command(only.link, Command::Acknowledge, 3, Vec::new());
        filters.command(only.link, Command::Write, 0, b"ABC".to_vec());
        filters.take_actions();
        filters.server_failed(SERVER, filter, SERVER_FAILURE_OUTPUT_TOO_LARGE);
        assert!(has(
            &filters.take_actions(),
            &Action::End {
                link: only.link,
                error: Some(OUTPUT_TOO_LARGE)
            }
        ));
        assert!(filters.is_empty());
    }

    #[test]
    fn a_filter_that_goes_away_before_the_body_starts_disconnects_once_it_does() {
        let mut filters = ResponseFilters::default();
        let only = attach(&mut filters, 7, "a");
        let filter = only.new_server_filter.expect("a stream");
        filters.drop_link(only.link, None);
        assert!(
            !filters
                .take_actions()
                .iter()
                .any(|action| matches!(action, Action::ToServer { .. }))
        );
        filters.server_data(SERVER, filter, b"abc".to_vec());
        assert_eq!(
            filters.take_actions(),
            vec![Action::ToServer {
                server: SERVER,
                filter,
                command: ServerCommand::Disconnect
            }]
        );
        assert!(filters.is_empty());
    }

    #[test]
    fn a_filter_that_never_writes_is_freed_once_its_requester_goes_away() {
        let mut filters = ResponseFilters::default();
        let only = attach(&mut filters, 7, "a");
        let filter = only.new_server_filter.expect("a stream");
        filters.server_data(SERVER, filter, vec![1; 1000]);
        // NB: RequestServer fails the filter of a request that its client stopped.
        filters.server_failed(SERVER, filter, 0);
        filters.take_actions();
        assert!(filters.is_empty());
    }

    #[test]
    fn everything_is_freed_once_the_server_goes_away() {
        let mut filters = ResponseFilters::default();
        attach(&mut filters, 7, "a");
        attach(&mut filters, 8, "a");
        filters.server_went_away(SERVER);
        assert_eq!(
            filters
                .take_actions()
                .iter()
                .filter(|action| matches!(action, Action::End { .. }))
                .count(),
            2
        );
        assert!(filters.is_empty());
    }

    #[test]
    fn an_extension_has_no_more_than_its_filters() {
        let mut filters = ResponseFilters::default();
        for request_id in 0..MAX_FILTERS_PER_EXTENSION as u64 {
            attach(&mut filters, request_id, "a");
        }
        assert!(filters.attach(SERVER, 1000, "a").is_none());
        assert!(filters.attach(SERVER, 1000, "b").is_some());
    }

    #[test]
    fn no_more_than_the_total_of_filters_attach() {
        let mut filters = ResponseFilters::default();
        for index in 0..MAX_FILTERS {
            attach(
                &mut filters,
                index as u64,
                &format!("e{}", index / MAX_FILTERS_PER_EXTENSION),
            );
        }
        assert!(filters.attach(SERVER, MAX_FILTERS as u64, "new").is_none());
    }

    #[test]
    fn a_filter_joins_no_stream_whose_body_started() {
        let mut filters = ResponseFilters::default();
        let first = attach(&mut filters, 7, "a");
        filters.server_data(SERVER, first.new_server_filter.expect("a stream"), b"x".to_vec());
        let late = attach(&mut filters, 7, "b");
        assert!(late.new_server_filter.is_some());
    }

    /// RequestServer as response_body_filter.rs of it behaves: it sends chunks within its window, keeps what it sent
    /// until it is acknowledged, and on a disconnect gives the client that, then the rest, after what it was written.
    struct FakeServer {
        body: Vec<u8>,
        sent: usize,
        acknowledged: usize,
        written: bool,
        client: Vec<u8>,
        disconnected: bool,
    }

    const SERVER_WINDOW: usize = 1024 * 1024;

    impl FakeServer {
        fn send(&mut self) -> Option<Vec<u8>> {
            let length = CHUNK_SIZE.min(self.body.len() - self.sent);
            if self.disconnected || length == 0 || self.sent - self.acknowledged + length > SERVER_WINDOW {
                return None;
            }
            self.sent += length;
            Some(self.body[self.sent - length..self.sent].to_vec())
        }

        /// Gives what the link was sent.
        fn apply(&mut self, actions: Vec<Action>) -> Vec<Vec<u8>> {
            let mut delivered = Vec::new();
            for action in actions {
                match action {
                    Action::ToServer { command, .. } => {
                        assert!(!self.disconnected);
                        match command {
                            ServerCommand::Write(data) => {
                                self.written = true;
                                self.client.extend(data);
                            }
                            ServerCommand::Acknowledge(count) => {
                                self.acknowledged += count as usize;
                                assert!(self.acknowledged <= self.sent);
                            }
                            ServerCommand::Close => panic!("the filter disconnects"),
                            ServerCommand::Disconnect => {
                                self.disconnected = true;
                                let from = if self.written { self.acknowledged } else { 0 };
                                self.client.extend_from_slice(&self.body[from..]);
                            }
                        }
                    }
                    Action::Deliver { data, .. } => delivered.push(data),
                    _ => {}
                }
            }
            delivered
        }
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Removal {
        /// The filter disconnects in its last ondata.
        Disconnect,
        /// The process of the filter stops responding in its last ondata.
        NotResponding,
    }

    /// The renderer gives `taken` chunks to ondata, which writes them all and then goes away as `removal` says.
    /// `in_transit` chunks that RequestServer sent have not reached the Hub yet, and the extension may be sent only
    /// `deliverable` chunks, so that the rest waits in the Hub.
    fn go_away_after_writing(taken: usize, in_transit: usize, deliverable: usize, removal: Removal) {
        let mut filters = ResponseFilters::default();
        // NB: Another filter of the extension takes the rest of what it may be sent.
        let other = attach(&mut filters, 6, "a");
        filters.server_data(
            SERVER,
            other.new_server_filter.expect("a stream"),
            vec![0; MAX_IN_FLIGHT_PER_EXTENSION - deliverable * CHUNK_SIZE],
        );
        filters.take_actions();

        let only = attach(&mut filters, 7, "a");
        let filter = only.new_server_filter.expect("a stream");
        let mut server = FakeServer {
            body: (0..40 * CHUNK_SIZE + 9).map(|index| (index % 253) as u8).collect(),
            sent: 0,
            acknowledged: 0,
            written: false,
            client: Vec::new(),
            disconnected: false,
        };
        let mut transit = VecDeque::new();
        let mut renderer = VecDeque::new();
        loop {
            while let Some(chunk) = server.send() {
                transit.push_back(chunk);
            }
            if transit.len() <= in_transit {
                break;
            }
            let chunk = transit.pop_front().expect("a chunk in transit");
            filters.server_data(SERVER, filter, chunk);
            renderer.extend(server.apply(filters.take_actions()));
        }
        assert!(renderer.len() > taken, "chunks wait in the renderer");

        // NB: The renderer acknowledges each chunk as it gives it to ondata.
        let mut taken_bytes = Vec::new();
        for _ in 0..taken {
            let chunk = renderer.pop_front().expect("a chunk to take");
            filters.command(only.link, Command::Acknowledge, chunk.len() as u64, Vec::new());
            renderer.extend(server.apply(filters.take_actions()));
            taken_bytes.extend_from_slice(&chunk);
        }
        filters.command(only.link, Command::Write, 0, taken_bytes);
        let actions = match removal {
            Removal::Disconnect => {
                filters.command(only.link, Command::Disconnect, 0, Vec::new());
                filters.take_actions()
            }
            Removal::NotResponding => {
                filters.drop_link(only.link, Some(NOT_RESPONDING));
                let actions = filters.take_actions();
                assert!(has(
                    &actions,
                    &Action::End {
                        link: only.link,
                        error: Some(NOT_RESPONDING)
                    }
                ));
                actions
            }
        };
        server.apply(actions);
        assert!(server.disconnected);

        // NB: What was still on its way reaches a stream that is gone.
        for chunk in transit {
            filters.server_data(SERVER, filter, chunk);
        }
        assert!(server.apply(filters.take_actions()).is_empty());
        assert_eq!(server.client.len(), server.body.len());
        assert!(server.client == server.body);
        filters.drop_link(other.link, None);
        filters.take_actions();
        assert!(filters.is_empty());
    }

    #[test]
    fn a_filter_that_writes_and_goes_away_loses_no_byte_that_ondata_was_not_given() {
        for taken in [1, 2, 3] {
            for in_transit in [0, 1, 5] {
                for deliverable in [taken + 1, 16, 128] {
                    for removal in [Removal::Disconnect, Removal::NotResponding] {
                        go_away_after_writing(taken, in_transit, deliverable, removal);
                    }
                }
            }
        }
    }

    #[test]
    fn a_filter_that_never_wrote_leaves_all_to_the_server_however_it_goes_away() {
        for removal in [Removal::Disconnect, Removal::NotResponding] {
            let mut filters = ResponseFilters::default();
            let only = attach(&mut filters, 7, "a");
            let filter = only.new_server_filter.expect("a stream");
            filters.server_data(SERVER, filter, b"abc".to_vec());
            filters.server_data(SERVER, filter, b"def".to_vec());
            filters.take_actions();
            filters.command(only.link, Command::Acknowledge, 3, Vec::new());
            match removal {
                Removal::Disconnect => filters.command(only.link, Command::Disconnect, 0, Vec::new()),
                Removal::NotResponding => filters.drop_link(only.link, Some(NOT_RESPONDING)),
            }
            let actions = filters.take_actions();
            assert!(written_to_server(&actions).is_empty());
            assert!(disconnects(&actions, filter));
        }
    }
}
