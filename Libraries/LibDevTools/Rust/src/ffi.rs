/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI of the server. All of it is for the one thread that made the server, which needs an event loop.
//!
//! The server may be called from inside of the callbacks of a `DevToolsHost`, and those of a `DevToolsSink` as well.
//! Only `devtools_server_destroy()` may not.

use std::ffi::c_void;
use std::rc::Rc;

use ak::Span;
use libcore_rust::core_event_loop::CoreEventLoop;

use crate::host::{Host, HostCall, HostRequest, HostTopic, SubscriptionId, TargetProcess, ViewId, WaitId};
use crate::packet::{self, Limits};
use crate::rust_panic::abort_on_panic;
use crate::scope::Scope;
use crate::server::Server;
use crate::session::{CloseReason, PacketSink, SessionId};
use crate::storage_helpers;

/// Takes text that lives for the call.
pub type OnText = unsafe extern "C" fn(context: *mut c_void, text: Span<'_, u8>);

/// The browser, as `host::Host` documents it. All text is UTF-8, and lives for the call.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DevToolsHost {
    pub context: *mut c_void,
    /// Returns false if there is no such tab, or nothing runs it.
    pub target_process: unsafe extern "C" fn(
        context: *mut c_void,
        view: ViewId,
        process_id: &mut i64,
        is_privileged: &mut bool,
    ) -> bool,
    /// Gives `on_result` the JSON of the result, and returns true. Or gives it an error message, and returns false. It
    /// need not be called if there is nothing to say.
    pub call: unsafe extern "C" fn(
        context: *mut c_void,
        call: HostCall,
        view: ViewId,
        arguments: Span<'_, u8>,
        result: *mut c_void,
        on_result: OnText,
    ) -> bool,
    /// Every request has to be answered with `devtools_server_complete()`, or else the client waits forever.
    pub request: unsafe extern "C" fn(
        context: *mut c_void,
        request: HostRequest,
        view: ViewId,
        wait: WaitId,
        arguments: Span<'_, u8>,
    ),
    pub subscribe: unsafe extern "C" fn(
        context: *mut c_void,
        topic: HostTopic,
        view: ViewId,
        subscription: SubscriptionId,
        arguments: Span<'_, u8>,
    ),
    pub unsubscribe:
        unsafe extern "C" fn(context: *mut c_void, topic: HostTopic, view: ViewId, subscription: SubscriptionId),
}

struct CppHost(DevToolsHost);

impl Host for CppHost {
    fn target_process(&self, view: ViewId) -> Option<TargetProcess> {
        let mut process_id = 0;
        let mut is_privileged = false;
        // SAFETY: The functions take the context that they came with.
        let exists = unsafe { (self.0.target_process)(self.0.context, view, &mut process_id, &mut is_privileged) };
        exists.then_some(TargetProcess {
            process_id,
            is_privileged,
        })
    }

    fn call(&self, call: HostCall, view: ViewId, arguments: &str) -> Result<String, String> {
        unsafe extern "C" fn on_result(result: *mut c_void, text: Span<'_, u8>) {
            // SAFETY: This is the String below, which outlives the call.
            let result = unsafe { &mut *result.cast::<String>() };
            *result = String::from_utf8_lossy(text.as_slice()).into_owned();
        }
        let mut result = String::new();
        // SAFETY: As above.
        let succeeded = unsafe {
            (self.0.call)(
                self.0.context,
                call,
                view,
                Span::new(arguments.as_bytes()),
                (&raw mut result).cast(),
                on_result,
            )
        };
        if succeeded { Ok(result) } else { Err(result) }
    }

    fn request(&self, request: HostRequest, view: ViewId, wait: WaitId, arguments: &str) {
        // SAFETY: As above.
        unsafe { (self.0.request)(self.0.context, request, view, wait, Span::new(arguments.as_bytes())) };
    }

    fn subscribe(&self, topic: HostTopic, view: ViewId, subscription: SubscriptionId, arguments: &str) {
        let arguments = Span::new(arguments.as_bytes());
        // SAFETY: As above.
        unsafe { (self.0.subscribe)(self.0.context, topic, view, subscription, arguments) };
    }

