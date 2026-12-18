/*
 * Copyright (c) 2021-2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! DOMException, https://webidl.spec.whatwg.org/#idl-DOMException

use core::ffi::c_void;
use core::ops::Deref;

use ak::Utf16String;
use libjs_rust::api::{
    ErrorDataCell, Gc, Object, Realm, ThrowCompletionOr, Trace, Value, Vm, host_data_of, is_host_instance_of,
};
use libweb_rust::dom::strings::units_equal_ascii;

use super::quota_exceeded_error::QuotaExceededError;
use crate::bindings::conversions::ToJs;
use crate::bindings::interface::{Inherits, Interface, InterfaceCell, Ref, Wrappable, allocate, cell_into_abi, wrap};
use crate::bindings::structured_data::{Serializable, SerializationReader, SerializationWriter};
use crate::bindings::world::{BrandedCallContext, with_call_context};
use crate::bindings::{Exception, WebIdlResult};
use crate::web_rtc::rtc_error::RTCError;

// https://webidl.spec.whatwg.org/#idl-DOMException
#[derive(Trace)]
pub(crate) struct DOMException {
    // https://webidl.spec.whatwg.org/#domexception-name
    #[gc(untraced)]
    name: Utf16String,
    // https://webidl.spec.whatwg.org/#domexception-message
    #[gc(untraced)]
    message: Utf16String,
    error_data: Gc<ErrorDataCell>,
}

impl Wrappable for DOMException {}

impl DOMException {
    pub(crate) fn new(name: Utf16String, message: Utf16String) -> Self {
        Self {
            name,
            message,
            error_data: ErrorDataCell::capture(Vm::of_this_thread()),
        }
    }

    /// https://webidl.spec.whatwg.org/#dom-domexception-domexception
    pub(crate) fn construct(_: &BrandedCallContext<'_>, message: Utf16String, name: Utf16String) -> WebIdlResult<Self> {
        // 1. Set this’s name to name.
        // 2. Set this’s message to message.
        Ok(Self::new(name, message))
    }

    /// https://webidl.spec.whatwg.org/#dom-domexception-name
    pub(crate) fn name(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // The name getter steps are to return this’s name.
        Ok(self.name.clone())
    }

    /// https://webidl.spec.whatwg.org/#dom-domexception-message
    pub(crate) fn message(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // The message getter steps are to return this’s message.
        Ok(self.message.clone())
    }

    /// https://webidl.spec.whatwg.org/#dom-domexception-code
    pub(crate) fn code(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        // The code getter steps are to return the legacy code indicated in the error names table for this’s name, or 0
        // if no such entry exists in the table.
        Ok(legacy_code(&self.name))
    }

    pub(crate) fn name_string(&self) -> &Utf16String {
        &self.name
    }

    pub(crate) fn message_string(&self) -> &Utf16String {
        &self.message
    }

    pub(crate) fn error_data(&self) -> Gc<ErrorDataCell> {
        self.error_data
    }
}

impl Serializable for DOMException {
    /// https://webidl.spec.whatwg.org/#idl-DOMException
    fn serialization_steps(
        &self,
        _: &BrandedCallContext<'_>,
        serialized: &mut SerializationWriter,
        _for_storage: bool,
    ) -> WebIdlResult<()> {
        // 1. Set serialized.[[Name]] to value’s name.
        serialized.write_utf16_string(&self.name);

        // 2. Set serialized.[[Message]] to value’s message.
        serialized.write_utf16_string(&self.message);

        // FIXME: 3. User agents should attach a serialized representation of any interesting accompanying data which are not yet specified, notably the stack property, to serialized.

        Ok(())
    }

    /// https://webidl.spec.whatwg.org/#idl-DOMException
    fn deserialization_steps(_: &BrandedCallContext<'_>, serialized: &mut SerializationReader) -> WebIdlResult<Self> {
        // 1. Set value’s name to serialized.[[Name]].
        let name = serialized.read_utf16_string()?;

        // 2. Set value’s message to serialized.[[Message]].
        let message = serialized.read_utf16_string()?;

        // FIXME: 3. If any other data is attached to serialized, then deserialize and attach it to value.

        Ok(Self::new(name, message))
    }
}

/// The wrapper of a new DOMException in the realm.
pub(crate) fn create(realm: Gc<Realm>, name: Utf16String, message: Utf16String) -> Gc<Object> {
    let vm = Vm::of_this_thread();
    let exception = allocate(vm, |_| DOMException::new(name, message));
    with_call_context(vm, realm, |cx| wrap(cx, exception))
}

/// An object of DOMException or of an interface that inherits from it.
#[derive(Clone, Trace)]
pub(crate) enum AnyDOMException {
    DOMException(Ref<DOMException>),
    QuotaExceededError(Ref<QuotaExceededError>),
    RTCError(Ref<RTCError>),
}

impl Deref for AnyDOMException {
    type Target = DOMException;

    fn deref(&self) -> &DOMException {
        match self {
            Self::DOMException(exception) => exception,
            Self::QuotaExceededError(error) => {
                let error: &QuotaExceededError = error;
                error.parent()
            }
            Self::RTCError(error) => {
                let error: &RTCError = error;
                error.parent()
            }
        }
    }
}

impl ToJs for AnyDOMException {
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        Ok(Value::from_object(self.wrap(cx)))
    }
}

impl AnyDOMException {
    pub(crate) fn create(name: &str, message: &str) -> Self {
        Self::create_with_utf16_message(name, Utf16String::from_utf8(message))
    }

    fn create_with_utf16_message(name: &str, message: Utf16String) -> Self {
        let vm = Vm::of_this_thread();
        // NB: QuotaExceededError is an interface of its own, rather than a name a DOMException can have.
        if name == "QuotaExceededError" {
            return Self::QuotaExceededError(allocate(vm, |_| QuotaExceededError::new(message)));
        }
        Self::DOMException(allocate(vm, |_| {
            DOMException::new(Utf16String::from_utf8(name), message)
        }))
    }

    /// The DOMException that the exception, which must be one, is or throws.
    pub(crate) fn from_exception(exception: Exception) -> Self {
        match exception {
            Exception::Dom(name, message) => Self::create_with_utf16_message(name, message),
            Exception::Thrown(throw) => Self::of_value(throw.value()).expect("a DOMException was thrown"),
            Exception::TypeError(_) | Exception::RangeError(_) => unreachable!("a DOMException was thrown"),
        }
    }

    /// The DOMException that the value is a wrapper of, if it is one.
    pub(crate) fn of_value(value: Value) -> Option<Self> {
        if !value.is_object() {
            return None;
        }
        let object = value.as_object();
        is_host_instance_of(&object, DOMException::wrapper_class()).then(|| Self::of_wrapper(object))
    }

    pub(crate) fn of_wrapper(wrapper: Gc<Object>) -> Self {
        let cell = host_data_of(&wrapper).expect("a wrapper holds the cell of its object");
        // SAFETY: The wrapper keeps the cell of its object alive.
        Self::of_cell(unsafe { InterfaceCell::from_raw(cell.as_ptr().cast()) })
    }

    pub(crate) fn of_cell(cell: &InterfaceCell) -> Self {
        if let Some(exception) = cell.object_if() {
            return Self::DOMException(exception);
        }
        if let Some(error) = cell.object_if() {
            return Self::QuotaExceededError(error);
        }
        Self::RTCError(cell.object())
    }

    pub(crate) fn wrap(&self, cx: &BrandedCallContext<'_>) -> Gc<Object> {
        match self {
            Self::DOMException(exception) => wrap(cx, *exception),
            Self::QuotaExceededError(error) => wrap(cx, *error),
            Self::RTCError(error) => wrap(cx, *error),
        }
    }
}

/// A new DOMException, whose name and message the call takes over.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_exception_create(name: Utf16String, message: Utf16String) -> *mut c_void {
    cell_into_abi(allocate(Vm::of_this_thread(), |_| DOMException::new(name, message)))
}

/// The name of the DOMException, a raw AK::Utf16String that the call lends for as long as the object lives.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_exception_name(exception: &InterfaceCell) -> usize {
    AnyDOMException::of_cell(exception).name.raw_identity()
}

/// The message of the DOMException, a raw AK::Utf16String that the call lends for as long as the object lives.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_exception_message(exception: &InterfaceCell) -> usize {
    AnyDOMException::of_cell(exception).message.raw_identity()
}

/// The legacy code of the error name `name` in the error names table, or 0 if it has none.
/// https://webidl.spec.whatwg.org/#dfn-error-names-table
fn legacy_code(name: &Utf16String) -> u16 {
    const LEGACY_CODES: [(&str, u16); 22] = [
        ("IndexSizeError", 1),
        ("HierarchyRequestError", 3),
        ("WrongDocumentError", 4),
        ("InvalidCharacterError", 5),
        ("NoModificationAllowedError", 7),
        ("NotFoundError", 8),
        ("NotSupportedError", 9),
        ("InUseAttributeError", 10),
        ("InvalidStateError", 11),
        ("SyntaxError", 12),
        ("InvalidModificationError", 13),
        ("NamespaceError", 14),
        ("InvalidAccessError", 15),
        ("TypeMismatchError", 17),
        ("SecurityError", 18),
        ("NetworkError", 19),
        ("AbortError", 20),
        ("URLMismatchError", 21),
        ("QuotaExceededError", 22),
        ("TimeoutError", 23),
        ("InvalidNodeTypeError", 24),
        ("DataCloneError", 25),
    ];
    // NB: DOMStringSizeError, NoDataAllowedError and ValidationError have legacy codes, but are not error names, so a
    //     DOMException with one of them as its name has the code 0.
    let units = name.as_units();
    LEGACY_CODES
        .iter()
        .find(|(error_name, _)| units_equal_ascii(units, error_name))
        .map_or(0, |&(_, code)| code)
}
