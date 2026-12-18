/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Headers, https://fetch.spec.whatwg.org/#headers-class

use core::cell::{Cell, RefCell};
use core::ops::Deref;
use std::rc::Rc;

use ak::{Utf16String, Utf16StringUnits};
use libhttp_rust::header::Header;
use libhttp_rust::header_list::{HeaderList, HeaderListView};
use libhttp_rust::http::{is_header_name, is_header_value, normalize_header_value};
use libjs_rust::api::{Gc, Object, Trace, Vm};

use crate::bindings::conversions::ByteString;
use crate::bindings::interface::{Ref, Wrappable, allocate, implementation_of};
use crate::bindings::iterable::{IterationKind, PairIterable};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::fetch::infrastructure::http::header_list::CppHeaderList;

unsafe extern "C" {
    fn web_fetch_is_forbidden_request_header(name: ak::Span<'_, u8>, value: ak::Span<'_, u8>) -> bool;
    fn web_fetch_is_forbidden_response_header_name(name: ak::Span<'_, u8>) -> bool;
    fn web_fetch_is_no_cors_safelisted_request_header_name(name: ak::Span<'_, u8>) -> bool;
    fn web_fetch_is_privileged_no_cors_request_header_name(name: ak::Span<'_, u8>) -> bool;
    fn web_fetch_is_no_cors_safelisted_request_header(name: ak::Span<'_, u8>, value: ak::Span<'_, u8>) -> bool;
    fn web_fetch_is_cors_safelisted_request_header(name: ak::Span<'_, u8>, value: ak::Span<'_, u8>) -> bool;
}

/// https://fetch.spec.whatwg.org/#forbidden-request-header
pub(crate) fn is_forbidden_request_header(name: &[u8], value: &[u8]) -> bool {
    // SAFETY: The name and the value are lent for the call.
    unsafe { web_fetch_is_forbidden_request_header(ak::Span::new(name), ak::Span::new(value)) }
}

fn is_forbidden_response_header_name(name: &[u8]) -> bool {
    // SAFETY: The name is lent for the call.
    unsafe { web_fetch_is_forbidden_response_header_name(ak::Span::new(name)) }
}

fn is_no_cors_safelisted_request_header_name(name: &[u8]) -> bool {
    // SAFETY: The name is lent for the call.
    unsafe { web_fetch_is_no_cors_safelisted_request_header_name(ak::Span::new(name)) }
}

fn is_privileged_no_cors_request_header_name(name: &[u8]) -> bool {
    // SAFETY: The name is lent for the call.
    unsafe { web_fetch_is_privileged_no_cors_request_header_name(ak::Span::new(name)) }
}

fn is_no_cors_safelisted_request_header(name: &[u8], value: &[u8]) -> bool {
    // SAFETY: The name and the value are lent for the call.
    unsafe { web_fetch_is_no_cors_safelisted_request_header(ak::Span::new(name), ak::Span::new(value)) }
}

/// https://fetch.spec.whatwg.org/#cors-safelisted-request-header
pub(crate) fn is_cors_safelisted_request_header(name: &[u8], value: &[u8]) -> bool {
    // SAFETY: The name and the value are lent for the call.
    unsafe { web_fetch_is_cors_safelisted_request_header(ak::Span::new(name), ak::Span::new(value)) }
}

/// The union (sequence<sequence<ByteString>> or record<ByteString, ByteString>) of Fetch/Headers.idl, whose members
/// the bindings convert.
pub(crate) enum ByteStringSequenceSequenceOrByteStringByteStringRecord {
    Sequence(Vec<Vec<ByteString>>),
    Record(Vec<(ByteString, ByteString)>),
}

/// https://infra.spec.whatwg.org/#isomorphic-encode
pub(crate) fn isomorphic_encode(string: &Utf16String) -> Vec<u8> {
    // NB: The strings this encodes are types of bodies, whose code points are all at most U+00FF.
    match string.as_units() {
        Utf16StringUnits::Ascii(bytes) | Utf16StringUnits::Latin1(bytes) => bytes.to_vec(),
        Utf16StringUnits::Utf16(code_units) => code_units.iter().map(|&code_unit| code_unit as u8).collect(),
    }
}

// https://fetch.spec.whatwg.org/#typedefdef-headersinit
pub(crate) type HeadersInit = ByteStringSequenceSequenceOrByteStringByteStringRecord;

// https://fetch.spec.whatwg.org/#headers-guard
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Guard {
    Immutable,
    Request,
    RequestNoCors,
    Response,
    None,
}

impl Guard {
    pub(crate) fn from_abi(guard: u8) -> Self {
        match guard {
            0 => Self::Immutable,
            1 => Self::Request,
            2 => Self::RequestNoCors,
            3 => Self::Response,
            _ => Self::None,
        }
    }
}

/// The header list of a Headers object: that of a request of Rust, which it shares with the request, or one that
/// LibHTTP holds.
pub(crate) enum HeadersHeaderList {
    Rust(Rc<RefCell<HeaderList>>),
    Cpp(CppHeaderList),
}

impl HeadersHeaderList {
    /// https://fetch.spec.whatwg.org/#header-list-contains
    pub(crate) fn contains(&self, name: &[u8]) -> bool {
        match self {
            Self::Rust(header_list) => header_list.borrow().contains(name),
            Self::Cpp(header_list) => header_list.contains(name),
        }
    }

    /// https://fetch.spec.whatwg.org/#concept-header-list-get
    fn get(&self, name: &[u8]) -> Option<Vec<u8>> {
        match self {
            Self::Rust(header_list) => header_list.borrow().get(name),
            Self::Cpp(header_list) => header_list.get(name),
        }
    }

    /// The values of all headers whose name is a byte-case-insensitive match for the name, in order.
    fn values_of(&self, name: &[u8]) -> Vec<Vec<u8>> {
        match self {
            Self::Rust(header_list) => header_list.borrow().values_of(name).map(<[u8]>::to_vec).collect(),
            Self::Cpp(header_list) => header_list.values_of(name),
        }
    }

    /// https://fetch.spec.whatwg.org/#concept-header-list-append
    pub(crate) fn append(&self, name: &[u8], value: &[u8]) {
        match self {
            Self::Rust(header_list) => header_list.borrow_mut().append(Header::new(name, value)),
            Self::Cpp(header_list) => header_list.append(name, value),
        }
    }

    /// https://fetch.spec.whatwg.org/#concept-header-list-delete
    fn delete(&self, name: &[u8]) {
        match self {
            Self::Rust(header_list) => header_list.borrow_mut().delete(name),
            Self::Cpp(header_list) => header_list.delete(name),
        }
    }

    /// https://fetch.spec.whatwg.org/#concept-header-list-set
    fn set(&self, name: &[u8], value: &[u8]) {
        match self {
            Self::Rust(header_list) => header_list.borrow_mut().set(Header::new(name, value)),
            Self::Cpp(header_list) => header_list.set(name, value),
        }
    }

    /// https://fetch.spec.whatwg.org/#concept-header-list-sort-and-combine
    fn sort_and_combine(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        match self {
            Self::Rust(header_list) => header_list
                .borrow()
                .sort_and_combine()
                .into_iter()
                .map(|header| (header.name, header.value))
                .collect(),
            Self::Cpp(header_list) => header_list.sort_and_combine(),
        }
    }
}

// https://fetch.spec.whatwg.org/#headers-class
#[derive(Trace)]
pub(crate) struct Headers {
    // https://fetch.spec.whatwg.org/#concept-headers-header-list
    // A Headers object has an associated header list (a header list), which is initially empty.
    #[gc(untraced)]
    header_list: HeadersHeaderList,

    // https://fetch.spec.whatwg.org/#concept-headers-guard
    // A Headers object also has an associated guard, which is a headers guard. A headers guard is "immutable",
    // "request", "request-no-cors", "response" or "none".
    #[gc(untraced)]
    guard: Cell<Guard>,
}

impl Wrappable for Headers {}

impl Headers {
    /// A new Headers object whose header list is the header list and whose guard is the guard.
    pub(crate) fn create(vm: &Vm, header_list: HeadersHeaderList, guard: Guard) -> Ref<Self> {
        allocate(vm, |_| Self {
            header_list,
            guard: Cell::new(guard),
        })
    }

    /// https://fetch.spec.whatwg.org/#concept-headers-header-list
    pub(crate) fn header_list(&self) -> &HeadersHeaderList {
        &self.header_list
    }

    /// https://fetch.spec.whatwg.org/#concept-headers-guard
    pub(crate) fn guard(&self) -> Guard {
        self.guard.get()
    }

    pub(crate) fn set_guard(&self, guard: Guard) {
        self.guard.set(guard);
    }

    // https://fetch.spec.whatwg.org/#dom-headers
    pub(crate) fn construct(_: &BrandedCallContext<'_>, init: Option<HeadersInit>) -> WebIdlResult<Self> {
        // The new Headers(init) constructor steps are:
        // 1. Set this’s guard to "none".
        let headers = Self {
            header_list: HeadersHeaderList::Rust(Rc::default()),
            guard: Cell::new(Guard::None),
        };

        // 2. If init is given, then fill this with init.
        if let Some(init) = init {
            headers.fill(init)?;
        }

        Ok(headers)
    }

    // https://fetch.spec.whatwg.org/#dom-headers-append
    pub(crate) fn append(&self, _: &BrandedCallContext<'_>, name: ByteString, value: ByteString) -> WebIdlResult<()> {
        // The append(name, value) method steps are to append (name, value) to this.
        self.append_header(name.as_bytes(), value.as_bytes())
    }

    // https://fetch.spec.whatwg.org/#dom-headers-delete
    pub(crate) fn delete(&self, _: &BrandedCallContext<'_>, name: ByteString) -> WebIdlResult<()> {
        let name = name.as_bytes();

        // The delete(name) method steps are:

        // 1. If validating (name, ``) for headers returns false, then return.
        // NOTE: Passing a dummy header value ought not to have any negative repercussions.
        if !self.validate(name, b"")? {
            return Ok(());
        }

        // 2. If this’s guard is "request-no-cors", name is not a no-CORS-safelisted request-header name, and name is
        //    not a privileged no-CORS request-header name, then return.
        let guard = self.guard.get();
        if guard == Guard::RequestNoCors
            && !is_no_cors_safelisted_request_header_name(name)
            && !is_privileged_no_cors_request_header_name(name)
        {
            return Ok(());
        }

        // 3. If this’s header list does not contain name, then return.
        if !self.header_list.contains(name) {
            return Ok(());
        }

        // 4. Delete name from this’s header list.
        self.header_list.delete(name);

        // 5. If this’s guard is "request-no-cors", then remove privileged no-CORS request-headers from this.
        if guard == Guard::RequestNoCors {
            self.remove_privileged_no_cors_request_headers();
        }

        Ok(())
    }

    // https://fetch.spec.whatwg.org/#dom-headers-get
    pub(crate) fn get(&self, _: &BrandedCallContext<'_>, name: ByteString) -> WebIdlResult<Option<ByteString>> {
        // The get(name) method steps are:

        // 1. If name is not a header name, then throw a TypeError.
        if !is_header_name(name.as_bytes()) {
            return Err(Exception::type_error("Invalid header name"));
        }

        // 2. Return the result of getting name from this’s header list.
        Ok(self.header_list.get(name.as_bytes()).map(ByteString::from_bytes))
    }

    // https://fetch.spec.whatwg.org/#dom-headers-getsetcookie
    pub(crate) fn get_set_cookie(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Vec<ByteString>> {
        // The getSetCookie() method steps are:
        // 1. If this’s header list does not contain `Set-Cookie`, then return « ».
        // 2. Return the values of all headers in this’s header list whose name is a byte-case-insensitive match for
        //    `Set-Cookie`, in order.
        Ok(self
            .header_list
            .values_of(b"Set-Cookie")
            .into_iter()
            .map(ByteString::from_bytes)
            .collect())
    }

    // https://fetch.spec.whatwg.org/#dom-headers-has
    pub(crate) fn has(&self, _: &BrandedCallContext<'_>, name: ByteString) -> WebIdlResult<bool> {
        // The has(name) method steps are:

        // 1. If name is not a header name, then throw a TypeError.
        if !is_header_name(name.as_bytes()) {
            return Err(Exception::type_error("Invalid header name"));
        }

        // 2. Return true if this’s header list contains name; otherwise false.
        Ok(self.header_list.contains(name.as_bytes()))
    }

    // https://fetch.spec.whatwg.org/#dom-headers-set
    pub(crate) fn set(&self, _: &BrandedCallContext<'_>, name: ByteString, value: ByteString) -> WebIdlResult<()> {
        let name = name.as_bytes();

        // The set(name, value) method steps are:

        // 1. Normalize value.
        let value = normalize_header_value(value.as_bytes());

        // 2. If validating (name, value) for headers returns false, then return.
        if !self.validate(name, value)? {
            return Ok(());
        }

        // 3. If this’s guard is "request-no-cors" and (name, value) is not a no-CORS-safelisted request-header, then
        //    return.
        let guard = self.guard.get();
        if guard == Guard::RequestNoCors && !is_no_cors_safelisted_request_header(name, value) {
            return Ok(());
        }

        // 4. Set (name, value) in this’s header list.
        self.header_list.set(name, value);

        // 5. If this’s guard is "request-no-cors", then remove privileged no-CORS request-headers from this.
        if guard == Guard::RequestNoCors {
            self.remove_privileged_no_cors_request_headers();
        }

        Ok(())
    }

    // https://fetch.spec.whatwg.org/#headers-validate
    fn validate(&self, name: &[u8], value: &[u8]) -> WebIdlResult<bool> {
        // To validate a header (name, value) for a Headers object headers:

        // 1. If name is not a header name or value is not a header value, then throw a TypeError.
        if !is_header_name(name) {
            return Err(Exception::type_error("Invalid header name"));
        }
        if !is_header_value(value) {
            return Err(Exception::type_error("Invalid header value"));
        }

        match self.guard.get() {
            // 2. If headers’s guard is "immutable", then throw a TypeError.
            Guard::Immutable => Err(Exception::type_error("Headers object is immutable")),
            // 3. If headers’s guard is "request" and (name, value) is a forbidden request-header, then return false.
            Guard::Request if is_forbidden_request_header(name, value) => Ok(false),
            // 4. If headers’s guard is "response" and name is a forbidden response-header name, then return false.
            Guard::Response if is_forbidden_response_header_name(name) => Ok(false),
            // 5. Return true.
            _ => Ok(true),
        }
    }

    // https://fetch.spec.whatwg.org/#concept-headers-append
    pub(crate) fn append_header(&self, name: &[u8], value: &[u8]) -> WebIdlResult<()> {
        // To append a header (name, value) to a Headers object headers, run these steps:

        // 1. Normalize value.
        let value = normalize_header_value(value);

        // 2. If validating (name, value) for headers returns false, then return.
        if !self.validate(name, value)? {
            return Ok(());
        }

        // 3. If headers’s guard is "request-no-cors":
        let guard = self.guard.get();
        if guard == Guard::RequestNoCors {
            // 1. Let temporaryValue be the result of getting name from headers’s header list.
            // 2. If temporaryValue is null, then set temporaryValue to value.
            // 3. Otherwise, set temporaryValue to temporaryValue, followed by 0x2C 0x20, followed by value.
            let temporary_value = match self.header_list.get(name) {
                None => value.to_vec(),
                Some(mut temporary_value) => {
                    temporary_value.extend_from_slice(b", ");
                    temporary_value.extend_from_slice(value);
                    temporary_value
                }
            };

            // 4. If (name, temporaryValue) is not a no-CORS-safelisted request-header, then return.
            if !is_no_cors_safelisted_request_header(name, &temporary_value) {
                return Ok(());
            }
        }

        // 4. Append (name, value) to headers’s header list.
        self.header_list.append(name, value);

        // 5. If headers’s guard is "request-no-cors", then remove privileged no-CORS request-headers from headers.
        if guard == Guard::RequestNoCors {
            self.remove_privileged_no_cors_request_headers();
        }

        Ok(())
    }

    // https://fetch.spec.whatwg.org/#concept-headers-fill
    pub(crate) fn fill(&self, object: HeadersInit) -> WebIdlResult<()> {
        // To fill a Headers object headers with a given object object, run these steps:
        match object {
            // 1. If object is a sequence, then for each header of object:
            HeadersInit::Sequence(object) => {
                for header in object {
                    // 1. If header's size is not 2, then throw a TypeError.
                    let [name, value] = header.as_slice() else {
                        return Err(Exception::type_error("Array must contain header key/value pair"));
                    };

                    // 2. Append (header[0], header[1]) to headers.
                    self.append_header(name.as_bytes(), value.as_bytes())?;
                }
                Ok(())
            }
            // 2. Otherwise, object is a record, then for each key → value of object, append (key, value) to headers.
            HeadersInit::Record(object) => {
                for (key, value) in object {
                    self.append_header(key.as_bytes(), value.as_bytes())?;
                }
                Ok(())
            }
        }
    }

    // https://fetch.spec.whatwg.org/#concept-headers-remove-privileged-no-cors-request-headers
    fn remove_privileged_no_cors_request_headers(&self) {
        // To remove privileged no-CORS request-headers from a Headers object (headers), run these steps:

        // 1. For each headerName of privileged no-CORS request-header names:
        //     1. Delete headerName from headers’s header list.
        self.header_list.delete(b"Range");
    }
}

impl PairIterable for Headers {
    type Key = ByteString;
    type Value = ByteString;
    type Target = Ref<Headers>;

    fn iteration_target(_: &BrandedCallContext<'_>, wrapper: Gc<Object>, _: IterationKind) -> Self::Target {
        implementation_of(wrapper)
    }

    // https://fetch.spec.whatwg.org/#ref-for-dfn-value-pairs-to-iterate-over
    fn value_pairs_to_iterate_over(target: &Self::Target) -> impl Deref<Target = [(ByteString, ByteString)]> + '_ {
        // The value pairs to iterate over are the return value of running sort and combine with this’s header list.
        target
            .header_list
            .sort_and_combine()
            .into_iter()
            .map(|(name, value)| (ByteString::from_bytes(name), ByteString::from_bytes(value)))
            .collect::<Vec<_>>()
    }
}