    fn unsubscribe(&self, topic: HostTopic, view: ViewId, subscription: SubscriptionId) {
        // SAFETY: As above.
        unsafe { (self.0.unsubscribe)(self.0.context, topic, view, subscription) };
    }
}

/// How the packets of a client are told apart.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framing {
    /// Each message is one packet.
    Messages,
    /// The packets are on a stream of bytes, with the length of each in front of it.
    Stream,
}

/// Where the packets to a client go.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DevToolsSink {
    pub context: *mut c_void,
    /// Takes one packet, which has its length in front if the framing is that of a stream.
    pub send: OnText,
    /// The session ended. This is the last call, and comes exactly once, whoever ended the session. The context may go
    /// away with it.
    pub close: unsafe extern "C" fn(context: *mut c_void, reason: CloseReason),
}

struct CppSink {
    sink: DevToolsSink,
    framing: Framing,
}

impl PacketSink for CppSink {
    fn send(&self, packet: &str) {
        let send = |packet: &str| {
            // SAFETY: The function takes the context that it came with.
            unsafe { (self.sink.send)(self.sink.context, Span::new(packet.as_bytes())) };
        };
        match self.framing {
            Framing::Messages => send(packet),
            Framing::Stream => send(&packet::frame(packet)),
        }
    }

    fn close(&self, reason: CloseReason) {
        // SAFETY: As above.
        unsafe { (self.sink.close)(self.sink.context, reason) };
    }
}

/// The server lives until `devtools_server_destroy()`, and calls the host until then.
#[unsafe(no_mangle)]
pub extern "C" fn devtools_server_create(host: &DevToolsHost) -> *mut Server {
    abort_on_panic(|| {
        let server = Server::new(Rc::new(CppHost(*host)), CoreEventLoop::current(), Limits::default());
        Box::into_raw(Box::new(server))
    })
}

/// Ends all sessions, and frees the server.
///
/// # Safety
/// `server` came from `devtools_server_create()`, and is not used any more, not even by a caller of this.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn devtools_server_destroy(server: *mut Server) {
    // SAFETY: The caller says so.
    abort_on_panic(|| drop(unsafe { Box::from_raw(server) }));
}

/// Opens a session and returns its ID, which is never 0. If `is_for_one_tab`, the client reaches nothing but the tab
/// of the view. The sink gets the first packet before this returns.
#[unsafe(no_mangle)]
pub extern "C" fn devtools_server_open_session(
    server: &Server,
    is_for_one_tab: bool,
    view: ViewId,
    framing: Framing,
    sink: &DevToolsSink,
) -> SessionId {
    abort_on_panic(|| {
        let scope = if is_for_one_tab {
            Scope::OneTab(view)
        } else {
            Scope::AllTabs
        };
        server.open_session(scope, Box::new(CppSink { sink: *sink, framing }))
    })
}

/// Takes what the client sent: one packet, or the next bytes of a stream.
#[unsafe(no_mangle)]
pub extern "C" fn devtools_server_receive(server: &Server, session: SessionId, framing: Framing, bytes: Span<'_, u8>) {
    abort_on_panic(|| match framing {
        Framing::Stream => server.receive_bytes(session, bytes.as_slice()),
        Framing::Messages => match std::str::from_utf8(bytes.as_slice()) {
            Ok(packet) => server.receive(session, packet),
            Err(_) => server.close_session(session, CloseReason::InvalidPacket),
        },
    });
}

/// The client has received that many packets since its session was opened. A session that is never told ends once it
/// was sent 128 MiB.
#[unsafe(no_mangle)]
pub extern "C" fn devtools_server_packets_received(server: &Server, session: SessionId, total_count: u64) {
    abort_on_panic(|| server.packets_received(session, total_count));
}

/// Ends the session, which tells its sink. Does nothing if it has ended already.
#[unsafe(no_mangle)]
pub extern "C" fn devtools_server_close_session(server: &Server, session: SessionId, reason: CloseReason) {
    abort_on_panic(|| server.close_session(session, reason));
}

