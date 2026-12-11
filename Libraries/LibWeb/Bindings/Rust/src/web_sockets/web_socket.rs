/*
 * Copyright (c) 2021-2022, Dex♪ <dexes.ttp@gmail.com>
 * Copyright (c) 2023, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! WebSocket, https://websockets.spec.whatwg.org/#the-websocket-interface
//!
//! A WebSocket holds its URL, its ready state, its binary type and its buffered amount. The connection to the
//! RequestServer, and establishing it, which goes through the fetch and content security policy code, stay in C++, in
//! WebSockets/WebSocket.cpp, in a cell that the WebSocket keeps and that tells it what the protocol reports.

use core::cell::{Cell, OnceCell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;

use ak::Utf16String;
use libjs_rust::api::{
    ArrayBuffer, ArrayBufferShared, EmbedderCell, Gc, GcWeak, MarkedVec, Object, PrimitiveString, Realm, Trace, Value,
    Visitor, Vm,
};
use liburl_rust::url::ExcludeFragment;
use liburl_rust::{BasicParseOptions, RustUrl, Url, basic_parse};

use crate::bindings::conversions::{DOMStringOrDOMStringSequence, UsvString};
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, relevant_settings_object};
use crate::bindings::event_target::{CppEvent, CppEventTarget, EventListenerListChanged, GetTheParent};
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, Wrapped, allocate, cell_into_abi, wrap};
use crate::bindings::promise::{TaskSource, queue_a_task};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::with_call_context;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::event::EventInit;
use crate::domurl::url_input;
use crate::file_api::blob::{Blob, BlobPart};
use crate::html::close_event::{CloseEvent, CloseEventInit};
use crate::html::message_event::{MessageEvent, MessageEventInit};

unsafe extern "C" {
    /// A new connection cell of the WebSocket, which C++ keeps in the WebSocket's stead.
    fn web_web_socket_create_connection(web_socket: *mut c_void) -> *mut c_void;
    /// Step 12 of the constructor: establishes the WebSocket connection in parallel. The protocols are the UTF-8 bytes
    /// of the protocol names, each followed by a space.
    fn web_web_socket_establish_connection(
        connection: *mut c_void,
        settings: *mut c_void,
        url: *const RustUrl,
        protocols: ak::Span<'_, u8>,
    );
    /// Whether C++ asked the RequestServer for the connection.
    fn web_web_socket_has_connection(connection: *mut c_void) -> bool;
    /// The subprotocol in use, as a string whose reference passes to the caller.
    fn web_web_socket_subprotocol_in_use(connection: *mut c_void) -> usize;
    /// Starts the closing handshake with the code and the UTF-8 bytes of the reason.
    fn web_web_socket_close(connection: *mut c_void, code: u16, reason: ak::Span<'_, u8>);
    fn web_web_socket_send(connection: *mut c_void, bytes: ak::Span<'_, u8>, is_text: bool);
}

/// The enumeration BinaryType of WebSockets/WebSocket.idl.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BinaryType {
    Blob,
    Arraybuffer,
}

/// https://websockets.spec.whatwg.org/#dom-websocket-readystate
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
enum ReadyState {
    Connecting = 0,
    Open = 1,
    Closing = 2,
    Closed = 3,
}

/// Whether C++ may connect a WebSocket to the RequestServer, as web_web_socket_may_connect() answers.
#[repr(u8)]
pub(crate) enum MayConnect {
    Yes,
    ClosedBeforeConnecting,
    Disappeared,
}

// https://websockets.spec.whatwg.org/#websocket
#[derive(Trace)]
pub(crate) struct WebSocket {
    event_target: CppEventTarget,
    realm: Gc<Realm>,

    /// The C++ cell that holds the connection, which the WebSocket keeps alive, and which keeps it alive in turn.
    connection: OnceCell<CppCell>,

    // https://websockets.spec.whatwg.org/#websocket-url
    #[gc(untraced)]
    url: OnceCell<Url>,

    #[gc(untraced)]
    ready_state: Cell<ReadyState>,
    #[gc(untraced)]
    binary_type: Cell<BinaryType>,
    #[gc(untraced)]
    buffered_amount: Cell<u64>,

    // https://websockets.spec.whatwg.org/#make-disappear
    #[gc(untraced)]
    has_disappeared: Cell<bool>,
}

impl Wrappable for WebSocket {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for WebSocket {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

impl EventListenerListChanged for WebSocket {
    fn event_listener_list_changed(this: Ref<Self>) {
        this.update_pending_activity();
    }
}

/// The WebSockets of the thread's agent: references that do not keep them alive, which a collected WebSocket leaves
/// empty. The empty ones are pruned once the list has grown to twice what was live after the last pruning.
struct WebSockets {
    web_sockets: Vec<GcWeak<EmbedderCell<Wrapped<WebSocket>>>>,
    live_after_pruning: usize,
}

impl WebSockets {
    const WEB_SOCKETS_BEFORE_FIRST_PRUNING: usize = 128;

    fn add(&mut self, vm: &Vm, web_socket: Ref<WebSocket>) {
        if self.web_sockets.len() >= (2 * self.live_after_pruning).max(Self::WEB_SOCKETS_BEFORE_FIRST_PRUNING) {
            self.web_sockets.retain(|web_socket| web_socket.get().is_some());
            self.live_after_pruning = self.web_sockets.len();
        }
        self.web_sockets.push(GcWeak::new(vm.heap(), web_socket));
    }
}

thread_local! {
    static WEB_SOCKETS: RefCell<WebSockets> = const {
        RefCell::new(WebSockets {
            web_sockets: Vec::new(),
            live_after_pruning: 0,
        })
    };
}

/// Forgets the WebSockets of the thread's agent, whose references into its heap have to go before the heap does.
pub(crate) fn forget_web_sockets_of_agent() {
    WEB_SOCKETS.with_borrow_mut(|web_sockets| {
        web_sockets.web_sockets.clear();
        web_sockets.live_after_pruning = 0;
    });
}

fn syntax_error(message: &str) -> Exception {
    Exception::Dom("SyntaxError", Utf16String::from_utf8(message))
}

impl WebSocket {
    // https://websockets.spec.whatwg.org/#dom-websocket-websocket
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        url: UsvString,
        protocols: Option<DOMStringOrDOMStringSequence>,
    ) -> WebIdlResult<Ref<Self>> {
        let vm = cx.vm();
        let realm = cx.realm();

        let web_socket = allocate(vm, |_| Self {
            event_target: CppEventTarget::new(),
            realm,
            connection: OnceCell::new(),
            url: OnceCell::new(),
            ready_state: Cell::new(ReadyState::Connecting),
            binary_type: Cell::new(BinaryType::Blob),
            buffered_amount: Cell::new(0),
            has_disappeared: Cell::new(false),
        });
        web_socket.event_target.set_owner(web_socket);
        web_socket.event_target.set_event_listener_list_changed_steps::<Self>();
        // SAFETY: The WebSocket is live, and C++ returns a live cell.
        let connection = unsafe { CppCell::from_raw(web_web_socket_create_connection(cell_into_abi(web_socket))) };
        let connection = web_socket.connection.get_or_init(|| connection);
        WEB_SOCKETS.with_borrow_mut(|web_sockets| web_sockets.add(vm, web_socket));

        let settings = relevant_settings_object(realm.global_object());

        // 1. Let baseURL be this's relevant settings object's API base URL.
        let base_url = settings.api_base_url();

        // 2. Let urlRecord be the result of applying the URL parser to url with baseURL.
        let url_record = basic_parse(
            url_input(url.as_utf16_string().as_units()),
            BasicParseOptions::new().base_url(&base_url),
        );

        // 3. If urlRecord is failure, then throw a "SyntaxError" DOMException.
        let Some(mut url_record) = url_record else {
            return Err(syntax_error("Invalid URL"));
        };

        // 4. If urlRecord’s scheme is "http", then set urlRecord’s scheme to "ws".
        if url_record.scheme() == "http" {
            url_record.set_scheme("ws");
        }
        // 5. Otherwise, if urlRecord’s scheme is "https", set urlRecord’s scheme to "wss".
        else if url_record.scheme() == "https" {
            url_record.set_scheme("wss");
        }

        // 6. If urlRecord’s scheme is not "ws" or "wss", then throw a "SyntaxError" DOMException.
        if !matches!(url_record.scheme(), "ws" | "wss") {
            return Err(syntax_error("Invalid protocol"));
        }

        // 7. If urlRecord’s fragment is non-null, then throw a "SyntaxError" DOMException.
        if url_record.fragment().is_some() {
            return Err(syntax_error("Presence of URL fragment is invalid"));
        }

        // 8. If protocols is a string, set protocols to a sequence consisting of just that string.
        let protocols = match protocols {
            Some(DOMStringOrDOMStringSequence::DOMString(protocol)) => vec![protocol],
            Some(DOMStringOrDOMStringSequence::Sequence(protocols)) => protocols,
            None => Vec::new(),
        };

        // 9. If any of the values in protocols occur more than once or otherwise fail to match the requirements for
        //    elements that comprise the value of `Sec-WebSocket-Protocol` fields as defined by The WebSocket protocol,
        //    then throw a "SyntaxError" DOMException. [WSP]
        let mut sorted_protocols: Vec<Vec<u16>> = protocols
            .iter()
            .map(|protocol| protocol.to_utf16().as_ref().to_vec())
            .collect();
        sorted_protocols.sort();
        for (i, protocol) in sorted_protocols.iter().enumerate() {
            // https://datatracker.ietf.org/doc/html/rfc6455
            // The elements that comprise this value MUST be non-empty strings with characters in the range U+0021 to
            // U+007E not including separator characters as defined in [RFC2616] and MUST all be unique strings.
            if protocol.is_empty() {
                return Err(syntax_error("Found empty protocol name"));
            }
            if sorted_protocols.get(i + 1) == Some(protocol) {
                return Err(syntax_error("Found a duplicate protocol name in the specified list"));
            }
            if protocol.iter().any(|&code_unit| !(0x21..=0x7E).contains(&code_unit)) {
                return Err(syntax_error("Found invalid character in subprotocol name"));
            }
        }

        // 10. Set this's url to urlRecord.
        let url_record = web_socket.url.get_or_init(|| url_record);

        // 11. Let client be this’s relevant settings object.
        // 12. Run this step in parallel:
        //     1. Establish a WebSocket connection given urlRecord, protocols, and client. [FETCH]
        // NB: The protocols are ASCII, which step 9 checked, and contain no space.
        let mut protocol_bytes = Vec::new();
        for protocol in &protocols {
            protocol_bytes.extend(protocol.to_utf16().as_ref().iter().map(|&code_unit| code_unit as u8));
            protocol_bytes.push(b' ');
        }
        let rust_url = RustUrl::from_url(url_record);
        // SAFETY: The connection and the settings object are live, and the URL and the protocols are lent for the call.
        unsafe {
            web_web_socket_establish_connection(
                connection.as_ptr(),
                settings.as_ptr(),
                &raw const rust_url,
                ak::Span::new(&protocol_bytes),
            );
        }

        Ok(web_socket)
    }

    fn connection(&self) -> *mut c_void {
        self.connection
            .get()
            .expect("The constructor creates the connection")
            .as_ptr()
    }

    fn has_connection(&self) -> bool {
        // SAFETY: The connection is live.
        unsafe { web_web_socket_has_connection(self.connection()) }
    }

    // https://websockets.spec.whatwg.org/#dom-websocket-url
    pub(crate) fn url(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        let url = self.url.get().expect("The constructor sets the URL");
        Ok(UsvString::from_utf8(url.serialize(ExcludeFragment::No)))
    }

    // https://websockets.spec.whatwg.org/#dom-websocket-readystate
    pub(crate) fn ready_state(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        Ok(self.ready_state.get() as u16)
    }

    fn set_ready_state(&self, ready_state: ReadyState) {
        self.ready_state.set(ready_state);
        self.update_pending_activity();
    }

    fn should_be_kept_alive(&self) -> bool {
        if self.has_disappeared.get() {
            return false;
        }

        let has = |event_type| self.event_target.has_event_listener(event_type);
        match self.ready_state.get() {
            ReadyState::Connecting => has("open") || has("message") || has("error") || has("close"),
            ReadyState::Open => has("message") || has("error") || has("close"),
            ReadyState::Closing => has("error") || has("close"),
            ReadyState::Closed => false,
        }
    }

    fn update_pending_activity(&self) {
        self.event_target
            .set_has_pending_activity(self.realm, self.should_be_kept_alive());
    }

    // https://websockets.spec.whatwg.org/#dom-websocket-bufferedamount
    pub(crate) fn buffered_amount(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        // The bufferedAmount getter steps are to return the number of bytes of application data (UTF-8 text and binary
        // data) that have been queued using send() but that, as of the last time the event loop reached step 1, had
        // not yet been transmitted to the network. (This thus includes any text sent during the execution of the
        // current task, regardless of whether the user agent is able to transmit text in the background in parallel
        // with script execution.) This does not include framing overhead incurred by the protocol, or buffering done
        // by the operating system or network hardware.
        Ok(self.buffered_amount.get())
    }

    // https://websockets.spec.whatwg.org/#dom-websocket-extensions
    pub(crate) fn extensions(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // https://websockets.spec.whatwg.org/#feedback-from-the-protocol
        // FIXME: Change the extensions attribute's value to the extensions in use, if it is not the null value.
        Ok(Utf16String::default())
    }

    // https://websockets.spec.whatwg.org/#dom-websocket-protocol
    pub(crate) fn protocol(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        if !self.has_connection() {
            return Ok(Utf16String::default());
        }
        // SAFETY: The connection is live, and C++ passes the reference to the string to the caller.
        Ok(unsafe { Utf16String::from_raw_owned(web_web_socket_subprotocol_in_use(self.connection())) })
    }

    // https://websockets.spec.whatwg.org/#dom-websocket-binarytype
    pub(crate) fn binary_type(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<BinaryType> {
        Ok(self.binary_type.get())
    }

    pub(crate) fn set_binary_type(&self, _: &BrandedCallContext<'_>, binary_type: BinaryType) -> WebIdlResult<()> {
        self.binary_type.set(binary_type);
        Ok(())
    }

    // https://websockets.spec.whatwg.org/#dom-websocket-close
    pub(crate) fn close(
        &self,
        _: &BrandedCallContext<'_>,
        code: Option<u16>,
        reason: Option<UsvString>,
    ) -> WebIdlResult<()> {
        // 1. If code is present, but is neither an integer equal to 1000 nor an integer in the range 3000 to 4999,
        //    inclusive, throw an "InvalidAccessError" DOMException.
        if let Some(code) = code
            && code != 1000
            && !(3000..=4999).contains(&code)
        {
            return Err(Exception::Dom(
                "InvalidAccessError",
                Utf16String::from_utf8("The close error code is invalid"),
            ));
        }

        // 2. If reason is present, then run these substeps:
        let mut encoded_reason = String::new();
        if let Some(reason) = reason {
            // 1. Let reasonBytes be the result of encoding reason.
            encoded_reason = String::from_utf16_lossy(reason.as_utf16_string().to_utf16().as_ref());

            // 2. If reasonBytes is longer than 123 bytes, then throw a "SyntaxError" DOMException.
            if encoded_reason.len() > 123 {
                return Err(syntax_error("The close reason is longer than 123 bytes"));
            }
        }

        // 3. Run the first matching steps from the following list:
        // -> If this's ready state is CLOSING (2) or CLOSED (3)
        if matches!(self.ready_state.get(), ReadyState::Closing | ReadyState::Closed) {
            return Ok(());
        }
        // -> If the WebSocket connection is not yet established [WSP]
        // -> If the WebSocket closing handshake has not yet been started [WSP]
        // -> Otherwise
        // NB: All of these are handled by the WebSocket Protocol when calling close(). We still set the ready state to
        //     CLOSING now though (which every case above expects), to prevent handling any messages from the remote
        //     server in the meantime.
        self.set_ready_state(ReadyState::Closing);

        // FIXME: LibProtocol does not yet support sending empty Close messages, so we use default values for now
        // SAFETY: The connection is live, and the reason is lent for the call.
        unsafe {
            web_web_socket_close(
                self.connection(),
                code.unwrap_or(1000),
                ak::Span::new(encoded_reason.as_bytes()),
            );
        }
        Ok(())
    }

    // https://websockets.spec.whatwg.org/#dom-websocket-send
    pub(crate) fn send(&self, cx: &BrandedCallContext<'_>, data: BlobPart) -> WebIdlResult<()> {
        // 1. If this's ready state is CONNECTING, then throw an "InvalidStateError" DOMException.
        let state = self.ready_state.get();
        if state == ReadyState::Connecting {
            return Err(Exception::Dom(
                "InvalidStateError",
                Utf16String::from_utf8("Websocket is still CONNECTING"),
            ));
        }

        // 2. Run the appropriate set of steps from the following list:
        // NB: Every kind of data is sent if the WebSocket connection is established and the WebSocket closing handshake
        //     has not yet started, and increases the bufferedAmount attribute by the number of bytes that make up the
        //     message.
        let is_open = state == ReadyState::Open;
        let send = |bytes: &[u8], is_text: bool| -> u64 {
            if is_open {
                // SAFETY: The connection is live, and the bytes are lent for the call, which runs no script.
                unsafe { web_web_socket_send(self.connection(), ak::Span::new(bytes), is_text) };
            }
            bytes.len() as u64
        };
        let message_size = match &data {
            BlobPart::USVString(string) => {
                let encoded_string = String::from_utf16_lossy(string.as_utf16_string().to_utf16().as_ref());
                send(encoded_string.as_bytes(), true)
            }
            // SAFETY: Sending the bytes neither runs script nor allocates a cell.
            BlobPart::BufferSource(buffer_source) => unsafe { buffer_source.with_bytes(|bytes| send(bytes, false)) },
            // AD-HOC: The spec does not say what happens when a Blob cannot be read, which one that refers to a file can
            //         fail to be. Sending it throws, before anything of it is sent.
            BlobPart::Blob(blob) if is_open => send(&blob.read_bytes(cx.realm())?, false),
            BlobPart::Blob(blob) => blob.size_in_bytes(),
        };
        // TODO: If the data cannot be sent, e.g. because it would need to be buffered but the buffer is full, the user
        //       agent must flag the WebSocket as full and then close the WebSocket connection.

        // NB: The size of a Blob that cannot be read is not bounded by memory, so the sum saturates.
        self.buffered_amount
            .set(self.buffered_amount.get().saturating_add(message_size));
        Ok(())
    }

    // https://websockets.spec.whatwg.org/#make-disappear
    fn make_disappear(&self) {
        self.has_disappeared.set(true);
        self.update_pending_activity();

        // -> If the WebSocket connection is not yet established [WSP]
        //    - Fail the WebSocket connection. [WSP]
        // -> If the WebSocket closing handshake has not yet been started [WSP]
        //    - Start the WebSocket closing handshake, with the status code to use in the WebSocket Close message being
        //      1001. [WSP]
        // -> Otherwise
        //    - Do nothing.
        // NOTE: All of these are handled by the WebSocket Protocol when calling close()
        if !self.has_connection() || matches!(self.ready_state.get(), ReadyState::Closing | ReadyState::Closed) {
            return;
        }
        // SAFETY: The connection is live.
        unsafe { web_web_socket_close(self.connection(), 1001, ak::Span::new(&[])) };
    }

    fn dispatch_simple_event(&self, event_name: &str) {
        self.event_target
            .dispatch_event(&CppEvent::create(self.realm, event_name, false, false, false));
    }

    // https://websockets.spec.whatwg.org/#feedback-from-the-protocol
    fn on_open(this: Ref<Self>, vm: &Vm) {
        // When the WebSocket connection is established, the user agent must queue a task to run these steps:
        queue_a_task(vm, TaskSource::WebSocket, this, |_, this| {
            // AD-HOC: Matching other engines, do not fire an open event if close() was called before this task ran.
            if this.ready_state.get() != ReadyState::Connecting {
                return;
            }

            // 1. Change the ready state to OPEN (1).
            this.set_ready_state(ReadyState::Open);

            // 2. Change the extensions attribute's value to the extensions in use, if it is not the null value. [WSP]
            // 3. Change the protocol attribute's value to the subprotocol in use, if it is not the null value. [WSP]
            // 4. Fire an event named open at the WebSocket object.
            this.dispatch_simple_event("open");
        });
    }

    // https://websockets.spec.whatwg.org/#feedback-from-the-protocol
    fn on_message(this: Ref<Self>, vm: &Vm, message: Vec<u8>, is_text: bool) {
        // When a WebSocket message has been received with type type and data data, the user agent must queue a task
        // to follow these steps:
        queue_a_task(
            vm,
            TaskSource::WebSocket,
            (
                this,
                ReceivedMessage {
                    message: Rc::new(Cell::new(message)),
                    is_text,
                },
            ),
            |vm, (this, ReceivedMessage { message, is_text })| {
                // 1. If ready state is not OPEN (1), then return.
                if this.ready_state.get() != ReadyState::Open {
                    return;
                }

                let realm = this.realm;
                let message = message.take();

                // 2. Let dataForEvent be determined by switching on type and binary type:
                let data_for_event = if is_text {
                    // -> type indicates that the data is Text
                    //    a new DOMString containing data
                    let string = String::from_utf8_lossy(&message);
                    Value::from_string(PrimitiveString::create(vm, Utf16String::from_utf8(&string)))
                } else if this.binary_type.get() == BinaryType::Blob {
                    // -> type indicates that the data is Binary and binary type is "blob"
                    //    a new Blob object, created in the relevant Realm of the WebSocket object, that represents data
                    //    as its raw data [FILEAPI]
                    let blob = allocate(vm, |_| Blob::new(message, Utf16String::default()));
                    with_call_context(vm, realm, |cx| Value::from_object(wrap(cx, blob)))
                } else {
                    // -> type indicates that the data is Binary and binary type is "arraybuffer"
                    //    a new ArrayBuffer object, created in the relevant Realm of the WebSocket object, whose contents
                    //    are data
                    Value::from_object(
                        ArrayBuffer::create_from_bytes(vm, realm, &message, ArrayBufferShared::No).upcast::<Object>(),
                    )
                };

                // 3. Fire an event named message at the WebSocket object, using MessageEvent, with the origin
                //    attribute initialized to the serialization of the WebSocket object’s url’s origin, and the data
                //    attribute initialized to dataForEvent.
                let mut event_init = MessageEventInit::new(vm);
                event_init.data = data_for_event.into();
                let origin = this.url.get().expect("The constructor sets the URL").origin();
                let event =
                    MessageEvent::create(vm, realm, &Utf16String::from_utf8("message"), event_init, Some(origin));
                this.event_target.dispatch_event(event.event());
            },
        );
    }

    fn on_message_bytes_transmitted(this: Ref<Self>, vm: &Vm, byte_count: u64) {
        // Applied in a task of its own, so that bufferedAmount never changes while a task runs.
        queue_a_task(
            vm,
            TaskSource::WebSocket,
            (this, TransmittedBytes(byte_count)),
            |_, (this, TransmittedBytes(byte_count))| {
                let buffered_amount = this.buffered_amount.get();
                this.buffered_amount
                    .set(buffered_amount - byte_count.min(buffered_amount));
            },
        );
    }

    // https://websockets.spec.whatwg.org/#feedback-from-the-protocol
    fn on_closing_handshake_started(this: Ref<Self>, vm: &Vm) {
        // When the WebSocket closing handshake is started, the user agent must queue a task to change the ready state
        // to CLOSING (2). (If the close() method was called, the ready state will already be set to CLOSING (2) when
        // this task runs.) [WSP]
        queue_a_task(vm, TaskSource::WebSocket, this, |_, this| {
            // AD-HOC: Matching other engines, a WebSocket that an error event has already closed stays CLOSED.
            if this.ready_state.get() == ReadyState::Closed {
                return;
            }
            this.set_ready_state(ReadyState::Closing);
        });
    }

    // https://websockets.spec.whatwg.org/#feedback-from-the-protocol
    fn on_error(this: Ref<Self>, vm: &Vm) {
        // When the WebSocket connection is closed, possibly cleanly, the user agent must queue a task to run the
        // following substeps:
        queue_a_task(vm, TaskSource::WebSocket, this, |_, this| {
            // 1. Change the ready state to CLOSED (3).
            this.set_ready_state(ReadyState::Closed);

            // 2. If the user agent was required to fail the WebSocket connection, or if the WebSocket connection was
            //    closed after being flagged as full, fire an event named error at the WebSocket object. [WSP]
            this.dispatch_simple_event("error");
        });
    }

    // https://websockets.spec.whatwg.org/#feedback-from-the-protocol
    fn on_close(this: Ref<Self>, vm: &Vm, code: u16, reason: Utf16String, was_clean: bool) {
        // When the WebSocket connection is closed, possibly cleanly, the user agent must queue a task to run the
        // following substeps:
        queue_a_task(
            vm,
            TaskSource::WebSocket,
            (
                this,
                CloseFacts {
                    code,
                    reason,
                    was_clean,
                },
            ),
            |vm,
             (
                this,
                CloseFacts {
                    code,
                    reason,
                    was_clean,
                },
            )| {
                // 1. Change the ready state to CLOSED (3).
                this.set_ready_state(ReadyState::Closed);

                // 2. If [needed], fire an event named error at the WebSocket object. This is handled by the Protocol's
                //    WebSocket
                let event = CloseEvent::create(
                    vm,
                    this.realm,
                    &Utf16String::from_ascii(b"close"),
                    CloseEventInit {
                        parent: EventInit {
                            bubbles: false,
                            cancelable: false,
                            composed: false,
                        },
                        code,
                        reason: UsvString::from_utf16_string(&reason),
                        was_clean,
                    },
                );
                this.event_target.dispatch_event(event.event());
            },
        );
    }

    /// Makes disappear the WebSockets whose relevant realm is the realm, and answers whether there were any.
    fn make_disappear_all(vm: &Vm, realm: Gc<Realm>) -> bool {
        let web_sockets = MarkedVec::new(vm);
        WEB_SOCKETS.with_borrow(|all_web_sockets| {
            for web_socket in all_web_sockets.web_sockets.iter().filter_map(GcWeak::get) {
                if web_socket.realm == realm {
                    web_sockets.push(web_socket);
                }
            }
        });
        for web_socket in web_sockets.values().iter() {
            web_socket.make_disappear();
        }
        !web_sockets.values().is_empty()
    }
}

/// A message that the protocol received, as a task holds it. The task takes the data out when it runs, and cloning
/// the message shares the data.
#[derive(Clone)]
struct ReceivedMessage {
    message: Rc<Cell<Vec<u8>>>,
    is_text: bool,
}

// SAFETY: A message holds no cells.
unsafe impl Trace for ReceivedMessage {
    fn trace(&self, _: &mut Visitor) {}
}

#[derive(Clone)]
struct TransmittedBytes(u64);

// SAFETY: A count holds no cells.
unsafe impl Trace for TransmittedBytes {
    fn trace(&self, _: &mut Visitor) {}
}

/// How the protocol closed the connection, as a task holds it.
#[derive(Clone)]
struct CloseFacts {
    code: u16,
    reason: Utf16String,
    was_clean: bool,
}

// SAFETY: The facts hold no cells.
unsafe impl Trace for CloseFacts {
    fn trace(&self, _: &mut Visitor) {}
}

// The entry points of what the C++ connection reports, which run on the thread of the WebSocket's agent.

#[unsafe(no_mangle)]
pub extern "C" fn web_web_socket_may_connect(web_socket: &InterfaceCell) -> MayConnect {
    let web_socket = web_socket.implementation::<WebSocket>();
    if web_socket.ready_state.get() != ReadyState::Connecting {
        return MayConnect::ClosedBeforeConnecting;
    }
    if web_socket.has_disappeared.get() {
        return MayConnect::Disappeared;
    }
    MayConnect::Yes
}

#[unsafe(no_mangle)]
pub extern "C" fn web_web_socket_on_open(web_socket: &InterfaceCell) {
    let vm = web_socket.vm();
    WebSocket::on_open(web_socket.object::<WebSocket>(), vm);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_web_socket_on_message(web_socket: &InterfaceCell, message: ak::Span<'_, u8>, is_text: bool) {
    let vm = web_socket.vm();
    WebSocket::on_message(
        web_socket.object::<WebSocket>(),
        vm,
        message.as_slice().to_vec(),
        is_text,
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn web_web_socket_on_message_bytes_transmitted(web_socket: &InterfaceCell, byte_count: u64) {
    let vm = web_socket.vm();
    WebSocket::on_message_bytes_transmitted(web_socket.object::<WebSocket>(), vm, byte_count);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_web_socket_on_closing_handshake_started(web_socket: &InterfaceCell) {
    let vm = web_socket.vm();
    WebSocket::on_closing_handshake_started(web_socket.object::<WebSocket>(), vm);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_web_socket_on_error(web_socket: &InterfaceCell) {
    let vm = web_socket.vm();
    WebSocket::on_error(web_socket.object::<WebSocket>(), vm);
}

/// The reason is the raw word of a string whose reference passes to Rust.
#[unsafe(no_mangle)]
pub extern "C" fn web_web_socket_on_close(web_socket: &InterfaceCell, code: u16, reason: usize, was_clean: bool) {
    let vm = web_socket.vm();
    // SAFETY: C++ passes the reference to the string.
    let reason = unsafe { Utf16String::from_raw_owned(reason) };
    WebSocket::on_close(web_socket.object::<WebSocket>(), vm, code, reason, was_clean);
}

/// Makes disappear the WebSockets whose relevant global object is the global object of the realm, and answers whether
/// there were any.
#[unsafe(no_mangle)]
pub extern "C" fn web_web_socket_make_disappear_all(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) -> bool {
    let vm = settings.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    WebSocket::make_disappear_all(vm, realm)
}
