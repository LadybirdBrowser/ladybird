/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The runtime of the WebIDL bindings that Meta/Generators/generate_libweb_bindings.py writes in Rust, for the
//! interfaces that their IDL marks [ImplementedIn=Rust]. The bindings of such an interface are the native functions,
//! constructor and prototype of the interface, which call the methods of the interface's implementation in this
//! crate: one per constructor, attribute and operation, whose signatures the generated bindings document. A dictionary
//! of the interface's IDL is a struct next to the implementation, whose fields are the dictionary's members; the
//! bindings convert it.
//!
//! Values and cells live in locals while a binding runs, which the collector scans; a binding that gathers values in
//! a container keeps them in a MarkedVec.

#[allow(
    clippy::unnecessary_wraps,
    reason = "the asynchronous iterator steps are built-in functions, which can throw"
)]
pub(crate) mod async_iterable;
pub(crate) mod attr_associated_elements;
pub(crate) mod callback;
pub(crate) mod conversions;
pub(crate) mod cpp_cell;
pub(crate) mod custom_element_prototype;
pub(crate) mod dom_event_target;
pub(crate) mod dom_node;
pub(crate) mod environment_settings_object;
#[cfg(web_idl_bindings)]
pub(crate) mod event_handlers;
pub(crate) mod event_target;
#[cfg(web_idl_bindings)]
pub(crate) mod generated;
pub(crate) mod global_object;
#[cfg(web_idl_bindings)]
pub(crate) mod host_member;
pub(crate) mod interface;
pub(crate) mod intrinsics;
pub(crate) mod iterable;
pub(crate) mod lent_string;
pub(crate) mod maplike;
pub(crate) mod new_global_object;
pub(crate) mod pending_exception;
pub(crate) mod platform_object;
pub(crate) mod promise;
pub(crate) mod realm_data;
#[cfg(web_idl_bindings)]
pub(crate) mod reflection;
pub(crate) mod services;
pub(crate) mod setlike;
pub(crate) mod structured_data;
pub(crate) mod testing;
pub(crate) mod world;
pub(crate) mod world_boundary;
pub(crate) mod world_realms;
mod world_value;
pub(crate) mod wrapper;

use ak::Utf16String;
use libjs_rust::api::{ErrorKind, Gc, Realm, Throw, ThrowCompletionOr, Value, Vm, log_exception_if_enabled};
use libweb_rust::dom::bindings::OnMainThreadByContract;

use crate::bindings::world::BrandedCallContext;
use crate::webidl::dom_exception;

/// Runs the steps of a [CEReactions] construct, https://html.spec.whatwg.org/multipage/custom-elements.html#cereactions
/// An exception of the steps is in the result, which the caller rethrows after the reactions ran.
#[cfg_attr(
    not(web_idl_bindings),
    allow(dead_code, reason = "only the generated bindings use the function")
)]
pub(crate) fn with_custom_element_reactions<R>(original_steps: impl FnOnce() -> R) -> R {
    // SAFETY: The bindings run on the main thread.
    let cx = unsafe { OnMainThreadByContract::new() };

    libweb_rust::dom::bindings::with_custom_element_reactions(cx, original_steps)
}

/// What the bindings pass the implementation of an interface: the VM, and the realm that the implementation creates
/// its results in. For an attribute or an operation, that is the realm of the object it runs on; for a constructor,
/// the current realm.
pub(in crate::bindings) struct CallContext<'vm> {
    vm: &'vm Vm,
    realm: Gc<Realm>,
}

impl<'vm> CallContext<'vm> {
    pub(crate) fn new(vm: &'vm Vm, realm: Gc<Realm>) -> Self {
        Self { vm, realm }
    }

    pub(crate) fn vm(&self) -> &'vm Vm {
        self.vm
    }

    pub(crate) fn realm(&self) -> Gc<Realm> {
        self.realm
    }
}