/// Ends the session that inspects the tab, if one does, so that another one can.
#[unsafe(no_mangle)]
pub extern "C" fn devtools_server_take_over(server: &Server, view: ViewId) {
    abort_on_panic(|| server.take_over(view));
}

/// The session that inspects the tab, or 0.
#[unsafe(no_mangle)]
pub extern "C" fn devtools_server_claiming_session(server: &Server, view: ViewId) -> SessionId {
    abort_on_panic(|| server.claiming_session(view).unwrap_or(0))
}

/// The tab is gone.
#[unsafe(no_mangle)]
pub extern "C" fn devtools_server_view_closed(server: &Server, view: ViewId) {
    abort_on_panic(|| server.view_closed(view));
}

/// Tabs were opened, closed, or changed their URL or title.
#[unsafe(no_mangle)]
pub extern "C" fn devtools_server_refresh_tab_list(server: &Server) {
    abort_on_panic(|| server.refresh_tab_list());
}

/// Answers a request with its JSON, or with an error message if it did not succeed.
#[unsafe(no_mangle)]
pub extern "C" fn devtools_server_complete(server: &Server, wait: WaitId, succeeded: bool, answer: Span<'_, u8>) {
    abort_on_panic(|| {
        let answer = String::from_utf8_lossy(answer.as_slice()).into_owned();
        server.complete(wait, if succeeded { Ok(answer) } else { Err(answer) });
    });
}

