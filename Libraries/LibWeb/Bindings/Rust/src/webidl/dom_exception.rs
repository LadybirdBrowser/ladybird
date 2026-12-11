/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The constructor steps, the getters and the serialization steps of DOMException,
//! https://webidl.spec.whatwg.org/#idl-DOMException, whose fields LibWeb keeps in C++
//! (Libraries/LibWeb/WebIDL/DOMException.cpp).

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{ErrorDataCell, Gc, Object, Realm, Vm, wrappable_of};
use libweb_rust::dom::strings::units_equal_ascii;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::world::with_call_context;
use crate::html::structured_serialize::reader::StructuredSerializeReader;
use crate::html::structured_serialize::writer::StructuredSerializeWriter;

unsafe extern "C" {
    /// Writes the name and the message of the wrappable if it is a DOMException, and returns whether it is one.
    fn web_dom_exception_name_and_message(wrappable: NonNull<c_void>, name: &mut usize, message: &mut usize) -> bool;
    fn web_dom_exception_create_for_constructor(message: usize, name: usize) -> *mut c_void;
}

/// The [[ErrorData]] of a new DOMException, which its wrappers give as theirs: the call stack of the running execution
/// context, in a cell that the DOMException keeps alive, and whose address is that of its error data.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_exception_capture_error_data() -> *mut c_void {
    ErrorDataCell::capture(Vm::of_this_thread()).as_ptr().cast()
}

/// The name and the message of a DOMException.
pub(crate) struct DOMExceptionFields {
    pub(crate) name: Utf16String,
    pub(crate) message: Utf16String,
}

impl DOMExceptionFields {
    /// The fields of the DOMException, or of an object of an interface that inherits from it.
    pub(crate) fn of(exception: Gc<Object>) -> Self {
        Self::of_if_dom_exception(exception).expect("the object is a DOMException")
    }

    /// The fields of the object, if it is a DOMException or an object of an interface that inherits from it.
    pub(crate) fn of_if_dom_exception(object: Gc<Object>) -> Option<Self> {
        let (mut name, mut message) = (0, 0);
        let wrappable = wrappable_of(&object)?;
        // SAFETY: The object keeps its wrappable alive.
        if !unsafe { web_dom_exception_name_and_message(wrappable, &mut name, &mut message) } {
            return None;
        }
        // SAFETY: LibWeb hands over the strings.
        unsafe {
            Some(Self {
                name: Utf16String::from_raw_owned(name),
                message: Utf16String::from_raw_owned(message),
            })
        }
    }
}

/// A new DOMException with the fields, wrapped in the realm.
pub(crate) fn create(realm: Gc<Realm>, fields: &DOMExceptionFields) -> Gc<Object> {
    // SAFETY: The call borrows the strings.
    let exception =
        unsafe { web_dom_exception_create_for_constructor(fields.message.raw_identity(), fields.name.raw_identity()) };
    let exception = NonNull::new(exception).expect("LibWeb creates the exception");
    // SAFETY: LibWeb returns a live DOMException.
    unsafe { with_call_context(Vm::of_this_thread(), realm, |cx| wrap_wrappable(cx, exception)) }
}

// https://webidl.spec.whatwg.org/#idl-DOMException
pub(crate) fn serialization_steps(value: &DOMExceptionFields, serialized: &StructuredSerializeWriter) {
    // 1. Set serialized.[[Name]] to value’s name.
    serialized.encode_utf16_string(&value.name);

    // 2. Set serialized.[[Message]] to value’s message.
    serialized.encode_utf16_string(&value.message);

    // FIXME: 3. User agents should attach a serialized representation of any interesting accompanying data which are not yet specified, notably the stack property, to serialized.
}

// https://webidl.spec.whatwg.org/#idl-DOMException
pub(crate) fn deserialization_steps(serialized: &StructuredSerializeReader) -> WebIdlResult<DOMExceptionFields> {
    // 1. Set value’s name to serialized.[[Name]].
    let name = serialized.decode_utf16_string()?;

    // 2. Set value’s message to serialized.[[Message]].
    let message = serialized.decode_utf16_string()?;

    // FIXME: 3. If any other data is attached to serialized, then deserialize and attach it to value.

    Ok(DOMExceptionFields { name, message })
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

// NB: The members run on the JS runtime, which the tests of the crate do not link.
#[cfg(not(test))]
pub(crate) use members::*;

#[cfg(not(test))]
mod members {
    use core::ffi::c_void;
    use core::ptr::NonNull;

    use ak::Utf16String;
    use libjs_rust::api::wrappable_of;

    use super::legacy_code;
    use crate::bindings::WebIdlResult;
    use crate::bindings::conversions::CppInterface;
    use crate::bindings::interface::ConstructedCppCell;
    use crate::bindings::world::BrandedCallContext;

    unsafe extern "C" {
        fn web_dom_exception_name(exception: NonNull<c_void>) -> usize;
        fn web_dom_exception_message(exception: NonNull<c_void>) -> usize;
        fn web_dom_exception_create_for_constructor(message: usize, name: usize) -> *mut c_void;
    }

    /// The DOMException that the wrapper `this` wraps.
    #[inline(always)]
    fn exception(this: &CppInterface) -> NonNull<c_void> {
        wrappable_of(&this.wrapper()).expect("a wrapper of a DOMException wraps one")
    }

    /// The name of the DOMException that the wrapper `this` wraps.
    #[inline(always)]
    fn name_of(this: &CppInterface) -> Utf16String {
        // SAFETY: The wrapper keeps the exception alive, and LibWeb hands over the string.
        unsafe { Utf16String::from_raw_owned(web_dom_exception_name(exception(this))) }
    }

    /// https://webidl.spec.whatwg.org/#dom-domexception-domexception
    pub(crate) fn construct(
        _: &BrandedCallContext<'_>,
        message: Utf16String,
        name: Utf16String,
    ) -> WebIdlResult<ConstructedCppCell> {
        // 1. Set this’s name to name.
        // 2. Set this’s message to message.
        // SAFETY: The call borrows the strings.
        let exception =
            unsafe { web_dom_exception_create_for_constructor(message.raw_identity(), name.raw_identity()) };
        Ok(ConstructedCppCell(
            NonNull::new(exception).expect("LibWeb creates the exception"),
        ))
    }

    /// https://webidl.spec.whatwg.org/#dom-domexception-name
    pub(crate) fn name(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // The name getter steps are to return this’s name.
        Ok(name_of(this))
    }

    /// https://webidl.spec.whatwg.org/#dom-domexception-message
    pub(crate) fn message(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // The message getter steps are to return this’s message.
        // SAFETY: The wrapper keeps the exception alive, and LibWeb hands over the string.
        Ok(unsafe { Utf16String::from_raw_owned(web_dom_exception_message(exception(this))) })
    }

    /// https://webidl.spec.whatwg.org/#dom-domexception-code
    pub(crate) fn code(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        // The code getter steps are to return the legacy code indicated in the error names table for this’s name, or 0
        // if no such entry exists in the table.
        Ok(legacy_code(&name_of(this)))
    }
}