/// An exception that the implementation of an interface throws.
pub(crate) enum Exception {
    /// A value that JavaScript code threw.
    Thrown(Throw),
    /// A simple exception with the message, which the bindings create in the current realm.
    TypeError(Utf16String),
    RangeError(Utf16String),
    /// A DOMException with the name, one of https://webidl.spec.whatwg.org/#dfn-error-names-table, and the message.
    Dom(&'static str, Utf16String),
}

impl From<Throw> for Exception {
    fn from(throw: Throw) -> Self {
        Self::Thrown(throw)
    }
}

impl Exception {
    pub(crate) fn type_error(message: &str) -> Self {
        Self::TypeError(Utf16String::from_utf8(message))
    }

    pub(crate) fn range_error(message: &str) -> Self {
        Self::RangeError(Utf16String::from_utf8(message))
    }

    pub(crate) fn index_size_error(message: Utf16String) -> Self {
        Self::Dom("IndexSizeError", message)
    }

    pub(crate) fn syntax_error(message: Utf16String) -> Self {
        Self::Dom("SyntaxError", message)
    }

    /// https://webidl.spec.whatwg.org/#es-exceptions
    pub(crate) fn throw_in_current_realm(self, vm: &Vm) -> Throw {
        let realm = vm.current_realm().expect("a native function runs in a realm");
        CallContext::new(vm, realm).with_brand(|cx| self.throw(cx))
    }

    /// The exception as a completion of `realm`, which is the realm of the native function of the member that it
    /// is an exception of: what throw_in_current_realm() does while that function runs, without asking the running
    /// execution context for the realm. The typed entries of members convert their exceptions with it, see
    /// host_member.rs.
    /// https://webidl.spec.whatwg.org/#es-exceptions
    #[cfg_attr(
        not(web_idl_bindings),
        allow(dead_code, reason = "only the generated bindings use the function")
    )]
    pub(crate) fn throw_in_realm(self, vm: &Vm, realm: Gc<Realm>) -> Throw {
        let error = |kind: ErrorKind, message| {
            let completion = Value::from_object(kind.create(vm, realm, message));
            log_exception_if_enabled(vm, completion);
            Throw::new(completion)
        };
        match self {
            Self::TypeError(message) => error(ErrorKind::TypeError, message),
            Self::RangeError(message) => error(ErrorKind::RangeError, message),
            exception => CallContext::new(vm, realm).with_brand(|cx| exception.throw(cx)),
        }
    }

    /// The exception as a completion of the realm of the context. A value that script of another wrapper world threw is
    /// converted for the world of the realm, as StoredValue::load() converts a value.
    pub(crate) fn throw(self, cx: &BrandedCallContext<'_>) -> Throw {
        let vm = cx.vm();
        match self {
            Self::Thrown(throw) => Throw::new(world::value_for_world_of_realm(vm, cx.realm(), throw.value())),
            Self::TypeError(message) => thrown(vm.throw_completion_with_utf16_message(ErrorKind::TypeError, message)),
            Self::RangeError(message) => thrown(vm.throw_completion_with_utf16_message(ErrorKind::RangeError, message)),
            Self::Dom(name, message) => Throw::new(Value::from_object(dom_exception::create(
                cx.realm(),
                Utf16String::from_utf8(name),
                message,
            ))),
        }
    }
}

fn thrown(completion: ThrowCompletionOr<()>) -> Throw {
    match completion {
        Err(throw) => throw,
        Ok(()) => unreachable!("throwing a completion throws"),
    }
}

pub(crate) type WebIdlResult<T> = Result<T, Exception>;

/// The value of a WebIDL result that cannot be an exception, as `!` asserts of an abstract operation.
pub(crate) trait MustNotThrow<T> {
    fn must(self) -> T;
}

impl<T> MustNotThrow<T> for WebIdlResult<T> {
    #[track_caller]
    fn must(self) -> T {
        match self {
            Ok(value) => value,
            Err(_) => panic!("a step that cannot throw threw"),
        }
    }
}