/// Tells a subscription of an event. The bytes are those that the topic has beside the JSON.
#[unsafe(no_mangle)]
pub extern "C" fn devtools_server_event(
    server: &Server,
    subscription: SubscriptionId,
    event: Span<'_, u8>,
    bytes: Span<'_, u8>,
) {
    abort_on_panic(|| {
        let event = String::from_utf8_lossy(event.as_slice()).into_owned();
        server.event(subscription, event, bytes.as_slice().to_vec());
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn devtools_server_has_actor(server: &Server, session: SessionId, name: Span<'_, u8>) -> bool {
    abort_on_panic(|| std::str::from_utf8(name.as_slice()).is_ok_and(|name| server.has_actor(session, name)))
}

/// How many actors of the session have the text in their name.
#[unsafe(no_mangle)]
pub extern "C" fn devtools_server_count_actors(server: &Server, session: SessionId, text: Span<'_, u8>) -> usize {
    abort_on_panic(|| {
        let text = String::from_utf8_lossy(text.as_slice());
        let names = server.actor_names(session);
        names.iter().filter(|name| name.contains(&*text)).count()
    })
}

/// Gives the text to the callback, if there is one. Returns whether there is.
fn give_text(text: Option<String>, context: *mut c_void, on_text: OnText) -> bool {
    let Some(text) = text else {
        return false;
    };
    // SAFETY: The callback takes the context that it came with.
    unsafe { on_text(context, Span::new(text.as_bytes())) };
    true
}

/// Gives the storage host of a page with the URL. Returns false if it has none.
#[unsafe(no_mangle)]
pub extern "C" fn devtools_storage_host_for_url(url: Span<'_, u8>, context: *mut c_void, on_host: OnText) -> bool {
    abort_on_panic(|| {
        let url = String::from_utf8_lossy(url.as_slice());
        give_text(storage_helpers::storage_host_for_url(&url), context, on_host)
    })
}

/// Gives the storage key of pages of the storage host. Returns false if they cannot store anything.
#[unsafe(no_mangle)]
pub extern "C" fn devtools_storage_key_for_host(
    storage_host: Span<'_, u8>,
    context: *mut c_void,
    on_key: OnText,
) -> bool {
    abort_on_panic(|| {
        let storage_host = String::from_utf8_lossy(storage_host.as_slice());
        give_text(storage_helpers::storage_key_for_host(&storage_host), context, on_key)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    type Log = RefCell<Vec<String>>;

    /// # Safety
    /// The context is a `Log` that lives for the call.
    unsafe fn log(context: *mut c_void, line: String) {
        // SAFETY: The caller says so.
        unsafe { &*context.cast::<Log>() }.borrow_mut().push(line);
    }

    fn text(span: Span<'_, u8>) -> &str {
        std::str::from_utf8(span.as_slice()).unwrap()
    }

    unsafe extern "C" fn target_process(
        _context: *mut c_void,
        view: ViewId,
        process_id: &mut i64,
        is_privileged: &mut bool,
    ) -> bool {
        *process_id = 5;
        *is_privileged = true;
        view == 1
    }

    unsafe extern "C" fn call(
        context: *mut c_void,
        call: HostCall,
        view: ViewId,
        arguments: Span<'_, u8>,
        result: *mut c_void,
        on_result: OnText,
    ) -> bool {
        // SAFETY: The context and the result are those that the host was given.
        unsafe {
            log(context, format!("{call:?} {view} {}", text(arguments)));
            match call {
                HostCall::TabList => on_result(result, Span::new(b"[]")),
                HostCall::SetCookie => on_result(result, Span::new(b"No")),
                _ => {}
            }
        }
        call != HostCall::SetCookie
    }

    unsafe extern "C" fn request(
        context: *mut c_void,
        request: HostRequest,
        view: ViewId,
        wait: WaitId,
        arguments: Span<'_, u8>,
    ) {
        // SAFETY: As above.
        unsafe { log(context, format!("{request:?} {view} {wait} {}", text(arguments))) };
    }

    unsafe extern "C" fn subscribe(
        context: *mut c_void,
        topic: HostTopic,
        view: ViewId,
        subscription: SubscriptionId,
        arguments: Span<'_, u8>,
    ) {
        // SAFETY: As above.
        unsafe { log(context, format!("{topic:?} {view} {subscription} {}", text(arguments))) };
    }

    unsafe extern "C" fn unsubscribe(
        context: *mut c_void,
        topic: HostTopic,
        view: ViewId,
        subscription: SubscriptionId,
    ) {
        // SAFETY: As above.
        unsafe { log(context, format!("not {topic:?} {view} {subscription}")) };
    }

    unsafe extern "C" fn send(context: *mut c_void, packet: Span<'_, u8>) {
        // SAFETY: As above.
        unsafe { log(context, text(packet).to_owned()) };
    }

    unsafe extern "C" fn close(context: *mut c_void, reason: CloseReason) {
        // SAFETY: As above.
        unsafe { log(context, format!("{reason:?}")) };
    }

    #[test]
    fn the_host_is_called_as_it_says() {
        let log = Log::default();
        let host = CppHost(DevToolsHost {
            context: (&raw const log).cast_mut().cast(),
            target_process,
            call,
            request,
            subscribe,
            unsubscribe,
        });
        let target = TargetProcess {
            process_id: 5,
            is_privileged: true,
        };
        assert_eq!(host.target_process(1), Some(target));
        assert_eq!(host.target_process(2), None);
        assert_eq!(host.call(HostCall::TabList, 0, "{}"), Ok("[]".to_owned()));
        assert_eq!(host.call(HostCall::SetCookie, 1, "{}"), Err("No".to_owned()));
        assert_eq!(host.call(HostCall::ReloadTab, 1, "{}"), Ok(String::new()));
        host.request(HostRequest::InspectAccessibilityTree, 1, 7, "{}");
        host.subscribe(HostTopic::Sources, 1, 8, "{}");
        host.unsubscribe(HostTopic::Sources, 1, 8);
        assert_eq!(
            log.take(),
            [
                "TabList 0 {}",
                "SetCookie 1 {}",
                "ReloadTab 1 {}",
                "InspectAccessibilityTree 1 7 {}",
                "Sources 1 8 {}",
                "not Sources 1 8",
            ]
        );
    }

    #[test]
    fn a_stream_has_the_length_in_front() {
        let log = Log::default();
        let sink = DevToolsSink {
            context: (&raw const log).cast_mut().cast(),
            send,
            close,
        };
        for framing in [Framing::Messages, Framing::Stream] {
            let sink = CppSink { sink, framing };
            sink.send("{}");
            sink.close(CloseReason::TakenOver);
        }
        assert_eq!(log.take(), ["{}", "TakenOver", "2:{}", "TakenOver"]);
    }
}
