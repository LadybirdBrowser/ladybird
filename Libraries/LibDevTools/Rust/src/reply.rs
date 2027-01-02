/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The requests of a client, and the replies to them.

use std::cell::RefCell;
use std::rc::Rc;

use libwebcommon_rust::json::integer;
use serde_json::{Value, json};

use crate::actor::ActorContext;
use crate::host::dom::RequestError;
use crate::json::Object;

/// The codes of the errors that more than one actor has.
/// <https://firefox-source-docs.mozilla.org/devtools/backend/protocol.html#error-packets>
pub mod error {
    pub const MISSING_PARAMETER: &str = "missingParameter";
    /// Not documented, but what Firefox sends and understands.
    pub const UNKNOWN_ACTOR: &str = "unknownActor";
    pub const UNKNOWN_ERROR: &str = "unknownError";
    pub const UNRECOGNIZED_PACKET_TYPE: &str = "unrecognizedPacketType";
    pub const WRONG_STATE: &str = "wrongState";
    /// Another client holds the tab.
    pub const TAB_IN_USE: &str = "tabInUse";
    /// The scope of the session has no such request.
    pub const NOT_ALLOWED: &str = "notAllowed";
}

/// One request to an actor. Take it apart to handle it, as that lets the reply move while the data is borrowed:
///
/// ```ignore
/// let Request { kind, data, reply } = request;
/// match kind.as_str() {
///     "setNodeValue" => {
///         let Some(value) = reply.required::<&str>(&data, "value") else { return };
///         self.tab.set_dom_node_text(node, value, reply.or_done());
///     }
///     _ => reply.unrecognized(&kind),
/// }
/// ```
pub struct Request {
    /// The "type" of the packet.
    pub kind: String,
    /// The whole packet. Read what need not be there with `libwebcommon_rust::json::Members`.
    pub data: Object,
    pub reply: Reply,
}

/// What a message to the client is made from: an object, or the `json!({ .. })` of one.
pub trait IntoObject {
    fn into_object(self) -> Object;
}

impl IntoObject for Object {
    fn into_object(self) -> Object {
        self
    }
}

impl IntoObject for Value {
    fn into_object(self) -> Object {
        match self {
            Value::Object(object) => object,
            _ => Object::new(),
        }
    }
}

pub(crate) fn error_packet(code: &str, message: &str) -> Object {
    json!({ "error": code, "message": message }).into_object()
}

pub(crate) fn missing_parameter_packet(name: &str) -> Object {
    error_packet(error::MISSING_PARAMETER, &format!("Missing parameter: '{name}'"))
}

pub(crate) fn unknown_actor_packet(actor: &str) -> Object {
    json!({
        "from": actor,
        "error": error::UNKNOWN_ACTOR,
        "message": format!("Unknown actor: '{actor}'"),
    })
    .into_object()
}

/// The one reply that a request gets. The client matches replies to requests by their order alone, so an actor sends
/// them in the order of the requests, and its events after the replies it owes: a reply that is ready early waits.
///
/// A reply that is dropped sends an error, so that no request can keep an actor from answering the next ones.
#[must_use = "a dropped reply sends an error"]
pub struct Reply {
    context: Rc<ActorContext>,
    id: u64,
    /// What goes out when this is dropped, until something did.
    error_if_dropped: RefCell<Option<Object>>,
}

impl Reply {
    pub(crate) fn new(context: Rc<ActorContext>, id: u64) -> Self {
        Self {
            context,
            id,
            error_if_dropped: RefCell::new(Some(error_packet(error::UNKNOWN_ERROR, "Unable to answer the request"))),
        }
    }

    pub fn send(self, packet: impl IntoObject) {
        self.settle(packet.into_object());
    }

    /// Replies that the request was carried out, with nothing else to say.
    pub fn done(self) {
        self.settle(Object::new());
    }

    pub fn fail(self, code: &str, message: &str) {
        self.settle(error_packet(code, message));
    }

    /// The actor has no such request.
    pub fn unrecognized(self, kind: &str) {
        self.fail(
            error::UNRECOGNIZED_PACKET_TYPE,
            &format!("Unrecognized packet type: '{kind}'"),
        );
    }

    /// The request names an actor that is not there.
    pub fn unknown_actor(self, actor: &str) {
        self.settle(unknown_actor_packet(actor));
    }

    pub fn wrong_state(self, message: &str) {
        self.fail(error::WRONG_STATE, message);
    }

    /// The request has no reply, not even an empty one.
    pub fn none(self) {
        self.error_if_dropped.take();
        self.context.forget_reply(self.id);
    }

    /// The parameter, which the request must have. Without it, the caller only has to return: this reply then says
    /// which parameter is missing once it is dropped.
    pub fn required<'a, T: Parameter<'a>>(&self, data: &'a Object, name: &str) -> Option<T> {
        let parameter = data.get(name).and_then(T::from_value);
        if parameter.is_none() {
            self.error_if_dropped.replace(Some(missing_parameter_packet(name)));
        }
        parameter
    }

    /// Takes the answer of the host, and replies with what `packet` makes of it, or with the host's error.
    pub fn with<T, P: IntoObject>(self, packet: impl FnOnce(T) -> P) -> impl FnOnce(Result<T, String>) {
        move |result| match result {
            Ok(value) => self.send(packet(value)),
            Err(message) => self.fail(error::UNKNOWN_ERROR, &message),
        }
    }

    /// Takes the answer of the host, and replies that the request was carried out, or with the host's error.
    pub fn or_done<T>(self) -> impl FnOnce(Result<T, String>) {
        self.with(|_| Object::new())
    }

    /// As `fail()`, for a request that the page had no answer to.
    pub fn refuse(self, error: &RequestError) {
        self.fail(error.code, &error.message);
    }

    fn settle(&self, packet: Object) {
        self.error_if_dropped.take();
        self.context.settle_reply(self.id, packet);
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(packet) = self.error_if_dropped.take() {
            self.settle(packet);
        }
    }
}

/// The types that a parameter of a request can be read as. A parameter of another type is as good as none.
pub trait Parameter<'a>: Sized {
    fn from_value(value: &'a Value) -> Option<Self>;
}

impl<'a> Parameter<'a> for &'a Value {
    fn from_value(value: &'a Value) -> Option<Self> {
        Some(value)
    }
}

impl<'a> Parameter<'a> for &'a str {
    fn from_value(value: &'a Value) -> Option<Self> {
        value.as_str()
    }
}

impl<'a> Parameter<'a> for &'a Object {
    fn from_value(value: &'a Value) -> Option<Self> {
        value.as_object()
    }
}

impl<'a> Parameter<'a> for &'a Vec<Value> {
    fn from_value(value: &'a Value) -> Option<Self> {
        value.as_array()
    }
}

impl Parameter<'_> for bool {
    fn from_value(value: &Value) -> Option<Self> {
        value.as_bool()
    }
}

impl Parameter<'_> for f64 {
    fn from_value(value: &Value) -> Option<Self> {
        value.as_f64()
    }
}

macro_rules! integer_parameters {
    ($($type:ty),*) => {
        $(impl Parameter<'_> for $type {
            fn from_value(value: &Value) -> Option<Self> {
                integer(value)
            }
        })*
    };
}

integer_parameters!(i32, u32, i64, u64, usize);
